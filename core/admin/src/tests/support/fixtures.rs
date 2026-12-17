//! Live-Postgres fixtures: the test DSN, the env knobs, wired engines, users and sessions, plus the DB probes and trigger guards a test watches.

use super::*;

pub(in crate::tests) const DEFAULT_DSN: &str =
    "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

pub(in crate::tests) fn login_reaper_is_owned(admin: &Admin) -> bool {
    admin
        .login_reaper
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some()
}

/// Serializes the env-mutating tests below — the knobs are process-global.
pub(in crate::tests) static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Runs `f` with the given env var set (or cleared), restoring the prior value.
pub(in crate::tests) fn with_env(key: &str, val: Option<&str>, f: impl FnOnce()) {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let prev = std::env::var(key).ok();
    match val {
        Some(v) => std::env::set_var(key, v),
        None => std::env::remove_var(key),
    }
    f();
    match prev {
        Some(v) => std::env::set_var(key, v),
        None => std::env::remove_var(key),
    }
}

/// Migrates BOTH the asyncevents plane and the admin schema; the DDL runners
/// serialize concurrent callers.
pub(in crate::tests) async fn ensure_schema(pool: &PgPool) {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let ctx = Context::with_db(pool.clone());
    let admin = Admin::new();
    admin.register(&ctx).unwrap();
    admin.migrate(&ctx).await.unwrap();
}

/// A wired live state: real pool, real durable transport (`emit_tx` appends to
/// `asyncevents.events`).
pub(in crate::tests) async fn wired(pool: &PgPool, open: bool, cookie_secure: bool) -> (Context, Arc<AdminState>) {
    wired_with_verifier(pool, open, cookie_secure, Arc::new(ArgonVerifier)).await
}

pub(in crate::tests) async fn wired_with_verifier(
    pool: &PgPool,
    open: bool,
    cookie_secure: bool,
    verifier: Arc<dyn PasswordVerifier>,
) -> (Context, Arc<AdminState>) {
    ensure_schema(pool).await;
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let st = Arc::new(AdminState {
        env: render::env().unwrap(),
        pool: pool.clone(),
        bus: ctx.bus().clone(),
        open,
        cookie_secure,
        deployment: None,
        trusted: Vec::new(),
        login_slots: Arc::new(tokio::sync::Semaphore::new(32)),
        argon_permits: Arc::new(tokio::sync::Semaphore::new(2)),
        login_limiter: httpmw::IpLimiter::new("admin_login", 1_000.0, 1_000),
        login_attempt_gc_requests: AtomicU64::new(0),
        verifier,
    });
    (ctx, st)
}

/// Per-test unique suffix (parallel-safe, plus wall-clock so reruns never collide).
pub(in crate::tests) static UNIQ: AtomicU32 = AtomicU32::new(0);

pub(in crate::tests) fn uniq(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    format!("{prefix}-{t}-{n}")
}

pub(in crate::tests) async fn create_user(pool: &PgPool, username: &str, pass: &str) {
    let hash = hash_password(pass).unwrap();
    sqlx::query("INSERT INTO admin.users (username, pass_hash, role) VALUES ($1, $2, 'admin')")
        .bind(username)
        .bind(&hash)
        .execute(pool)
        .await
        .unwrap();
}

/// Test teardown: the user row (sessions CASCADE), its attempt rows, and its
/// durable events.
pub(in crate::tests) async fn cleanup_user(pool: &PgPool, username: &str) {
    let _ = sqlx::query("DELETE FROM admin.users WHERE username = $1")
        .bind(username)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM admin.login_attempts WHERE subject = $1")
        .bind(format!("user:{username}"))
        .execute(pool)
        .await;
    let _ = asyncevents::testing::cleanup_events(pool, "actor", username).await;
}

pub(in crate::tests) async fn cleanup_ip(pool: &PgPool, ip: &str) {
    let _ = sqlx::query("DELETE FROM admin.login_attempts WHERE subject = $1")
        .bind(format!("ip:{ip}"))
        .execute(pool)
        .await;
}

/// Counts `admin.action` rows by one payload key + the action value. Direct plane
/// SQL is sanctioned in test files (archcheck rule 14b exempts tests).
pub(in crate::tests) async fn action_rows(pool: &PgPool, key: &str, value: &str, action: &str) -> i64 {
    let (n,): (i64,) = sqlx::query_as(
        "SELECT count(*) FROM asyncevents.events
         WHERE topic = 'admin.action' AND payload->>$1 = $2 AND payload->>'action' = $3",
    )
    .bind(key)
    .bind(value)
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap();
    n
}

pub(in crate::tests) async fn attempts_row(pool: &PgPool, subject: &str) -> Option<(i32, bool)> {
    sqlx::query_as("SELECT fails, locked_until IS NOT NULL FROM admin.login_attempts WHERE subject = $1")
        .bind(subject)
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// An `operator` session cookie for a fresh user, who is below `secrets`' admin column.
pub(in crate::tests) async fn operator_cookie(pool: &PgPool, user: &str) -> String {
    sqlx::query("INSERT INTO admin.users (username, pass_hash, role) VALUES ($1, 'unused', 'operator')")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    let token = uniq("tok");
    sqlx::query(
        "INSERT INTO admin.sessions (token, username, csrf_token, expires_at)
         VALUES ($1, $2, 'csrf', now() + interval '1 hour')",
    )
    .bind(token_digest(&token))
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    format!("{SESSION_COOKIE}={token}")
}

/// The flash rows whose message is `mark`.
pub(in crate::tests) async fn flashes(pool: &PgPool, mark: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.reveals WHERE reveal::jsonb ->> 'message' = $1")
        .bind(mark)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Sets `column` of form row `id` to `secs` seconds before Postgres `now()`.
pub(in crate::tests) async fn set_ago(pool: &PgPool, id: &str, column: &str, secs: i64) {
    let sql = format!("UPDATE admin.forms SET {column} = now() - make_interval(secs => $2) WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(secs as f64)
        .execute(pool)
        .await
        .unwrap();
}

pub(in crate::tests) async fn generation_of(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT generation FROM admin.forms WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// The `admin.action` detail of the actor's one `action` row.
pub(in crate::tests) async fn action_detail(pool: &PgPool, actor: &str, action: &str) -> String {
    sqlx::query_scalar(
        "SELECT payload->>'detail' FROM asyncevents.events
         WHERE topic = 'admin.action' AND payload->>'actor' = $1 AND payload->>'action' = $2",
    )
    .bind(actor)
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Makes every claim of form row `id` find no row while the row stays free: the trigger
/// `name` skips the claim's UPDATE and counts it in the `generation` of the row `counter`.
/// The stall lasts until the returned guard drops, a panic's unwind included.
pub(in crate::tests) async fn stall_claims(pool: &PgPool, name: &str, id: &str, counter: &str) -> Stall {
    assert!(
        !id.contains('\'') && !counter.contains('\''),
        "the ids are quoted into the trigger"
    );
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN UPDATE admin.forms SET generation = generation + 1 WHERE id = TG_ARGV[0]; RETURN NULL; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE UPDATE ON admin.forms FOR EACH ROW \
         WHEN (OLD.id = '{id}' AND NEW.claimed_at IS DISTINCT FROM OLD.claimed_at) \
         EXECUTE FUNCTION admin.\"{name}\"('{counter}')"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let stall = Stall {
        pool: pool.clone(),
        name: name.to_string(),
        table: "admin.forms",
    };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    stall
}

/// A trigger on `table` and its function `admin."<name>"`, installed by [`stall_claims`] or
/// [`refuse_audit`], dropped with the guard. The drop blocks in place, so it needs the
/// multi-thread runtime every claim test runs on.
pub(in crate::tests) struct Stall {
    pool: PgPool,
    name: String,
    table: &'static str,
}

impl Drop for Stall {
    fn drop(&mut self) {
        let (name, table) = (&self.name, self.table);
        let trigger = format!("DROP TRIGGER IF EXISTS \"{name}\" ON {table}");
        let function = format!("DROP FUNCTION IF EXISTS admin.\"{name}\"()");
        let pool = self.pool.clone();
        let dropped = tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async move {
                for sql in [trigger, function] {
                    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
                }
                Ok::<(), sqlx::Error>(())
            })
        });
        if let Err(err) = dropped {
            if !std::thread::panicking() {
                panic!("unstall {name}: {err}");
            }
        }
    }
}

/// Whether form row `id` is claimed and whether it is consumed.
pub(in crate::tests) async fn claim_state(pool: &PgPool, id: &str) -> (bool, bool) {
    sqlx::query_as("SELECT claimed_at IS NOT NULL, consumed_at IS NOT NULL FROM admin.forms WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Makes every `admin.action` append naming `actor` fail until the returned guard drops: the
/// trigger `name` on `asyncevents.events` raises for a payload naming `actor` and only then.
pub(in crate::tests) async fn refuse_audit(pool: &PgPool, name: &str, actor: &str) -> Stall {
    assert!(
        !actor.contains('\'') && !actor.contains('%'),
        "the actor is quoted into the trigger"
    );
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN RAISE EXCEPTION 'audit refused'; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE INSERT ON asyncevents.events FOR EACH ROW \
         WHEN (NEW.payload::text LIKE '%{actor}%') EXECUTE FUNCTION admin.\"{name}\"()"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let refusal = Stall {
        pool: pool.clone(),
        name: name.to_string(),
        table: "asyncevents.events",
    };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    refusal
}

/// The `admin.forms` rows minted for `login`.
pub(in crate::tests) async fn forms_of(pool: &PgPool, login: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.forms WHERE login = $1")
        .bind(login)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Makes every `admin.forms` insert for `login` fail until the returned guard drops.
pub(in crate::tests) async fn refuse_mint(pool: &PgPool, name: &str, login: &str) -> Stall {
    assert!(!login.contains('\''), "the login is quoted into the trigger");
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN RAISE EXCEPTION 'mint refused'; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE INSERT ON admin.forms FOR EACH ROW \
         WHEN (NEW.login = '{login}') EXECUTE FUNCTION admin.\"{name}\"()"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let refusal = Stall {
        pool: pool.clone(),
        name: name.to_string(),
        table: "admin.forms",
    };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    refusal
}
