use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use accountsapi::grant_types::TOKEN_EXCHANGE;
use accountsapi::{
    AgentAccounts as _, Auth as _, Profile as _, TokenState as _, ACCESS_EXP_LEEWAY, ACCOUNT_SUSPENDED,
    MAX_PATS_PER_USER, MAX_PAT_NAME_BYTES, MAX_PAT_RESOURCE_BYTES, MAX_PAT_TTL_DAYS, MIN_PAT_TTL_DAYS, PAT_ACCESS_READ,
    PAT_ACCESS_WRITE, PAT_PREFIX, SWAROG_AUDIENCE, TOKEN_TYPE_ACCESS,
};
use authzapi::{
    Actions, AuthzQuery, GrantsPage, HoldersPage, Principal, PrincipalKind, ResourceAccess, ResourceGrant, Resources,
    RoleInfo,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use opsapi::{Error, Identity, Status};
use sha2::{Digest as _, Sha256};
use sqlx::PgPool;
use testdb::test_pool;

use crate::jwt::{Tokens, Verified, ACCESS_TTL_SECS};
use crate::tests::{cleanup_user, delete_client, suffix, test_client, unverified_claims, wired, PW};
use crate::web;
use crate::web::token::{TOKEN, TOKEN_TYPE_PAT};
use crate::Service;

mod report_tests;

const RESOURCE_URL: &str = "https://lore.example/repos/0123abcd";

type During = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

enum FakeAnswer {
    Access(ResourceAccess),
    Fail(fn() -> Error),
}

struct FakeAuthz {
    answer: Mutex<FakeAnswer>,
    asked: Mutex<Vec<(Principal, String)>>,
    during: Mutex<Option<During>>,
}

impl FakeAuthz {
    fn answering(answer: ResourceAccess) -> Arc<FakeAuthz> {
        Arc::new(FakeAuthz {
            answer: Mutex::new(FakeAnswer::Access(answer)),
            asked: Mutex::new(Vec::new()),
            during: Mutex::new(None),
        })
    }

    fn set_answer(&self, answer: FakeAnswer) {
        *self.answer.lock().unwrap() = answer;
    }

    fn set_during(&self, during: Option<During>) {
        *self.during.lock().unwrap() = during;
    }

    fn asked(&self) -> Vec<(Principal, String)> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }

    async fn resource_access(&self, principal: Principal, resource: String) -> Result<ResourceAccess, Error> {
        self.asked.lock().unwrap().push((principal, resource));
        let during = self.during.lock().unwrap().clone();
        if let Some(during) = during {
            during().await;
        }
        match &*self.answer.lock().unwrap() {
            FakeAnswer::Access(access) => Ok(access.clone()),
            FakeAnswer::Fail(err) => Err(err()),
        }
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("PAT exchange calls only resource_access")
    }
}

async fn register_user(svc: &Service, name: &str) -> String {
    svc.register(
        format!("pat-{name}-{}@test.local", suffix()),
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

async fn insert_exchange_client(pool: &PgPool) -> String {
    let client_id = format!("t-pat-{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.oidc_clients \
           (client_id, display_name, grant_types, audience, redirect_uris, scopes) \
         VALUES ($1, 'PAT Client', $2, $3, $4, $5)",
    )
    .bind(&client_id)
    .bind(&[TOKEN_EXCHANGE][..])
    .bind(SWAROG_AUDIENCE)
    .bind(&["https://app.example/cb"][..])
    .bind(&["openid"][..])
    .execute(pool)
    .await
    .unwrap();
    client_id
}

async fn serve_oidc(svc: Arc<Service>) -> String {
    let bucket = httpmw::IpLimiter::new(
        "accounts_pats_test",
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
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    format!("http://{addr}")
}

fn resource_audience() -> String {
    format!("https://lore.example/{}", suffix())
}

fn granted(audience: &str, resource_id: &str, perms: &[&str]) -> ResourceAccess {
    ResourceAccess::Granted {
        audience: audience.to_string(),
        root_domains: vec!["lore.example".to_string()],
        grant: ResourceGrant {
            resource_id: resource_id.to_string(),
            permission: perms.iter().map(|s| (*s).to_string()).collect(),
        },
    }
}

async fn post_exchange(
    http: &reqwest::Client,
    base: &str,
    client_id: &str,
    subject_token: &str,
    resource: &str,
) -> reqwest::Response {
    http.post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", TOKEN_EXCHANGE),
            ("client_id", client_id),
            ("subject_token", subject_token),
            ("subject_token_type", TOKEN_TYPE_PAT),
            ("resource", resource),
        ])
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn pat_lifecycle_validation_refuse_agent_cap_and_cross_user_revoke() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid_a = register_user(&svc, "PatA").await;
    let uid_b = register_user(&svc, "PatB").await;
    let agent = svc.create_agent(Identity::user(&uid_a), "PatBot".into()).await.unwrap();

    // Agent accounts are refused.
    let agent_err = svc
        .create_pat(
            Identity::user(&agent.id),
            "cli".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(agent_err.status, Status::Forbidden);

    // Input validation.
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "   ".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "bad\nname".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "a".repeat(MAX_PAT_NAME_BYTES + 1),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(Identity::user(&uid_a), "cli".into(), "admin".into(), None, 30, false)
            .await
            .unwrap_err()
            .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "cli".into(),
            PAT_ACCESS_READ.into(),
            Some("  ".into()),
            30,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "cli".into(),
            PAT_ACCESS_READ.into(),
            Some("urc-1\t".into()),
            30,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "cli".into(),
            PAT_ACCESS_READ.into(),
            Some("r".repeat(MAX_PAT_RESOURCE_BYTES + 1)),
            30,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "cli".into(),
            PAT_ACCESS_READ.into(),
            None,
            MIN_PAT_TTL_DAYS - 1,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.create_pat(
            Identity::user(&uid_a),
            "cli".into(),
            PAT_ACCESS_READ.into(),
            None,
            MAX_PAT_TTL_DAYS + 1,
            false
        )
        .await
        .unwrap_err()
        .status,
        Status::Invalid
    );
    assert_eq!(
        svc.revoke_pat(Identity::user(&uid_a), "not-a-uuid".into())
            .await
            .unwrap_err()
            .status,
        Status::Invalid
    );

    // Create checks token format, prefix, hash storage, and trimmed values.
    let created = svc
        .create_pat(
            Identity::user(&uid_a),
            "  My CLI  ".into(),
            PAT_ACCESS_WRITE.into(),
            Some("  urc-repo1  ".into()),
            90,
            false,
        )
        .await
        .unwrap();
    assert!(created.token.starts_with(PAT_PREFIX));
    let raw_suffix = &created.token[PAT_PREFIX.len()..];
    let decoded = URL_SAFE_NO_PAD.decode(raw_suffix).unwrap();
    assert_eq!(decoded.len(), 32);
    assert_eq!(created.summary.prefix, format!("{PAT_PREFIX}{}", &raw_suffix[..8]));
    assert_eq!(created.summary.name, "My CLI");
    assert_eq!(created.summary.access, PAT_ACCESS_WRITE);
    assert_eq!(created.summary.resource.as_deref(), Some("urc-repo1"));
    assert_eq!(created.summary.last_used_at, None);

    let stored_hash: Vec<u8> =
        sqlx::query_scalar("SELECT secret_hash FROM accounts.personal_access_tokens WHERE id = $1::uuid")
            .bind(&created.summary.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored_hash, Sha256::digest(created.token.as_bytes()).as_slice());

    // Cross-user revoke returns revoked: false and leaves the PAT intact.
    assert!(
        !svc.revoke_pat(Identity::user(&uid_b), created.summary.id.clone())
            .await
            .unwrap()
            .revoked
    );

    // Fill up to MAX_PATS_PER_USER active PATs and verify cap enforcement.
    let mut ids = vec![created.summary.id.clone()];
    for i in 1..MAX_PATS_PER_USER {
        let p = svc
            .create_pat(
                Identity::user(&uid_a),
                format!("tok-{i}"),
                PAT_ACCESS_READ.into(),
                None,
                30,
                false,
            )
            .await
            .unwrap();
        ids.push(p.summary.id);
    }
    let over_cap = svc
        .create_pat(
            Identity::user(&uid_a),
            "overflow".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(over_cap.status, Status::Conflict);

    // List returns newest first and never leaks secret_hash or plaintext.
    let listed = svc.list_pats(Identity::user(&uid_a)).await.unwrap();
    assert_eq!(listed.len(), MAX_PATS_PER_USER);
    assert_eq!(listed[0].id, *ids.last().unwrap());
    assert_eq!(listed.last().unwrap().id, created.summary.id);

    // Revoking one frees a slot; repeat revoke is idempotent.
    assert!(
        svc.revoke_pat(Identity::user(&uid_a), created.summary.id.clone())
            .await
            .unwrap()
            .revoked
    );
    assert!(
        !svc.revoke_pat(Identity::user(&uid_a), created.summary.id.clone())
            .await
            .unwrap()
            .revoked
    );
    assert_eq!(
        svc.list_pats(Identity::user(&uid_a)).await.unwrap().len(),
        MAX_PATS_PER_USER - 1
    );

    // An expired non-revoked PAT does not count against the active cap, and still appears in list_pats.
    let expired_id = &ids[1];
    sqlx::query(
        "UPDATE accounts.personal_access_tokens SET expires_at = now() - interval '1 hour' WHERE id = $1::uuid",
    )
    .bind(expired_id)
    .execute(&pool)
    .await
    .unwrap();
    let replacement_a = svc
        .create_pat(
            Identity::user(&uid_a),
            "rep-a".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    let replacement_b = svc
        .create_pat(
            Identity::user(&uid_a),
            "rep-b".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    assert_eq!(
        svc.list_pats(Identity::user(&uid_a)).await.unwrap().len(),
        MAX_PATS_PER_USER + 1
    );
    assert!(svc
        .list_pats(Identity::user(&uid_a))
        .await
        .unwrap()
        .iter()
        .any(|p| p.id == *expired_id));
    assert_eq!(replacement_a.summary.name, "rep-a");
    assert_eq!(replacement_b.summary.name, "rep-b");

    // Suspended user cannot create or revoke PATs.
    svc.suspend_user(&uid_a, "operator:test").await.unwrap();
    let susp_create = svc
        .create_pat(
            Identity::user(&uid_a),
            "susp".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(
        (susp_create.status, susp_create.msg.as_str()),
        (Status::Unauthorized, ACCOUNT_SUSPENDED)
    );
    let susp_revoke = svc
        .revoke_pat(Identity::user(&uid_a), replacement_a.summary.id)
        .await
        .unwrap_err();
    assert_eq!(
        (susp_revoke.status, susp_revoke.msg.as_str()),
        (Status::Unauthorized, ACCOUNT_SUSPENDED)
    );

    cleanup_user_and_agents(&pool, &uid_a).await;
    cleanup_user(&pool, &uid_b).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pat_exchange_narrows_permissions_checks_resource_scope_and_clamps_exp() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let fake = FakeAuthz::answering(granted(&audience, "urc-repo1", &["read", "presign", "write", "admin"]));
    assert!(svc.authz.set(fake.clone()).is_ok());
    let base = serve_oidc(svc.clone()).await;
    let client_id = insert_exchange_client(&pool).await;
    let uid = register_user(&svc, "PatEx").await;
    let handle = svc.me(Identity::user(&uid)).await.unwrap().handle;
    let http = reqwest::Client::new();

    let read_pat = svc
        .create_pat(
            Identity::user(&uid),
            "r".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    let write_pat = svc
        .create_pat(
            Identity::user(&uid),
            "w".into(),
            PAT_ACCESS_WRITE.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    let scoped_pat = svc
        .create_pat(
            Identity::user(&uid),
            "scoped".into(),
            PAT_ACCESS_WRITE.into(),
            Some("urc-repo1".into()),
            30,
            false,
        )
        .await
        .unwrap();

    // 1. Read PAT narrows ["read", "presign", "write", "admin"] -> ["read", "presign"] and calls authz outside any tx.
    let probes: Arc<Mutex<Vec<String>>> = Arc::default();
    let (probe_pool, seen, client_copy, user_copy, pat_copy) = (
        pool.clone(),
        probes.clone(),
        client_id.clone(),
        uid.clone(),
        read_pat.summary.id.clone(),
    );
    fake.set_during(Some(Arc::new(move || {
        let (pool, seen, client_id, user_id, pat_id) = (
            probe_pool.clone(),
            seen.clone(),
            client_copy.clone(),
            user_copy.clone(),
            pat_copy.clone(),
        );
        Box::pin(async move {
            let mut tx = pool.begin().await.unwrap();
            for (what, sql, id) in [
                (
                    "client",
                    "SELECT 1 FROM accounts.oidc_clients WHERE client_id = $1 FOR UPDATE NOWAIT",
                    client_id,
                ),
                (
                    "user",
                    "SELECT 1 FROM accounts.users WHERE id = $1::uuid FOR UPDATE NOWAIT",
                    user_id,
                ),
                (
                    "pat",
                    "SELECT 1 FROM accounts.personal_access_tokens WHERE id = $1::uuid FOR UPDATE NOWAIT",
                    pat_id,
                ),
            ] {
                let res = sqlx::query(sql).bind(id).execute(&mut *tx).await;
                seen.lock().unwrap().push(format!(
                    "{what}: {}",
                    res.map_or_else(|e| e.to_string(), |_| "free".to_string())
                ));
            }
            tx.rollback().await.unwrap();
        })
    })));
    let resp = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    fake.set_during(None);
    assert_eq!(resp.status(), 200);
    assert_eq!(*probes.lock().unwrap(), ["client: free", "user: free", "pat: free"]);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["token_type"], "Bearer");
    assert_eq!(body["issued_token_type"], TOKEN_TYPE_ACCESS);
    let jwt_read = body["access_token"].as_str().unwrap();
    let claims_read = unverified_claims(jwt_read);
    assert_eq!(claims_read["sub"], uid.as_str());
    assert_eq!(claims_read["sid"], read_pat.summary.id.as_str());
    assert_eq!(claims_read["client_id"], client_id.as_str());
    assert_eq!(claims_read["preferred_username"], handle.as_str());
    assert_eq!(claims_read["aud"], audience.as_str());
    assert_eq!(claims_read["root_domains"], serde_json::json!(["lore.example"]));
    assert_eq!(
        claims_read["resources"],
        serde_json::json!([{ "resource_id": "urc-repo1", "permission": ["read", "presign"] }])
    );
    assert!(
        svc.tokens.verify_access(jwt_read).await.unwrap().is_none(),
        "not a Swarog bearer token"
    );
    let state = svc.token_state().await.unwrap();
    let Verified::User(verified) =
        Tokens::verify_for(&state, jwt_read, std::slice::from_ref(&audience), Tokens::unix_now()).unwrap()
    else {
        panic!("expected user token");
    };
    assert_eq!(verified.sid, read_pat.summary.id);
    assert_eq!(
        fake.asked(),
        [(
            Principal {
                kind: PrincipalKind::User,
                id: uid.clone()
            },
            RESOURCE_URL.to_string()
        )]
    );
    let listed = svc.list_pats(Identity::user(&uid)).await.unwrap();
    assert!(
        listed
            .iter()
            .find(|p| p.id == read_pat.summary.id)
            .unwrap()
            .last_used_at
            .is_some(),
        "last_used_at stamped after exchange"
    );

    // 2. Write PAT narrows ["read", "presign", "write", "admin"] -> ["read", "presign", "write"].
    let resp = post_exchange(&http, &base, &client_id, &write_pat.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let claims_write = unverified_claims(body["access_token"].as_str().unwrap());
    assert_eq!(
        claims_write["resources"],
        serde_json::json!([{ "resource_id": "urc-repo1", "permission": ["read", "presign", "write"] }])
    );

    // 3. Write PAT for a read-only user only gets ["read", "presign"] (never escalates).
    fake.set_answer(FakeAnswer::Access(granted(
        &audience,
        "urc-repo1",
        &["read", "presign"],
    )));
    let resp = post_exchange(&http, &base, &client_id, &write_pat.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let claims_ro = unverified_claims(body["access_token"].as_str().unwrap());
    assert_eq!(
        claims_ro["resources"],
        serde_json::json!([{ "resource_id": "urc-repo1", "permission": ["read", "presign"] }])
    );

    // 4. Scoped PAT succeeds for urc-repo1 and gets access_denied for urc-repo2.
    let resp = post_exchange(&http, &base, &client_id, &scoped_pat.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 200);
    fake.set_answer(FakeAnswer::Access(granted(
        &audience,
        "urc-repo2",
        &["read", "presign", "write"],
    )));
    let resp = post_exchange(&http, &base, &client_id, &scoped_pat.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 400);
    assert_eq!(
        resp.json::<serde_json::Value>().await.unwrap()["error"],
        "access_denied"
    );

    // 5. Missing "read" after narrowing returns access_denied.
    fake.set_answer(FakeAnswer::Access(granted(&audience, "urc-repo1", &["list"])));
    let resp = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 400);
    assert_eq!(
        resp.json::<serde_json::Value>().await.unwrap()["error"],
        "access_denied"
    );

    // 6. Clamps exp when pat.expires_at < now + ACCESS_TTL_SECS.
    fake.set_answer(FakeAnswer::Access(granted(
        &audience,
        "urc-repo1",
        &["read", "presign"],
    )));
    sqlx::query(
        "UPDATE accounts.personal_access_tokens \
            SET expires_at = now() + interval '120 seconds' \
          WHERE id = $1::uuid",
    )
    .bind(&read_pat.summary.id)
    .execute(&pool)
    .await
    .unwrap();
    let pat_exp_unix: i64 = sqlx::query_scalar(
        "SELECT floor(extract(epoch FROM expires_at))::int8 \
           FROM accounts.personal_access_tokens WHERE id = $1::uuid",
    )
    .bind(&read_pat.summary.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let resp = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    let clamped_claims = unverified_claims(body["access_token"].as_str().unwrap());
    let iat = clamped_claims["iat"].as_i64().unwrap();
    let exp = clamped_claims["exp"].as_i64().unwrap();
    assert!(exp < iat + ACCESS_TTL_SECS, "exp must be clamped below ACCESS_TTL_SECS");
    assert!(exp <= pat_exp_unix && exp >= pat_exp_unix - 2);
    assert_eq!(body["expires_in"].as_i64().unwrap(), exp - iat);

    // 7. Request parameter and authz error mapping.
    let no_resource = http
        .post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", TOKEN_EXCHANGE),
            ("client_id", client_id.as_str()),
            ("subject_token", read_pat.token.as_str()),
            ("subject_token_type", TOKEN_TYPE_PAT),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(no_resource.status(), 400);
    assert_eq!(
        no_resource.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_target"
    );

    let with_scope = http
        .post(format!("{base}{TOKEN}"))
        .form(&[
            ("grant_type", TOKEN_EXCHANGE),
            ("client_id", client_id.as_str()),
            ("subject_token", read_pat.token.as_str()),
            ("subject_token_type", TOKEN_TYPE_PAT),
            ("resource", RESOURCE_URL),
            ("scope", "openid"),
        ])
        .send()
        .await
        .unwrap();
    assert_eq!(with_scope.status(), 400);
    assert_eq!(
        with_scope.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_scope"
    );

    let bad_prefix = post_exchange(&http, &base, &client_id, "not_a_pat_token", RESOURCE_URL).await;
    assert_eq!(bad_prefix.status(), 400);
    assert_eq!(
        bad_prefix.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_grant"
    );

    fake.set_answer(FakeAnswer::Access(ResourceAccess::NotAResource));
    let not_res = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(not_res.status(), 400);
    assert_eq!(
        not_res.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_target"
    );

    fake.set_answer(FakeAnswer::Access(ResourceAccess::Denied));
    let denied = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(denied.status(), 400);
    assert_eq!(
        denied.json::<serde_json::Value>().await.unwrap()["error"],
        "access_denied"
    );

    fake.set_answer(FakeAnswer::Access(ResourceAccess::Listing {
        audience: audience.clone(),
        root_domains: Vec::new(),
    }));
    let listing = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(listing.status(), 500);
    assert_eq!(
        listing.json::<serde_json::Value>().await.unwrap()["error"],
        "server_error"
    );

    fake.set_answer(FakeAnswer::Fail(|| Error::unavailable("authz down")));
    let authz_err = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(authz_err.status(), 503);
    assert_eq!(
        authz_err.json::<serde_json::Value>().await.unwrap()["error"],
        "temporarily_unavailable"
    );

    fake.set_answer(FakeAnswer::Access(granted(SWAROG_AUDIENCE, "urc-repo1", &["read"])));
    let unsafe_aud = post_exchange(&http, &base, &client_id, &read_pat.token, RESOURCE_URL).await;
    assert_eq!(unsafe_aud.status(), 503);
    assert_eq!(
        unsafe_aud.json::<serde_json::Value>().await.unwrap()["error"],
        "temporarily_unavailable"
    );

    cleanup_user(&pool, &uid).await;
    delete_client(&pool, &client_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pat_revocation_leeway_expiry_suspension_and_user_delete_cascade() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let fake = FakeAuthz::answering(granted(&audience, "urc-repo1", &["read", "presign", "write"]));
    assert!(svc.authz.set(fake).is_ok());
    let base = serve_oidc(svc.clone()).await;
    let client_id = insert_exchange_client(&pool).await;
    let uid = register_user(&svc, "PatRev").await;
    let http = reqwest::Client::new();

    // 1. Live PAT exchange, then revoke_pat writes token_revocations(family_id) and rejects minted JWT in TokenState.
    let pat_live = svc
        .create_pat(
            Identity::user(&uid),
            "live".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    let resp = post_exchange(&http, &base, &client_id, &pat_live.token, RESOURCE_URL).await;
    assert_eq!(resp.status(), 200);
    let jwt_live = resp.json::<serde_json::Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    let state_before = svc.token_state().await.unwrap();
    assert!(Tokens::verify_for(
        &state_before,
        &jwt_live,
        std::slice::from_ref(&audience),
        Tokens::unix_now()
    )
    .is_some());

    assert!(
        svc.revoke_pat(Identity::user(&uid), pat_live.summary.id.clone())
            .await
            .unwrap()
            .revoked
    );
    let rev_rows: i64 =
        sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.token_revocations WHERE family_id = $1::uuid")
            .bind(&pat_live.summary.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(rev_rows, 1);
    let state_after = svc.token_state().await.unwrap();
    assert!(state_after.revoked_families.iter().any(|id| id == &pat_live.summary.id));
    assert!(
        Tokens::verify_for(
            &state_after,
            &jwt_live,
            std::slice::from_ref(&audience),
            Tokens::unix_now()
        )
        .is_none(),
        "revoked PAT JWT must be rejected in TokenState"
    );
    let revoked_exch = post_exchange(&http, &base, &client_id, &pat_live.token, RESOURCE_URL).await;
    assert_eq!(revoked_exch.status(), 400);
    assert_eq!(
        revoked_exch.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_grant"
    );

    // 2. PAT whose access_expires_at is inside ACCESS_EXP_LEEWAY still writes token_revocations(family_id) on revoke.
    let pat_leeway = svc
        .create_pat(
            Identity::user(&uid),
            "leeway".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    let leeway_secs = (ACCESS_EXP_LEEWAY.as_secs() / 2).max(1) as i64;
    sqlx::query(
        "UPDATE accounts.personal_access_tokens \
            SET access_expires_at = now() - make_interval(secs => $2) \
          WHERE id = $1::uuid",
    )
    .bind(&pat_leeway.summary.id)
    .bind(leeway_secs as f64)
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        svc.revoke_pat(Identity::user(&uid), pat_leeway.summary.id.clone())
            .await
            .unwrap()
            .revoked
    );
    let leeway_rev_rows: i64 =
        sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.token_revocations WHERE family_id = $1::uuid")
            .bind(&pat_leeway.summary.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(leeway_rev_rows, 1, "leeway window must still record family revocation");

    // 3. Expired PAT returns invalid_grant on exchange.
    let pat_exp = svc
        .create_pat(
            Identity::user(&uid),
            "exp".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE accounts.personal_access_tokens SET expires_at = now() - interval '1 second' WHERE id = $1::uuid",
    )
    .bind(&pat_exp.summary.id)
    .execute(&pool)
    .await
    .unwrap();
    let exp_exch = post_exchange(&http, &base, &client_id, &pat_exp.token, RESOURCE_URL).await;
    assert_eq!(exp_exch.status(), 400);
    assert_eq!(
        exp_exch.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_grant"
    );

    // 4. Suspended user PAT returns invalid_grant (ACCOUNT_SUSPENDED), then succeeds after enable.
    let pat_susp = svc
        .create_pat(
            Identity::user(&uid),
            "susp".into(),
            PAT_ACCESS_WRITE.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    svc.suspend_user(&uid, "operator:test").await.unwrap();
    let susp_exch = post_exchange(&http, &base, &client_id, &pat_susp.token, RESOURCE_URL).await;
    assert_eq!(susp_exch.status(), 400);
    let susp_body: serde_json::Value = susp_exch.json().await.unwrap();
    assert_eq!(susp_body["error"], "invalid_grant");
    assert_eq!(susp_body["error_description"], ACCOUNT_SUSPENDED);
    svc.enable_user(&uid).await.unwrap();

    // 5. delete_user_tx cascades PAT rows and invalidates minted PAT JWTs.
    let del_resp = post_exchange(&http, &base, &client_id, &pat_susp.token, RESOURCE_URL).await;
    assert_eq!(del_resp.status(), 200);
    let jwt_before_delete = del_resp.json::<serde_json::Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    let state_enabled = svc.token_state().await.unwrap();
    assert!(
        Tokens::verify_for(
            &state_enabled,
            &jwt_before_delete,
            std::slice::from_ref(&audience),
            Tokens::unix_now()
        )
        .is_some(),
        "re-enabled user PAT JWT must verify before deletion"
    );

    let ticket = svc.begin_delete(Identity::user(&uid)).await.unwrap();
    svc.delete_account(Identity::user(&uid), ticket.ticket).await.unwrap();

    let remaining_pats: i64 =
        sqlx::query_scalar("SELECT count(*)::int8 FROM accounts.personal_access_tokens WHERE user_id = $1::uuid")
            .bind(&uid)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining_pats, 0, "delete_user_tx must cascade personal_access_tokens");

    let state_deleted = svc.token_state().await.unwrap();
    assert!(
        Tokens::verify_for(
            &state_deleted,
            &jwt_before_delete,
            std::slice::from_ref(&audience),
            Tokens::unix_now()
        )
        .is_none(),
        "deleted user PAT JWT must be rejected in TokenState"
    );
    let deleted_exch = post_exchange(&http, &base, &client_id, &pat_susp.token, RESOURCE_URL).await;
    assert_eq!(deleted_exch.status(), 400);
    assert_eq!(
        deleted_exch.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_grant"
    );

    cleanup_user(&pool, &uid).await;
    delete_client(&pool, &client_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pat_cross_kind_revocations_and_cutoff_past_pat_expiry() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let fake = FakeAuthz::answering(granted(&audience, "urc-repo1", &["read"]));
    assert!(svc.authz.set(fake).is_ok());
    let base = serve_oidc(svc.clone()).await;
    let http = reqwest::Client::new();

    // Direction A: Revocation::Client(C) -> same-second PAT exchange -> suspend_user(U).
    let client_a = insert_exchange_client(&pool).await;
    let uid_a = register_user(&svc, "PatCrossA").await;
    let pat_a = svc
        .create_pat(
            Identity::user(&uid_a),
            "cross-a".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    assert!(svc.delete_client(&client_a).await.unwrap());
    let cut_a: i64 = sqlx::query_scalar(
        "UPDATE accounts.token_revocations \
            SET revoked_at = now() + interval '60 seconds' \
          WHERE client_id = $1 \
         RETURNING ceil(extract(epoch FROM revoked_at))::int8",
    )
    .bind(&client_a)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO accounts.oidc_clients \
           (client_id, display_name, grant_types, audience, redirect_uris, scopes) \
         VALUES ($1, 'PAT Client', $2, $3, $4, $5)",
    )
    .bind(&client_a)
    .bind(&[TOKEN_EXCHANGE][..])
    .bind(SWAROG_AUDIENCE)
    .bind(&["https://app.example/cb"][..])
    .bind(&["openid"][..])
    .execute(&pool)
    .await
    .unwrap();

    let resp_a = post_exchange(&http, &base, &client_a, &pat_a.token, RESOURCE_URL).await;
    assert_eq!(resp_a.status(), 200);
    let jwt_a = resp_a.json::<serde_json::Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(unverified_claims(&jwt_a)["iat"].as_i64().unwrap(), cut_a + 1);
    let state_a_before = svc.token_state().await.unwrap();
    assert!(Tokens::verify_for(
        &state_a_before,
        &jwt_a,
        std::slice::from_ref(&audience),
        Tokens::unix_now()
    )
    .is_some());

    svc.suspend_user(&uid_a, "operator:test").await.unwrap();
    let state_a_after = svc.token_state().await.unwrap();
    assert!(
        Tokens::verify_for(
            &state_a_after,
            &jwt_a,
            std::slice::from_ref(&audience),
            Tokens::unix_now()
        )
        .is_none(),
        "user revocation must reject a PAT JWT whose iat was raised by an earlier client revocation"
    );

    // Direction B: suspend_user(U) + enable_user(U) -> same-second PAT exchange -> Revocation::Client(C).
    let client_b = insert_exchange_client(&pool).await;
    let uid_b = register_user(&svc, "PatCrossB").await;
    let pat_b = svc
        .create_pat(
            Identity::user(&uid_b),
            "cross-b".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    svc.suspend_user(&uid_b, "operator:test").await.unwrap();
    let cut_b: i64 = sqlx::query_scalar(
        "UPDATE accounts.token_revocations \
            SET revoked_at = now() + interval '60 seconds' \
          WHERE user_id = $1::uuid \
         RETURNING ceil(extract(epoch FROM revoked_at))::int8",
    )
    .bind(&uid_b)
    .fetch_one(&pool)
    .await
    .unwrap();
    svc.enable_user(&uid_b).await.unwrap();

    let resp_b = post_exchange(&http, &base, &client_b, &pat_b.token, RESOURCE_URL).await;
    assert_eq!(resp_b.status(), 200);
    let jwt_b = resp_b.json::<serde_json::Value>().await.unwrap()["access_token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(unverified_claims(&jwt_b)["iat"].as_i64().unwrap(), cut_b + 1);
    let state_b_before = svc.token_state().await.unwrap();
    assert!(Tokens::verify_for(
        &state_b_before,
        &jwt_b,
        std::slice::from_ref(&audience),
        Tokens::unix_now()
    )
    .is_some());

    assert!(svc.delete_client(&client_b).await.unwrap());
    let state_b_after = svc.token_state().await.unwrap();
    assert!(
        Tokens::verify_for(
            &state_b_after,
            &jwt_b,
            std::slice::from_ref(&audience),
            Tokens::unix_now()
        )
        .is_none(),
        "client revocation must reject a PAT JWT whose iat was raised by an earlier user revocation"
    );

    // Non-drift: a user without any exchanged PAT does not inherit cross-kind client revocation drift.
    let uid_no_pat = register_user(&svc, "PatNoPat").await;
    svc.suspend_user(&uid_no_pat, "operator:test").await.unwrap();
    let ahead_secs: f64 = sqlx::query_scalar(
        "SELECT extract(epoch FROM (revoked_at - now()))::float8 \
           FROM accounts.token_revocations WHERE user_id = $1::uuid",
    )
    .bind(&uid_no_pat)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        ahead_secs < 5.0,
        "user without PATs must not drift to client revocation cut-off: {ahead_secs}"
    );

    // Edge case: revocation cut-off pushes iat past pat_expires_at_unix -> invalid_grant.
    let client_c = insert_exchange_client(&pool).await;
    let uid_c = register_user(&svc, "PatPastExp").await;
    let pat_c = svc
        .create_pat(
            Identity::user(&uid_c),
            "past-exp".into(),
            PAT_ACCESS_READ.into(),
            None,
            30,
            false,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE accounts.personal_access_tokens \
            SET expires_at = now() + interval '5 seconds' \
          WHERE id = $1::uuid",
    )
    .bind(&pat_c.summary.id)
    .execute(&pool)
    .await
    .unwrap();
    svc.suspend_user(&uid_c, "operator:test").await.unwrap();
    sqlx::query(
        "UPDATE accounts.token_revocations \
            SET revoked_at = now() + interval '15 seconds' \
          WHERE user_id = $1::uuid",
    )
    .bind(&uid_c)
    .execute(&pool)
    .await
    .unwrap();
    svc.enable_user(&uid_c).await.unwrap();

    let past_exp = post_exchange(&http, &base, &client_c, &pat_c.token, RESOURCE_URL).await;
    assert_eq!(past_exp.status(), 400);
    assert_eq!(
        past_exp.json::<serde_json::Value>().await.unwrap()["error"],
        "invalid_grant"
    );

    sqlx::query(
        "DELETE FROM accounts.token_revocations \
          WHERE user_id IN ($1::uuid, $2::uuid, $3::uuid, $4::uuid) \
             OR client_id IN ($5, $6, $7)",
    )
    .bind(&uid_a)
    .bind(&uid_b)
    .bind(&uid_no_pat)
    .bind(&uid_c)
    .bind(&client_a)
    .bind(&client_b)
    .bind(&client_c)
    .execute(&pool)
    .await
    .unwrap();
    cleanup_user(&pool, &uid_a).await;
    cleanup_user(&pool, &uid_b).await;
    cleanup_user(&pool, &uid_no_pat).await;
    cleanup_user(&pool, &uid_c).await;
    delete_client(&pool, &client_a).await;
    delete_client(&pool, &client_b).await;
    delete_client(&pool, &client_c).await;
}
