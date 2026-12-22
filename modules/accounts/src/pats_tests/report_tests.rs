//! The report right of a personal access token: the migration that adds it, who may create one, the
//! `accountsapi::ReportTokens` check and the token exchange, which ignores the right.

use accountsapi::{CreatedPat, ReportTokens as _, REPORT_TOKEN_REFUSED};
use lifecycle::{Context, Module as _};

use super::*;
use crate::tests::dev_kek;
use crate::Accounts;

const REPO: &str = "urc-0123456789abcdef0123456789abcdef";
const OTHER_REPO: &str = "urc-fedcba9876543210fedcba9876543210";

async fn create(
    svc: &Service,
    uid: &str,
    access: &str,
    resource: Option<&str>,
    report: bool,
) -> Result<CreatedPat, Error> {
    svc.create_pat(
        Identity::user(uid),
        "ci".into(),
        access.into(),
        resource.map(str::to_string),
        30,
        report,
    )
    .await
}

async fn check(svc: &Service, token: &str, resource_id: &str) -> Result<String, (Status, String)> {
    svc.check_report_token(token.to_string(), resource_id.to_string())
        .await
        .map_err(|e| (e.status, e.msg))
}

async fn last_used(pool: &PgPool, pat: &CreatedPat) -> Option<String> {
    sqlx::query_scalar("SELECT last_used_at::text FROM accounts.personal_access_tokens WHERE id = $1::uuid")
        .bind(&pat.summary.id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Every token row without `report` and every constraint of the table.
async fn tokens_and_constraints(pool: &PgPool) -> (String, String) {
    sqlx::query_as(
        "SELECT (SELECT string_agg((to_jsonb(t) - 'report')::text, ',' ORDER BY id) \
                   FROM accounts.personal_access_tokens t), \
                (SELECT string_agg(conname || pg_get_constraintdef(oid), ',' ORDER BY conname) \
                   FROM pg_constraint WHERE conrelid = 'accounts.personal_access_tokens'::regclass)",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn boot(pool: &PgPool) {
    let ctx = Context::with_db(pool.clone());
    let accounts = Accounts::with_signing_kek(dev_kek());
    accounts.register(&ctx).unwrap();
    accounts.migrate(&ctx).await.unwrap();
}

/// A throwaway database holds the live host's table, without `report`, and one token per access.
#[tokio::test(flavor = "multi_thread")]
async fn boot_over_tokens_without_the_report_column_keeps_them_without_the_right() {
    let Some(pool) = test_pool().await else { return };
    let database: String = sqlx::query_scalar("SELECT 'accounts_pat_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |pool: PgPool, sql: String| async move {
        sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap();
    };
    run(pool.clone(), format!("CREATE DATABASE {database}")).await;
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let scratch = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap();
    // Its own task, so a failed assertion still drops the database.
    let live = scratch.clone();
    let outcome = tokio::spawn(async move {
        boot(&live).await;
        for sql in [
            "ALTER TABLE accounts.personal_access_tokens DROP COLUMN report",
            "WITH u AS (INSERT INTO accounts.users (display_name, discriminator) VALUES ('Live', '0001') RETURNING id), \
                  h AS (INSERT INTO accounts.handles (display_name_lower, discriminator, user_id) \
                        SELECT 'live', '0001', id FROM u) \
             INSERT INTO accounts.personal_access_tokens \
                 (user_id, name, prefix, secret_hash, scope_access, scope_resource, expires_at, last_used_at) \
             SELECT id, 'r', 'lore_pat_a', '\\x01'::bytea, 'read', NULL, now() + interval '9 days', now() FROM u \
             UNION ALL \
             SELECT id, 'w', 'lore_pat_b', '\\x02'::bytea, 'write', 'urc-0123456789abcdef0123456789abcdef', \
                    now() + interval '9 days', NULL FROM u",
        ] {
            sqlx::query(sql).execute(&live).await.unwrap();
        }
        let before = tokens_and_constraints(&live).await;
        for _ in 0..2 {
            boot(&live).await;
            assert_eq!(tokens_and_constraints(&live).await, before, "no token or CHECK changed");
            let rights: Vec<Option<bool>> = sqlx::query_scalar("SELECT report FROM accounts.personal_access_tokens")
                .fetch_all(&live)
                .await
                .unwrap();
            assert_eq!(rights, [Some(false), Some(false)]);
        }
    })
    .await;
    scratch.close().await;
    run(pool.clone(), format!("DROP DATABASE {database} WITH (FORCE)")).await;
    outcome.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_report_right_needs_a_token_limited_to_one_repository() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = register_user(&svc, "PatRep").await;

    for resource in [
        None,
        Some("urc-*"),
        Some("urc-repo1"),
        Some(&REPO[4..]),
        Some("urc-0123456789ABCDEF0123456789ABCDEF"),
    ] {
        let refused = create(&svc, &uid, PAT_ACCESS_WRITE, resource, true).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid, "{resource:?}");
    }
    assert!(svc.list_pats(Identity::user(&uid)).await.unwrap().is_empty());

    let reporting = create(&svc, &uid, PAT_ACCESS_READ, Some(REPO), true).await.unwrap();
    let plain = create(&svc, &uid, PAT_ACCESS_READ, Some(REPO), false).await.unwrap();
    assert!(reporting.summary.report && !plain.summary.report);
    let listed = svc.list_pats(Identity::user(&uid)).await.unwrap();
    assert_eq!(listed, [plain.summary, reporting.summary]);

    let older: accountsapi::profile_rpc::CreatePatRequest = serde_json::from_value(serde_json::json!({
        "name": "ci", "access": "read", "resource": REPO, "expires_in_days": 30
    }))
    .expect("a body without `report` is still a request");
    assert!(!older.report);

    cleanup_user(&pool, &uid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_check_takes_a_live_report_token_of_the_repository_and_refuses_every_other_alike() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let uid = register_user(&svc, "PatChk").await;
    let suspended_uid = register_user(&svc, "PatSus").await;
    let good = create(&svc, &uid, PAT_ACCESS_READ, Some(REPO), true).await.unwrap();
    let foreign = create(&svc, &uid, PAT_ACCESS_WRITE, Some(OTHER_REPO), true)
        .await
        .unwrap();
    let read_only = create(&svc, &uid, PAT_ACCESS_READ, Some(REPO), false).await.unwrap();
    let writing = create(&svc, &uid, PAT_ACCESS_WRITE, Some(REPO), false).await.unwrap();
    let unlimited = create(&svc, &uid, PAT_ACCESS_WRITE, None, false).await.unwrap();
    let expired = create(&svc, &uid, PAT_ACCESS_READ, Some(REPO), true).await.unwrap();
    let revoked = create(&svc, &uid, PAT_ACCESS_READ, Some(REPO), true).await.unwrap();
    let suspended = create(&svc, &suspended_uid, PAT_ACCESS_READ, Some(REPO), true)
        .await
        .unwrap();

    for pat in [&good, &expired, &revoked] {
        assert_eq!(check(&svc, &pat.token, REPO).await, Ok(uid.clone()));
        assert!(last_used(&pool, pat).await.is_some(), "a check is a use");
    }
    assert_eq!(check(&svc, &foreign.token, OTHER_REPO).await, Ok(uid.clone()));
    assert_eq!(check(&svc, &suspended.token, REPO).await, Ok(suspended_uid.clone()));

    sqlx::query("UPDATE accounts.personal_access_tokens SET expires_at = now() WHERE id = $1::uuid")
        .bind(&expired.summary.id)
        .execute(&pool)
        .await
        .unwrap();
    svc.revoke_pat(Identity::user(&uid), revoked.summary.id.clone())
        .await
        .unwrap();
    svc.suspend_user(&suspended_uid, "operator:test").await.unwrap();

    let used = last_used(&pool, &suspended).await;
    let unknown = format!("{PAT_PREFIX}{}", URL_SAFE_NO_PAD.encode([7u8; 32]));
    for (why, token, resource_id) in [
        ("expired", expired.token.as_str(), REPO),
        ("revoked", &revoked.token, REPO),
        ("suspended owner", &suspended.token, REPO),
        ("foreign", &foreign.token, REPO),
        ("read-only", &read_only.token, REPO),
        ("write without the right", &writing.token, REPO),
        ("unlimited", &unlimited.token, REPO),
        ("unknown", &unknown, REPO),
        ("not a PAT", "x", REPO),
        ("empty", "", REPO),
        ("wildcard", &good.token, "urc-*"),
        ("bare id", &good.token, &REPO[4..]),
        ("NUL in the resource", &good.token, "urc-\0"),
    ] {
        assert_eq!(
            check(&svc, token, resource_id).await,
            Err((Status::Unauthorized, REPORT_TOKEN_REFUSED.to_string())),
            "{why}"
        );
    }
    assert_eq!(last_used(&pool, &suspended).await, used, "a refusal is not a use");
    assert_eq!(last_used(&pool, &read_only).await, None);

    cleanup_user(&pool, &uid).await;
    cleanup_user(&pool, &suspended_uid).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn exchanging_a_token_with_the_right_gives_the_same_lore_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let fake = FakeAuthz::answering(granted(
        &audience,
        REPO,
        &["read", "presign", "write", "review", "admin"],
    ));
    assert!(svc.authz.set(fake).is_ok());
    let base = serve_oidc(svc.clone()).await;
    let client_id = insert_exchange_client(&pool).await;
    let uid = register_user(&svc, "PatSame").await;
    let http = reqwest::Client::new();

    for (access, permission) in [
        (PAT_ACCESS_READ, serde_json::json!(["read", "presign"])),
        (PAT_ACCESS_WRITE, serde_json::json!(["read", "presign", "write"])),
    ] {
        let mut minted = Vec::new();
        for report in [false, true] {
            let pat = create(&svc, &uid, access, Some(REPO), report).await.unwrap();
            let resp = post_exchange(&http, &base, &client_id, &pat.token, RESOURCE_URL).await;
            assert_eq!(resp.status(), 200);
            let body: serde_json::Value = resp.json().await.unwrap();
            let mut claims = unverified_claims(body["access_token"].as_str().unwrap());
            assert_eq!(claims["sid"], pat.summary.id.as_str());
            assert_eq!(
                claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap(),
                ACCESS_TTL_SECS
            );
            for per_mint in ["sid", "iat", "exp", "jti"] {
                claims.as_object_mut().unwrap().remove(per_mint);
            }
            minted.push(claims);
        }
        assert_eq!(minted[0], minted[1]);
        assert_eq!(
            minted[1]["resources"],
            serde_json::json!([{ "resource_id": REPO, "permission": permission }])
        );
    }

    cleanup_user(&pool, &uid).await;
    delete_client(&pool, &client_id).await;
}
