use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;

use accountsapi::grant_types::{AUTHORIZATION_CODE, DEVICE_CODE, REFRESH_TOKEN};
use accountsapi::{
    AgentAccounts as _, Auth as _, Directory as _, Profile as _, ACCOUNT_SUSPENDED, MAX_PROFILE_NAME_BYTES,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use opsapi::{Identity, Status};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use testdb::test_pool;

use crate::codes::NewCode;
use crate::device_codes::NewDeviceCode;
use crate::jwt::IdClaims;
use crate::store;
use crate::tests::{cleanup_user, delete_client, suffix, test_client, unverified_claims, wired, PW};
use crate::web;
use crate::web::device::DEVICE_AUTHORIZATION;
use crate::web::token::TOKEN;
use crate::{refuse_stale_wave_b_columns, Service, WAVE_B_COLUMNS};

async fn register_user(svc: &Service, name: &str) -> String {
    svc.register(
        format!("prof-{name}-{}@test.local", suffix()),
        PW.into(),
        name.into(),
        test_client(),
    )
    .await
    .unwrap()
    .user_id
}

async fn cleanup_user_and_agents(pool: &PgPool, parent_id: &str) {
    let _ = sqlx::query(
        "DELETE FROM accounts.users WHERE id IN \
         (SELECT agent_id FROM accounts.agents WHERE parent_id = $1::uuid)",
    )
    .bind(parent_id)
    .execute(pool)
    .await;
    cleanup_user(pool, parent_id).await;
}

async fn serve_oidc(svc: Arc<Service>) -> String {
    let bucket = httpmw::IpLimiter::new(
        "accounts_profile_test",
        accountsapi::LOGIN_LIMIT_PER_SEC,
        accountsapi::LOGIN_LIMIT_BURST,
    );
    let hosted = web::Web::new(
        svc,
        true,
        web::LoginLimiter::new(bucket, Vec::new()),
        web::Flows::default(),
    )
    .unwrap();
    let app = web::router(Arc::new(hosted));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
            .await
            .unwrap();
    });
    format!("http://{addr}")
}

async fn insert_oidc_client(pool: &PgPool, grants: &[&str], callback: &str) -> String {
    let client_id = format!("t-prof-{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.oidc_clients \
           (client_id, display_name, grant_types, audience, redirect_uris, scopes) \
         VALUES ($1, 'profile test client', $2, $3, $4, $5)",
    )
    .bind(&client_id)
    .bind(grants)
    .bind(accountsapi::SWAROG_AUDIENCE)
    .bind(&[callback][..])
    .bind(&["openid", "profile"][..])
    .execute(pool)
    .await
    .unwrap();
    client_id
}

#[tokio::test(flavor = "multi_thread")]
async fn update_profile_sets_clears_trims_and_syncs_me_and_directory_without_changing_handle() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = register_user(&svc, "ProfileUser").await;

    let initial_me = svc.me(Identity::user(&uid)).await.unwrap();
    let original_handle = initial_me.handle.clone();
    assert_eq!(initial_me.display_name, "ProfileUser");
    assert_eq!(initial_me.profile_name, None);
    assert!(!initial_me.show_profile_name);

    let updated = svc
        .update_profile(Identity::user(&uid), Some("  Display Alias  ".into()), true)
        .await
        .unwrap();
    assert_eq!(updated.display_name, "ProfileUser");
    assert_eq!(updated.handle, original_handle);
    assert_eq!(updated.profile_name.as_deref(), Some("Display Alias"));
    assert!(updated.show_profile_name);

    let me = svc.me(Identity::user(&uid)).await.unwrap();
    assert_eq!(me, updated);

    let by_id = svc.users_by_id(vec![uid.clone()]).await.unwrap();
    assert_eq!(by_id.len(), 1);
    assert_eq!(by_id[0].display_name, "ProfileUser");
    assert_eq!(by_id[0].handle, original_handle);
    assert_eq!(by_id[0].profile_name.as_deref(), Some("Display Alias"));
    assert!(by_id[0].show_profile_name);

    let by_handle = svc.find_by_handle(original_handle.clone()).await.unwrap().unwrap();
    assert_eq!(by_handle.display_name, "ProfileUser");
    assert_eq!(by_handle.handle, original_handle);
    assert_eq!(by_handle.profile_name.as_deref(), Some("Display Alias"));
    assert!(by_handle.show_profile_name);

    let cleared_ws = svc
        .update_profile(Identity::user(&uid), Some("   ".into()), false)
        .await
        .unwrap();
    assert_eq!(cleared_ws.profile_name, None);
    assert!(!cleared_ws.show_profile_name);
    assert_eq!(cleared_ws.display_name, "ProfileUser");
    assert_eq!(cleared_ws.handle, original_handle);

    let at_cap = "é".repeat(MAX_PROFILE_NAME_BYTES / 2);
    assert_eq!(at_cap.len(), MAX_PROFILE_NAME_BYTES);
    let capped = svc
        .update_profile(Identity::user(&uid), Some(at_cap.clone()), true)
        .await
        .unwrap();
    assert_eq!(capped.profile_name.as_deref(), Some(at_cap.as_str()));

    let cleared_none = svc.update_profile(Identity::user(&uid), None, false).await.unwrap();
    assert_eq!(cleared_none.profile_name, None);
    assert!(!cleared_none.show_profile_name);

    let after_clear = svc.find_by_handle(original_handle).await.unwrap().unwrap();
    assert_eq!(after_clear.profile_name, None);
    assert!(!after_clear.show_profile_name);

    cleanup_user(&pool, &uid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn update_profile_rejects_control_chars_overlong_agents_suspended_and_missing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = register_user(&svc, "ProfGuard").await;
    let agent = svc.create_agent(Identity::user(&uid), "ProfBot".into()).await.unwrap();

    for bad in ["line\nbreak", "tab\there", "null\0byte", "cr\rhere"] {
        let err = svc
            .update_profile(Identity::user(&uid), Some(bad.into()), true)
            .await
            .unwrap_err();
        assert_eq!(err.status, Status::Invalid, "control char {bad:?} must fail");
    }

    let over_cap = format!("{}a", "é".repeat(MAX_PROFILE_NAME_BYTES / 2));
    assert_eq!(over_cap.len(), MAX_PROFILE_NAME_BYTES + 1);
    let over_err = svc
        .update_profile(Identity::user(&uid), Some(over_cap), true)
        .await
        .unwrap_err();
    assert_eq!(over_err.status, Status::Invalid);

    let anon_err = svc
        .update_profile(Identity::none(), Some("Alias".into()), true)
        .await
        .unwrap_err();
    assert_eq!(anon_err.status, Status::Invalid);

    let agent_err = svc
        .update_profile(Identity::user(&agent.id), Some("BotAlias".into()), true)
        .await
        .unwrap_err();
    assert_eq!(agent_err.status, Status::Forbidden);

    let missing_err = svc
        .update_profile(
            Identity::user("00000000-0000-4000-8000-000000000000"),
            Some("Ghost".into()),
            true,
        )
        .await
        .unwrap_err();
    assert_eq!(missing_err.status, Status::NotFound);

    svc.suspend_user(&uid, "operator:test").await.unwrap();
    let susp_err = svc
        .update_profile(Identity::user(&uid), Some("Blocked".into()), true)
        .await
        .unwrap_err();
    assert_eq!(susp_err.status, Status::Unauthorized);
    assert_eq!(susp_err.msg, ACCOUNT_SUSPENDED);

    let unchanged = svc.me(Identity::user(&uid)).await.unwrap();
    assert_eq!(unchanged.profile_name, None);
    assert!(!unchanged.show_profile_name);

    cleanup_user_and_agents(&pool, &uid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn id_claims_carries_sid_matching_family_id_for_auth_code_and_device_code() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = register_user(&svc, "SidCheck").await;
    let base = serve_oidc(svc.clone()).await;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    const CALLBACK: &str = "https://app.example/cb";
    const VERIFIER: &str = "dBjftJeZ4CVP-mJ92K9yLx3_kq0~OOXWqDHVvF.Tm7Q-verifier";
    let auth_client = insert_oidc_client(&pool, &[AUTHORIZATION_CODE, REFRESH_TOKEN], CALLBACK).await;
    let browser = svc.store.create_browser_session(&uid).await.unwrap().unwrap();
    let session_digest = web::session::digest(&browser.token);
    let code = store::new_token();
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(VERIFIER.as_bytes()));
    let new_code = NewCode {
        client_id: &auth_client,
        redirect_uri: CALLBACK,
        code_challenge: &challenge,
        scope: "openid profile",
        nonce: Some("n-sid"),
        requested_ip: None,
        user_agent: None,
    };
    assert!(svc
        .store
        .insert_oidc_code(&code, &session_digest, &new_code)
        .await
        .unwrap());

    let auth_resp = http
        .post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", AUTHORIZATION_CODE),
            ("code", code.as_str()),
            ("redirect_uri", CALLBACK),
            ("code_verifier", VERIFIER),
            ("client_id", auth_client.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(auth_resp.status(), 200);
    let auth_body: serde_json::Value = auth_resp.json().await.unwrap();
    let auth_access = svc
        .tokens
        .verify_access(auth_body["access_token"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let auth_id_token = auth_body["id_token"].as_str().unwrap();
    let auth_id_claims: IdClaims = serde_json::from_value(unverified_claims(auth_id_token)).unwrap();
    assert_eq!(auth_id_claims.sid.as_deref(), Some(auth_access.sid.as_str()));

    let dev_client = insert_oidc_client(&pool, &[DEVICE_CODE, REFRESH_TOKEN], CALLBACK).await;
    let dev_issued = svc
        .store
        .insert_device_code(&NewDeviceCode {
            client_id: &dev_client,
            scope: "openid",
            requested_ip: IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
            user_agent: Some("test-cli"),
        })
        .await
        .unwrap()
        .unwrap();
    assert!(svc
        .store
        .approve_device_code(&dev_issued.user_code, &session_digest)
        .await
        .unwrap());
    let dev_resp = http
        .post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", DEVICE_CODE),
            ("device_code", dev_issued.device_code.as_str()),
            ("client_id", dev_client.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(dev_resp.status(), 200);
    let dev_body: serde_json::Value = dev_resp.json().await.unwrap();
    let dev_access = svc
        .tokens
        .verify_access(dev_body["access_token"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();
    let dev_id_token = dev_body["id_token"].as_str().unwrap();
    let dev_id_claims: IdClaims = serde_json::from_value(unverified_claims(dev_id_token)).unwrap();
    assert_eq!(dev_id_claims.sid.as_deref(), Some(dev_access.sid.as_str()));

    let _ = http.post(format!("{base}{DEVICE_AUTHORIZATION}")).send().await;
    cleanup_user(&pool, &uid).await;
    delete_client(&pool, &auth_client).await;
    delete_client(&pool, &dev_client).await;
}

#[tokio::test]
async fn refuse_stale_wave_b_columns_rejects_any_missing_column() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, _svc) = wired(&pool).await;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("accounts_waveb_{}_{nanos}", std::process::id());
    let exec = |sql: String| {
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
        }
    };
    let build_tables = |omit: Option<(&str, &str)>| {
        let cols_for = |target: &str, base: &str| {
            let extra: String = WAVE_B_COLUMNS
                .iter()
                .filter(|(t, c)| *t == target && omit != Some((*t, *c)))
                .map(|(_, c)| format!(", {c} text"))
                .collect();
            format!("{base}{extra}")
        };
        [
            format!(
                "CREATE TABLE {schema}.users ({})",
                cols_for("users", "id uuid PRIMARY KEY")
            ),
            format!(
                "CREATE TABLE {schema}.oidc_codes ({})",
                cols_for("oidc_codes", "code_digest bytea PRIMARY KEY")
            ),
            format!(
                "CREATE TABLE {schema}.token_families ({})",
                cols_for("token_families", "id uuid PRIMARY KEY")
            ),
        ]
    };

    exec(format!("CREATE SCHEMA {schema}")).await;
    let mut refusals = Vec::new();
    for (table, column) in WAVE_B_COLUMNS {
        for stmt in build_tables(Some((table, column))) {
            exec(stmt).await;
        }
        refusals.push((table, column, refuse_stale_wave_b_columns(&pool, &schema).await));
        exec(format!(
            "DROP TABLE {schema}.users, {schema}.oidc_codes, {schema}.token_families"
        ))
        .await;
    }
    for stmt in build_tables(None) {
        exec(stmt).await;
    }
    let complete = refuse_stale_wave_b_columns(&pool, &schema).await;
    exec(format!("DROP SCHEMA {schema} CASCADE")).await;

    for (table, column, res) in refusals {
        let err = res.expect_err(column).to_string();
        assert!(
            err.contains(&format!("{schema}.{table} has no {column} column")),
            "{err}"
        );
        assert!(err.contains(&format!("DROP SCHEMA {schema} CASCADE;")), "{err}");
    }
    complete.expect("schema with all Wave B columns must pass");
    refuse_stale_wave_b_columns(&pool, "accounts").await.unwrap();

    let pat_idx: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('accounts.personal_access_tokens_user_idx')::text")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(pat_idx.is_some(), "personal_access_tokens_user_idx must exist");
}
