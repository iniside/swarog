use std::net::SocketAddr;
use std::sync::Arc;

use accountsapi::grant_types::{AUTHORIZATION_CODE, DEVICE_CODE, REFRESH_TOKEN};
use accountsapi::{AgentAccounts as _, Auth as _, Profile as _, TokenState as _, ACCOUNT_SUSPENDED};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use opsapi::{Identity, Status};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use testdb::test_pool;

use crate::device_codes::MAX_USER_AGENT_BYTES;
use crate::store;
use crate::tests::{cleanup_user, delete_client, suffix, test_client, wired};
use crate::web;
use crate::web::authorize::AUTHORIZE;
use crate::web::device::DEVICE_AUTHORIZATION;
use crate::web::token::TOKEN;
use crate::Service;

const CALLBACK: &str = "https://app.example/cb";
const VERIFIER: &str = "dBjftJeZ4CVP-mJ92K9yLx3_kq0~OOXWqDHVvF.Tm7Q-verifier";

async fn register_user(svc: &Service, name: &str) -> String {
    svc.register(
        format!("sess-{name}-{}@test.local", suffix()),
        "pw".into(),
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

async fn insert_oidc_client(pool: &PgPool, name: &str, grants: &[&str]) -> String {
    let client_id = format!("t-sess-{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.oidc_clients \
           (client_id, display_name, grant_types, audience, redirect_uris, scopes) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&client_id)
    .bind(name)
    .bind(grants)
    .bind(accountsapi::SWAROG_AUDIENCE)
    .bind(&[CALLBACK][..])
    .bind(&["openid", "profile"][..])
    .execute(pool)
    .await
    .unwrap();
    client_id
}

async fn serve_oidc(svc: Arc<Service>, with_connect_info: bool) -> String {
    let bucket = httpmw::IpLimiter::new(
        "accounts_sessions_test",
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
        if with_connect_info {
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                .await
                .unwrap();
        } else {
            axum::serve(listener, app).await.unwrap();
        }
    });
    format!("http://{addr}")
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[tokio::test(flavor = "multi_thread")]
async fn authorize_and_device_flows_populate_session_metadata() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = register_user(&svc, "Meta").await;
    let base = serve_oidc(svc.clone(), true).await;
    let no_peer_base = serve_oidc(svc.clone(), false).await;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let browser = svc.store.create_browser_session(&uid).await.unwrap().unwrap();
    let session_cookie = format!("{}={}", web::SESSION_COOKIE, browser.token);
    let session_digest = web::session::digest(&browser.token);

    let auth_client = insert_oidc_client(&pool, "Lore Portal", &[AUTHORIZATION_CODE, REFRESH_TOKEN]).await;
    let challenge = pkce_challenge(VERIFIER);
    let long_ua = format!("PortalBrowser/1.0\t{}", "a".repeat(MAX_USER_AGENT_BYTES + 20));
    let auth_url = reqwest::Url::parse_with_params(
        &format!("{base}{AUTHORIZE}"),
        &[
            ("response_type", "code"),
            ("client_id", auth_client.as_str()),
            ("redirect_uri", CALLBACK),
            ("scope", "openid profile"),
            ("state", "st1"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ],
    )
    .unwrap();
    let auth_redirect = http
        .get(auth_url.clone())
        .header(reqwest::header::COOKIE, &session_cookie)
        .header(reqwest::header::USER_AGENT, &long_ua)
        .send()
        .await
        .unwrap();
    assert_eq!(auth_redirect.status(), 303);
    let location = auth_redirect
        .headers()
        .get(reqwest::header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap();
    let code = reqwest::Url::parse(location)
        .unwrap()
        .query_pairs()
        .find_map(|(k, v)| (k == "code").then(|| v.into_owned()))
        .unwrap();

    let (stored_ip, stored_ua): (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT requested_ip, user_agent FROM accounts.oidc_codes \
          WHERE code_digest = sha256(convert_to($1, 'UTF8'))",
    )
    .bind(&code)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_ip.as_deref(), Some("127.0.0.1"));
    let expected_ua = format!("PortalBrowser/1.0{}", "a".repeat(MAX_USER_AGENT_BYTES - 17));
    assert_eq!(stored_ua.as_deref(), Some(expected_ua.as_str()));

    let tok_resp = http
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
    assert_eq!(tok_resp.status(), 200);
    let auth_tok: serde_json::Value = tok_resp.json().await.unwrap();
    let auth_claims = svc
        .tokens
        .verify_access(auth_tok["access_token"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();

    // Missing ConnectInfo (oneshot-style router without into_make_service_with_connect_info) succeeds.
    let no_peer_url = reqwest::Url::parse_with_params(
        &format!("{no_peer_base}{AUTHORIZE}"),
        &[
            ("response_type", "code"),
            ("client_id", auth_client.as_str()),
            ("redirect_uri", CALLBACK),
            ("scope", "openid"),
            ("state", "st2"),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ],
    )
    .unwrap();
    let no_peer_redirect = http
        .get(no_peer_url)
        .header(reqwest::header::COOKIE, &session_cookie)
        .header(reqwest::header::USER_AGENT, "OneshotUA/1.0")
        .send()
        .await
        .unwrap();
    assert_eq!(no_peer_redirect.status(), 303);
    let no_peer_code = reqwest::Url::parse(
        no_peer_redirect
            .headers()
            .get(reqwest::header::LOCATION)
            .unwrap()
            .to_str()
            .unwrap(),
    )
    .unwrap()
    .query_pairs()
    .find_map(|(k, v)| (k == "code").then(|| v.into_owned()))
    .unwrap();
    let no_peer_tok = http
        .post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", AUTHORIZATION_CODE),
            ("code", no_peer_code.as_str()),
            ("redirect_uri", CALLBACK),
            ("code_verifier", VERIFIER),
            ("client_id", auth_client.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(no_peer_tok.status(), 200);
    let no_peer_json: serde_json::Value = no_peer_tok.json().await.unwrap();
    let no_peer_claims = svc
        .tokens
        .verify_access(no_peer_json["access_token"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();

    // Device authorization flow threads requested_ip and sanitized user_agent.
    let dev_client = insert_oidc_client(&pool, "Lore CLI", &[DEVICE_CODE, REFRESH_TOKEN]).await;
    let dev_auth_resp = http
        .post(format!("{base}{DEVICE_AUTHORIZATION}"))
        .header(reqwest::header::USER_AGENT, "lore-cli/0.9\tlinux")
        .form(&[("client_id", dev_client.as_str()), ("scope", "openid")])
        .send()
        .await
        .unwrap();
    assert_eq!(dev_auth_resp.status(), 200);
    let dev_auth: serde_json::Value = dev_auth_resp.json().await.unwrap();
    assert!(svc
        .store
        .approve_device_code(dev_auth["user_code"].as_str().unwrap(), &session_digest)
        .await
        .unwrap());
    let dev_tok_resp = http
        .post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", DEVICE_CODE),
            ("device_code", dev_auth["device_code"].as_str().unwrap()),
            ("client_id", dev_client.as_str()),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(dev_tok_resp.status(), 200);
    let dev_tok: serde_json::Value = dev_tok_resp.json().await.unwrap();
    let dev_claims = svc
        .tokens
        .verify_access(dev_tok["access_token"].as_str().unwrap())
        .await
        .unwrap()
        .unwrap();

    let sessions = svc.list_sessions(Identity::user(&uid)).await.unwrap();
    let auth_sess = sessions.iter().find(|s| s.id == auth_claims.sid).unwrap();
    assert_eq!(auth_sess.client_id, auth_client);
    assert_eq!(auth_sess.client_name, "Lore Portal");
    assert_eq!(auth_sess.grant_kind, "authorization_code");
    assert_eq!(auth_sess.user_agent.as_deref(), Some(expected_ua.as_str()));
    assert_eq!(auth_sess.ip.as_deref(), Some("127.0.0.1"));

    let no_peer_sess = sessions.iter().find(|s| s.id == no_peer_claims.sid).unwrap();
    assert_eq!(no_peer_sess.grant_kind, "authorization_code");
    assert_eq!(no_peer_sess.user_agent.as_deref(), Some("OneshotUA/1.0"));
    assert_eq!(no_peer_sess.ip, None);

    let dev_sess = sessions.iter().find(|s| s.id == dev_claims.sid).unwrap();
    assert_eq!(dev_sess.client_id, dev_client);
    assert_eq!(dev_sess.client_name, "Lore CLI");
    assert_eq!(dev_sess.grant_kind, "device_code");
    assert_eq!(dev_sess.user_agent.as_deref(), Some("lore-cli/0.9linux"));
    assert_eq!(dev_sess.ip.as_deref(), Some("127.0.0.1"));

    cleanup_user(&pool, &uid).await;
    delete_client(&pool, &auth_client).await;
    delete_client(&pool, &dev_client).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn non_oidc_flows_populate_expected_grant_kinds() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let email = format!("gk-{}@test.local", suffix());
    let reg = svc
        .register(email.clone(), "pw".into(), "GrantUser".into(), test_client())
        .await
        .unwrap();
    let login = svc.login(email, "pw".into(), test_client()).await.unwrap();
    let (fed, _) = svc
        .external_login(
            "epic",
            &format!("sub-{}", suffix()),
            "Fed",
            None,
            crate::LoginClient::op(crate::tests::TEST_CLIENT_ID),
            "federated",
        )
        .await
        .unwrap();
    let guest = svc.create_guest(test_client()).await.unwrap();
    let agent = svc
        .create_agent(Identity::user(&reg.user_id), "Bot".into())
        .await
        .unwrap();
    let agent_sess = svc
        .issue_agent_session(Identity::user(&reg.user_id), agent.id.clone(), test_client())
        .await
        .unwrap();

    let reg_sid = svc.tokens.verify_access(&reg.token).await.unwrap().unwrap().sid;
    let login_sid = svc.tokens.verify_access(&login.token).await.unwrap().unwrap().sid;
    let fed_sid = svc.tokens.verify_access(&fed.token).await.unwrap().unwrap().sid;
    let guest_sid = svc.tokens.verify_access(&guest.token).await.unwrap().unwrap().sid;
    let agent_sid = svc.tokens.verify_access(&agent_sess.token).await.unwrap().unwrap().sid;

    let reg_sessions = svc.list_sessions(Identity::user(&reg.user_id)).await.unwrap();
    assert_eq!(
        reg_sessions.iter().find(|s| s.id == reg_sid).unwrap().grant_kind,
        "password"
    );
    assert_eq!(
        reg_sessions.iter().find(|s| s.id == login_sid).unwrap().grant_kind,
        "password"
    );

    let fed_sessions = svc.list_sessions(Identity::user(&fed.user_id)).await.unwrap();
    assert_eq!(
        fed_sessions.iter().find(|s| s.id == fed_sid).unwrap().grant_kind,
        "federated"
    );

    let guest_sessions = svc.list_sessions(Identity::user(&guest.user_id)).await.unwrap();
    assert_eq!(
        guest_sessions.iter().find(|s| s.id == guest_sid).unwrap().grant_kind,
        "guest"
    );

    let agent_sessions = svc.list_sessions(Identity::user(&agent.id)).await.unwrap();
    assert_eq!(
        agent_sessions.iter().find(|s| s.id == agent_sid).unwrap().grant_kind,
        "agent"
    );

    cleanup_user_and_agents(&pool, &reg.user_id).await;
    cleanup_user(&pool, &fed.user_id).await;
    cleanup_user(&pool, &guest.user_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn refresh_updates_last_used_at_and_list_sessions_filters_stale_and_other_users() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let email_a = format!("sess-a-{}@test.local", suffix());
    let sess_a1 = svc
        .register(email_a.clone(), "pw".into(), "UserA".into(), test_client())
        .await
        .unwrap();
    let sess_a2 = svc.login(email_a, "pw".into(), test_client()).await.unwrap();
    let uid_a = sess_a1.user_id.clone();
    let sid_a1 = svc.tokens.verify_access(&sess_a1.token).await.unwrap().unwrap().sid;
    let sid_a2 = svc.tokens.verify_access(&sess_a2.token).await.unwrap().unwrap().sid;

    let uid_b = register_user(&svc, "UserB").await;

    // Backdate sess_a1 and give it an expired access token while its refresh token is live:
    // list_sessions must still include it because its refresh token is unexpired.
    sqlx::query(
        "UPDATE accounts.token_families \
            SET last_used_at = now() - interval '2 hours', \
                access_expires_at = now() - interval '1 hour' \
          WHERE id = $1::uuid",
    )
    .bind(&sid_a1)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE accounts.token_families \
            SET last_used_at = now() - interval '1 hour' \
          WHERE id = $1::uuid",
    )
    .bind(&sid_a2)
    .execute(&pool)
    .await
    .unwrap();

    // Create a stale unpruned family (expired access past leeway + expired refresh token).
    let mut tx = pool.begin().await.unwrap();
    let stale_id = svc
        .store
        .insert_family_tx(
            &mut tx,
            &uid_a,
            &test_client(),
            None,
            store::SessionMeta::kind("password"),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    sqlx::query(
        "UPDATE accounts.token_families \
            SET access_expires_at = now() - interval '10 minutes' \
          WHERE id = $1::uuid",
    )
    .bind(&stale_id)
    .execute(&pool)
    .await
    .unwrap();

    let listed_before = svc.list_sessions(Identity::user(&uid_a)).await.unwrap();
    assert_eq!(
        listed_before.len(),
        2,
        "stale unpruned and user B families must be excluded"
    );
    assert_eq!(listed_before[0].id, sid_a2);
    assert_eq!(listed_before[1].id, sid_a1);
    let old_last_used = listed_before[1].last_used_at.clone();

    let refreshed = svc.refresh(sess_a1.refresh_token.clone()).await.unwrap();
    let refreshed_sid = svc.tokens.verify_access(&refreshed.token).await.unwrap().unwrap().sid;
    assert_eq!(refreshed_sid, sid_a1);

    let listed_after = svc.list_sessions(Identity::user(&uid_a)).await.unwrap();
    assert_eq!(
        listed_after[0].id, sid_a1,
        "refreshed session must sort first by last_used_at"
    );
    assert_ne!(listed_after[0].last_used_at, old_last_used);

    let advanced: bool = sqlx::query_scalar(
        "SELECT last_used_at > now() - interval '1 minute' \
           FROM accounts.token_families WHERE id = $1::uuid",
    )
    .bind(&sid_a1)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(advanced);

    cleanup_user(&pool, &uid_a).await;
    cleanup_user(&pool, &uid_b).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn revoke_session_kills_own_family_is_idempotent_and_rejects_foreign_and_suspended() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let email_a = format!("rev-a-{}@test.local", suffix());
    let sess_a1 = svc
        .register(email_a.clone(), "pw".into(), "RevA".into(), test_client())
        .await
        .unwrap();
    let sess_a2 = svc.login(email_a, "pw".into(), test_client()).await.unwrap();
    let uid_a = sess_a1.user_id.clone();
    let sid_a1 = svc.tokens.verify_access(&sess_a1.token).await.unwrap().unwrap().sid;
    let sid_a2 = svc.tokens.verify_access(&sess_a2.token).await.unwrap().unwrap().sid;

    let uid_b = register_user(&svc, "RevB").await;
    let sid_b = svc.list_sessions(Identity::user(&uid_b)).await.unwrap()[0].id.clone();

    let bad_id = svc
        .revoke_session(Identity::user(&uid_a), "not-a-uuid".into())
        .await
        .unwrap_err();
    assert_eq!(bad_id.status, Status::Invalid);

    let foreign = svc.revoke_session(Identity::user(&uid_a), sid_b.clone()).await.unwrap();
    assert!(!foreign.revoked);
    assert_eq!(svc.list_sessions(Identity::user(&uid_b)).await.unwrap().len(), 1);

    let first = svc
        .revoke_session(Identity::user(&uid_a), sid_a1.clone())
        .await
        .unwrap();
    assert!(first.revoked);

    let repeat = svc
        .revoke_session(Identity::user(&uid_a), sid_a1.clone())
        .await
        .unwrap();
    assert!(!repeat.revoked);

    let revocation_rows: i64 =
        sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.token_revocations WHERE family_id = $1::uuid")
            .bind(&sid_a1)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(revocation_rows, 1);

    let remaining = svc.list_sessions(Identity::user(&uid_a)).await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, sid_a2);

    assert!(svc.tokens.verify_access(&sess_a1.token).await.unwrap().is_none());
    let state = svc.token_state().await.unwrap();
    assert!(state.revoked_families.iter().any(|id| id == &sid_a1));
    let refresh_err = svc.refresh(sess_a1.refresh_token).await.unwrap_err();
    assert_eq!(refresh_err.status, Status::Unauthorized);

    svc.suspend_user(&uid_a, "operator:test").await.unwrap();
    let susp_err = svc
        .revoke_session(Identity::user(&uid_a), sid_a2.clone())
        .await
        .unwrap_err();
    assert_eq!(susp_err.status, Status::Unauthorized);
    assert_eq!(susp_err.msg, ACCOUNT_SUSPENDED);

    cleanup_user(&pool, &uid_a).await;
    cleanup_user(&pool, &uid_b).await;
}
