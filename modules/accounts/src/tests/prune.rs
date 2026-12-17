//! The durable session-prune reaction: accounts reacts to
//! `scheduler.fired{name:"accounts-sessions-prune"}` and deletes expired token rows on the
//! delivery tx. The [`PruneHandler`] is driven directly against a real sqlx tx (the same
//! shape the asyncevents plane's consume runs the handler in), so these exercise the
//! DELETE + name-filter without the transport internals. A child of `tests` so it reuses
//! that module's live-DB harness (`test_pool`/`wired`/`suffix`/`cleanup_user`) and its
//! once-per-binary schema serialization.

use super::*;
use crate::jwt::Tokens;

/// The token family `refresh_token` belongs to.
async fn family_of(pool: &PgPool, refresh_token: &str) -> String {
    sqlx::query_scalar("SELECT family_id::text FROM accounts.refresh_tokens WHERE token = $1")
        .bind(refresh_token)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Inserts a refresh token for `user_id` in family `family_id` with an explicit
/// `expires_at` relative to now (positive = future/live, negative = past/expired),
/// returning its token.
async fn insert_refresh(pool: &PgPool, user_id: &str, family_id: &str, offset_days: i32) -> String {
    let token = store::new_token();
    sqlx::query(
        "INSERT INTO accounts.refresh_tokens (token, user_id, family_id, expires_at) \
         VALUES ($1, $2::uuid, $3::uuid, now() + make_interval(days => $4))",
    )
    .bind(&token)
    .bind(user_id)
    .bind(family_id)
    .bind(offset_days)
    .execute(pool)
    .await
    .expect("insert refresh token");
    token
}

/// Whether a refresh token `token` still exists.
async fn refresh_exists(pool: &PgPool, token: &str) -> bool {
    let (n,): (i64,) = sqlx::query_as("SELECT count(*)::int8 FROM accounts.refresh_tokens WHERE token = $1")
        .bind(token)
        .fetch_one(pool)
        .await
        .unwrap();
    n == 1
}

/// Drives the prune handler with a `scheduler.fired{name}` payload inside a committed tx —
/// the same shape the asyncevents plane's consume runs the handler in.
async fn deliver_prune(pool: &PgPool, handler: &PruneHandler, name: &str) {
    let payload = serde_json::to_vec(&serde_json::json!({ "name": name })).unwrap();
    let mut tx = pool.begin().await.unwrap();
    let delivery = Delivery {
        event_id: "accounts:test",
        tx: bus::AnyTx::new(&mut *tx),
    };
    handler.call(delivery, payload).await.unwrap();
    tx.commit().await.unwrap();
}

/// The prune reaction deletes ONLY expired refresh tokens, and ONLY for the
/// `accounts-sessions-prune` schedule name; a live one survives, and a foreign
/// schedule name is a committed no-op.
#[tokio::test(flavor = "multi_thread")]
async fn prune_deletes_only_expired_refresh_tokens_for_prune_name() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    // A real user (register mints one) supplies the refresh tokens' FK targets.
    let email = format!("prune-{}@test.local", suffix());
    let sess = svc
        .register(email, "pw".into(), "Prune".into(), test_client())
        .await
        .unwrap();
    let pid = sess.user_id.clone();
    let family = family_of(&pool, &sess.refresh_token).await;

    let expired = insert_refresh(&pool, &pid, &family, -1).await; // expires_at 1 day in the past
    let live = insert_refresh(&pool, &pid, &family, 30).await; // still valid

    let handler = PruneHandler { svc: svc.clone() };

    // A non-prune schedule name must NOT prune (proves the name filter) — still commits.
    deliver_prune(&pool, &handler, "some-other-job").await;
    assert!(
        refresh_exists(&pool, &expired).await,
        "foreign schedule name pruned an expired refresh token"
    );

    // accounts-sessions-prune: the expired refresh token goes, the live one stays.
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;
    assert!(
        !refresh_exists(&pool, &expired).await,
        "expired refresh token survived prune"
    );
    assert!(refresh_exists(&pool, &live).await, "live refresh token was pruned");

    cleanup_user(&pool, &pid).await;
}

/// The delete-ticket leg of the same prune reaction: an EXPIRED delete ticket is removed
/// by `accounts-sessions-prune`; a LIVE one is not. Pre-fix the prune handler only touched
/// token rows, so an expired ticket row would accumulate forever.
#[tokio::test(flavor = "multi_thread")]
async fn prune_deletes_expired_delete_ticket_keeps_live_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let expired_sess = svc
        .register(
            format!("prune-ticket-exp-{}@test.local", suffix()),
            "pw".into(),
            "PruneTickExp".into(),
            test_client(),
        )
        .await
        .unwrap();
    let live_sess = svc
        .register(
            format!("prune-ticket-live-{}@test.local", suffix()),
            "pw".into(),
            "PruneTickLive".into(),
            test_client(),
        )
        .await
        .unwrap();
    let expired_pid = expired_sess.user_id.clone();
    let live_pid = live_sess.user_id.clone();

    let expired_ticket = svc.begin_delete(Identity::user(&expired_pid)).await.unwrap().ticket;
    let live_ticket = svc.begin_delete(Identity::user(&live_pid)).await.unwrap().ticket;

    sqlx::query(
        "UPDATE accounts.delete_tickets SET expires_at = now() - interval '1 minute' \
          WHERE user_id = $1::uuid",
    )
    .bind(&expired_pid)
    .execute(&pool)
    .await
    .unwrap();

    let handler = PruneHandler { svc: svc.clone() };
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;

    let (expired_n,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM accounts.delete_tickets WHERE user_id = $1::uuid AND ticket = $2")
            .bind(&expired_pid)
            .bind(&expired_ticket)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(expired_n, 0, "an expired delete ticket must be pruned");

    let (live_n,): (i64,) =
        sqlx::query_as("SELECT count(*) FROM accounts.delete_tickets WHERE user_id = $1::uuid AND ticket = $2")
            .bind(&live_pid)
            .bind(&live_ticket)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(live_n, 1, "a live delete ticket must survive the prune");

    cleanup_user(&pool, &expired_pid).await;
    cleanup_user(&pool, &live_pid).await;
}

/// A foreign schedule name is a committed no-op AT THE HANDLER BOUNDARY (returns Ok, the
/// tick is marked processed, nothing deleted) even with an expired refresh token present — the
/// filter is the whole point of subscribing raw to `scheduler.fired`.
#[tokio::test(flavor = "multi_thread")]
async fn foreign_schedule_name_is_a_committed_noop() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;

    let email = format!("noop-{}@test.local", suffix());
    let sess = svc
        .register(email, "pw".into(), "Noop".into(), test_client())
        .await
        .unwrap();
    let pid = sess.user_id.clone();
    let family = family_of(&pool, &sess.refresh_token).await;
    let expired = insert_refresh(&pool, &pid, &family, -1).await;

    let handler = PruneHandler { svc: svc.clone() };
    // Succeeds (no panic/err) AND leaves the expired row intact.
    deliver_prune(&pool, &handler, "audit-prune").await;
    assert!(
        refresh_exists(&pool, &expired).await,
        "a foreign schedule name must not prune refresh tokens"
    );

    cleanup_user(&pool, &pid).await;
}

/// The browser-session leg of the prune reaction: an expired browser session is already
/// absent to the lookup, and `accounts-sessions-prune` deletes its row; a live one stays.
#[tokio::test(flavor = "multi_thread")]
async fn prune_deletes_expired_browser_session_keeps_live_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("prune-browser-{}@test.local", suffix());
    let pid = svc
        .register(email, "pw".into(), "PruneBrowser".into(), test_client())
        .await
        .unwrap()
        .user_id;
    let expired = svc.store.create_browser_session(&pid).await.unwrap().unwrap();
    let live = svc.store.create_browser_session(&pid).await.unwrap().unwrap();
    sqlx::query(
        "UPDATE accounts.browser_sessions SET expires_at = now() - interval '1 minute' \
          WHERE csrf_token = $1",
    )
    .bind(&expired.csrf_token)
    .execute(&pool)
    .await
    .unwrap();

    let expired_read = svc.store.browser_session(&expired.token).await.unwrap();
    let handler = PruneHandler { svc: svc.clone() };
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT csrf_token FROM accounts.browser_sessions WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_all(&pool)
            .await
            .unwrap();
    let live_read = svc.store.browser_session(&live.token).await.unwrap();
    cleanup_user(&pool, &pid).await;

    assert!(expired_read.is_none(), "an expired browser session is not returned");
    assert_eq!(
        rows,
        vec![live.csrf_token.clone()],
        "the prune removes only the expired row"
    );
    assert_eq!(
        live_read.map(|s| s.user_id),
        Some(pid),
        "the live session still resolves"
    );
}

/// The token-family leg of the prune reaction: a family whose access lapsed and whose
/// refresh tokens all expired goes; one still holding a live refresh token stays, and so
/// does one whose access token is still live though its refresh tokens expired.
#[tokio::test(flavor = "multi_thread")]
async fn prune_deletes_a_family_only_once_nothing_in_it_grants_access() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("prune-fam-{}@test.local", suffix());
    let dead = svc
        .register(email.clone(), "pw".into(), "PruneFam".into(), test_client())
        .await
        .unwrap();
    let refreshable = svc.login(email.clone(), "pw".into(), test_client()).await.unwrap();
    let live_access = svc.login(email, "pw".into(), test_client()).await.unwrap();
    let pid = dead.user_id.clone();
    let dead_family = family_of(&pool, &dead.refresh_token).await;
    let refreshable_family = family_of(&pool, &refreshable.refresh_token).await;
    let live_access_family = family_of(&pool, &live_access.refresh_token).await;
    sqlx::query(
        "UPDATE accounts.token_families SET access_expires_at = now() - interval '1 minute' \
          WHERE id = ANY($1::text[]::uuid[])",
    )
    .bind(&[dead_family.as_str(), refreshable_family.as_str()][..])
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE accounts.refresh_tokens SET expires_at = now() - interval '1 minute' \
          WHERE family_id = ANY($1::text[]::uuid[])",
    )
    .bind(&[dead_family.as_str(), live_access_family.as_str()][..])
    .execute(&pool)
    .await
    .unwrap();

    let handler = PruneHandler { svc: svc.clone() };
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;
    let mut left: Vec<String> =
        sqlx::query_scalar("SELECT id::text FROM accounts.token_families WHERE user_id = $1::uuid")
            .bind(&pid)
            .fetch_all(&pool)
            .await
            .unwrap();
    cleanup_user(&pool, &pid).await;

    left.sort();
    let mut kept = vec![refreshable_family, live_access_family];
    kept.sort();
    assert_eq!(left, kept, "only the family with nothing live is pruned");
}

/// Inserts a user revocation whose `expires_at` is `now() + offset`, returning its id.
async fn insert_revocation(pool: &PgPool, offset: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO accounts.token_revocations (user_id, revoked_at, expires_at) \
         VALUES (gen_random_uuid(), now(), now() + $1::interval) RETURNING id",
    )
    .bind(offset)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn revocation_exists(pool: &PgPool, id: i64) -> bool {
    sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM accounts.token_revocations WHERE id = $1)")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `accounts-sessions-prune` deletes a revocation past its `expires_at` and keeps one
/// that can still refuse a token.
#[tokio::test(flavor = "multi_thread")]
async fn prune_deletes_only_expired_revocations() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let expired = insert_revocation(&pool, "-1 second").await;
    let live = insert_revocation(&pool, "1 hour").await;

    deliver_prune(&pool, &PruneHandler { svc: svc.clone() }, PRUNE_SCHEDULE_NAME).await;
    assert!(
        !revocation_exists(&pool, expired).await,
        "expired revocation survived prune"
    );
    assert!(revocation_exists(&pool, live).await, "live revocation was pruned");

    sqlx::query("DELETE FROM accounts.token_revocations WHERE id = $1")
        .bind(live)
        .execute(&pool)
        .await
        .unwrap();
}

/// The kids `tokens` publishes in `token_state`, read past its JWKS cache window.
async fn published_kids(tokens: &Tokens, elapsed: &std::sync::Mutex<Duration>) -> Vec<String> {
    *elapsed.lock().unwrap() += crate::signing_keys::JWKS_CACHE_TTL;
    tokens
        .snapshot()
        .await
        .unwrap()
        .keys
        .into_iter()
        .map(|k| k.kid)
        .collect()
}

/// The `accounts-sessions-prune` fire retires a `retiring` signing key only once the active
/// key's `created_at` is older than `RETIRE_AFTER`; until then `token_state` (and the JWKS it
/// reads) still serves it.
#[tokio::test(flavor = "multi_thread")]
async fn prune_retires_a_retiring_signing_key_only_past_the_retire_bound() {
    use crate::signing_keys::RETIRE_AFTER;
    use std::time::Instant;

    let Some(pool) = test_pool().await else { return };
    let (ctx, _svc) = wired(&pool).await;
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let schema = format!("accounts_keys_retire_{}_{nanos}", std::process::id());
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .execute(&pool)
        .await
        .unwrap();
    crate::signing_keys::migrate_signing_keys(&pool, &schema, &dev_kek())
        .await
        .unwrap();
    let start = Instant::now();
    let elapsed = Arc::new(Mutex::new(Duration::ZERO));
    let clock: crate::signing_keys::Clock = {
        let elapsed = elapsed.clone();
        Arc::new(move || start + *elapsed.lock().unwrap())
    };
    let svc = Arc::new(Service {
        tokens: Tokens::with_clock(
            pool.clone(),
            &schema,
            accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
            Arc::new(OnceLock::from(dev_kek())),
            clock,
        ),
        store: Store { pool: pool.clone() },
        bus: ctx.bus().clone(),
        open_registration: true,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier: Arc::new(ArgonVerifier),
    });
    let handler = PruneHandler { svc: svc.clone() };
    let rotated = svc.tokens.rotate_signing_key().await.unwrap();
    let status = || async {
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(format!(
            "SELECT status FROM {schema}.signing_keys WHERE kid = $1"
        )))
        .bind(&rotated.retiring_kid)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let age_active = |by: Duration| {
        let query = format!(
            "UPDATE {schema}.signing_keys SET created_at = now() - make_interval(secs => $1) \
             WHERE status = 'active'"
        );
        let pool = pool.clone();
        async move {
            sqlx::query(sqlx::AssertSqlSafe(query))
                .bind(by.as_secs_f64())
                .execute(&pool)
                .await
                .unwrap()
        }
    };

    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE {schema}.signing_keys SET created_at = now() - interval '1 day' WHERE kid = $1"
    )))
    .bind(&rotated.retiring_kid)
    .execute(&pool)
    .await
    .unwrap();
    age_active(RETIRE_AFTER - Duration::from_secs(5)).await;
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;
    let inside = (status().await, published_kids(&svc.tokens, &elapsed).await);
    age_active(RETIRE_AFTER + Duration::from_secs(5)).await;
    deliver_prune(&pool, &handler, "some-other-job").await;
    let foreign = status().await;
    deliver_prune(&pool, &handler, PRUNE_SCHEDULE_NAME).await;
    let past = (status().await, published_kids(&svc.tokens, &elapsed).await);
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(inside.0, "retiring", "retired before RETIRE_AFTER");
    assert!(
        inside.1.contains(&rotated.retiring_kid),
        "token_state dropped the retiring key"
    );
    assert!(
        inside.1.contains(&rotated.active_kid),
        "token_state lacks the active key"
    );
    assert_eq!(foreign, "retiring", "a foreign schedule name retired a key");
    assert_eq!(past.0, "retired", "the retiring key outlived RETIRE_AFTER");
    assert_eq!(past.1, [rotated.active_kid], "token_state still serves a retired key");
}
