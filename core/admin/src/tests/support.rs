//! Shared fixtures, builders and asserting helpers for the admin tests.

use super::super::*;

pub(super) use std::net::SocketAddr;
pub(super) use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
pub(super) use std::sync::{Arc, Mutex};
pub(super) use std::time::Duration;

pub(super) use axum::body::Body;
pub(super) use axum::extract::ConnectInfo;
pub(super) use axum::http::Request;
pub(super) use lifecycle::Context;
pub(super) use tower::ServiceExt as _; // for `oneshot`

pub(super) use testdb::test_pool;

pub(super) use std::collections::BTreeMap;

pub(super) use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, ContributionDecl, DataTable, Emphasis, EntityKindDecl, EntityRef,
    InvokeCall, InvokeOutcome, KpiTile, Manifest, PageInfo, Palette, PanelBody, PanelQuery, Point, Primitive,
    Link, PropertyList, Role, Row, SearchDecl, SearchHit, SearchQuery, Source, Then,
};

pub(super) use crate::engine::columns::{self, ColumnOutcome};
pub(super) use crate::engine::labels;
pub(super) use crate::engine::manifests::{refresh_once, Snapshot};
pub(super) use crate::engine::panels::{self, PanelState};
pub(super) use crate::engine::roles::Operator;
pub(super) use crate::engine::Engine;
pub(super) use crate::golden_tests::table_grid;

pub(super) const DEFAULT_DSN: &str =
    "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

pub(super) fn login_reaper_is_owned(admin: &Admin) -> bool {
    admin
        .login_reaper
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .is_some()
}

/// Serializes the env-mutating tests below — the knobs are process-global.
pub(super) static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Runs `f` with the given env var set (or cleared), restoring the prior value.
pub(super) fn with_env(key: &str, val: Option<&str>, f: impl FnOnce()) {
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
pub(super) async fn ensure_schema(pool: &PgPool) {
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
pub(super) async fn wired(pool: &PgPool, open: bool, cookie_secure: bool) -> (Context, Arc<AdminState>) {
    wired_with_verifier(pool, open, cookie_secure, Arc::new(ArgonVerifier)).await
}

pub(super) async fn wired_with_verifier(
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

#[derive(Default)]
pub(super) struct RecordingVerifier {
    pub(super) calls: Mutex<Vec<(String, String)>>,
}

impl PasswordVerifier for RecordingVerifier {
    fn verify(&self, encoded: &str, password: &str) -> bool {
        self.calls.lock().unwrap().push((encoded.to_string(), password.to_string()));
        false
    }
}

/// Per-test unique suffix (parallel-safe, plus wall-clock so reruns never collide).
pub(super) static UNIQ: AtomicU32 = AtomicU32::new(0);

pub(super) fn uniq(prefix: &str) -> String {
    let n = UNIQ.fetch_add(1, Ordering::Relaxed);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    format!("{prefix}-{t}-{n}")
}

pub(super) async fn create_user(pool: &PgPool, username: &str, pass: &str) {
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
pub(super) async fn cleanup_user(pool: &PgPool, username: &str) {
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

pub(super) async fn cleanup_ip(pool: &PgPool, ip: &str) {
    let _ = sqlx::query("DELETE FROM admin.login_attempts WHERE subject = $1")
        .bind(format!("ip:{ip}"))
        .execute(pool)
        .await;
}

/// Counts `admin.action` rows by one payload key + the action value. Direct plane
/// SQL is sanctioned in test files (archcheck rule 14b exempts tests).
pub(super) async fn action_rows(pool: &PgPool, key: &str, value: &str, action: &str) -> i64 {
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

/// Builds a form request with the ConnectInfo extension `app::run` injects in
/// production (`into_make_service_with_connect_info`).
pub(super) fn form_req(method: &str, uri: &str, peer: &str, cookie: Option<&str>, body: Option<String>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    let mut req = match body {
        Some(body) => b
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(body))
            .unwrap(),
        None => b.body(Body::empty()).unwrap(),
    };
    let addr: SocketAddr = peer.parse().unwrap();
    req.extensions_mut().insert(ConnectInfo(addr));
    req
}

pub(super) async fn send(st: &Arc<AdminState>, req: Request<Body>) -> Response {
    router(st.clone()).oneshot(req).await.unwrap()
}

pub(super) async fn body_string(resp: Response) -> String {
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX).await.unwrap();
    String::from_utf8_lossy(&bytes).to_string()
}

pub(super) fn set_cookie(resp: &Response) -> String {
    resp.headers()
        .get(header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

/// Extracts the session token from a minting Set-Cookie value.
pub(super) fn token_of(set_cookie: &str) -> String {
    set_cookie
        .strip_prefix("admin_session=")
        .and_then(|rest| rest.split(';').next())
        .unwrap_or_default()
        .to_string()
}

pub(super) fn location_of(resp: &Response) -> String {
    resp.headers()
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string()
}

pub(super) async fn post_login(st: &Arc<AdminState>, peer: &str, user: &str, pass: &str) -> Response {
    send(
        st,
        form_req(
            "POST",
            "/admin/login",
            peer,
            None,
            Some(format!("username={user}&password={pass}")),
        ),
    )
    .await
}

pub(super) async fn csrf_of(pool: &PgPool, token: &str) -> String {
    let (csrf,): (String,) =
        sqlx::query_as("SELECT csrf_token FROM admin.sessions WHERE token = $1")
            .bind(token)
            .fetch_one(pool)
            .await
            .unwrap();
    csrf
}

pub(super) async fn attempts_row(pool: &PgPool, subject: &str) -> Option<(i32, bool)> {
    sqlx::query_as(
        "SELECT fails, locked_until IS NOT NULL FROM admin.login_attempts WHERE subject = $1",
    )
    .bind(subject)
    .fetch_optional(pool)
    .await
    .unwrap()
}

pub(super) struct SlowVerifier;

impl PasswordVerifier for SlowVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        std::thread::sleep(Duration::from_millis(150));
        false
    }
}

/// A verifier that reports when `verify` has started and then blocks until the test
/// releases it — lets the test freeze a login mid-Argon2 deterministically.
pub(super) struct GatedVerifier {
    pub(super) started: std::sync::mpsc::Sender<()>,
    pub(super) release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl PasswordVerifier for GatedVerifier {
    fn verify(&self, _encoded: &str, _password: &str) -> bool {
        self.started.send(()).expect("test alive");
        let _ = self.release.lock().unwrap().recv();
        false
    }
}

#[derive(Clone)]
pub(super) enum Answer {
    Body(Box<Primitive>),
    Fail(opsapi::Error),
}

pub(super) fn answer(primitive: Primitive) -> Answer {
    Answer::Body(Box::new(primitive))
}

/// A provider that records every `PanelQuery` it is asked and answers by contribution id; it
/// answers every search with its set hits, counts and records invokes and refuses each.
pub(super) struct Recording {
    manifest: Manifest,
    answers: Mutex<BTreeMap<String, Answer>>,
    calls: Mutex<Vec<PanelQuery>>,
    hits: Mutex<Vec<SearchHit>>,
    pub(super) invokes: AtomicU32,
    pub(super) invoked: Mutex<Vec<InvokeCall>>,
}

impl Recording {
    pub(super) fn new(manifest: Manifest, answers: &[(&str, Answer)]) -> Arc<Recording> {
        let answers = answers.iter().map(|(id, a)| (id.to_string(), a.clone())).collect();
        let (answers, calls, invokes) = (Mutex::new(answers), Mutex::new(Vec::new()), AtomicU32::new(0));
        let (hits, invoked) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
        Arc::new(Recording { manifest, answers, calls, hits, invokes, invoked })
    }

    pub(super) fn hits(&self, hits: Vec<SearchHit>) {
        *self.hits.lock().unwrap() = hits;
    }

    pub(super) fn answer(&self, contribution: &str, answer: Answer) {
        self.answers.lock().unwrap().insert(contribution.to_string(), answer);
    }

    pub(super) fn calls(&self) -> Vec<PanelQuery> {
        self.calls.lock().unwrap().clone()
    }

    /// The action of every invoke, in order.
    pub(super) fn invoked_actions(&self) -> Vec<String> {
        self.invoked.lock().unwrap().iter().map(|call| call.action.clone()).collect()
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Recording {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.calls.lock().unwrap().push(req.clone());
        match self.answers.lock().unwrap().get(&req.contribution).cloned() {
            Some(Answer::Body(primitive)) => Ok(PanelBody::new(*primitive)),
            Some(Answer::Fail(error)) => Err(error),
            None => Err(opsapi::Error::internal(format!("no answer for {}", req.contribution))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(self.hits.lock().unwrap().clone())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.invokes.fetch_add(1, Ordering::SeqCst);
        self.invoked.lock().unwrap().push(req);
        Err(opsapi::Error::forbidden("a recording provider writes nothing"))
    }
}

pub(super) fn contribution(id: &str, point: Point, min_role: Role) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
        order: 0,
        title: id.to_string(),
        icon: String::new(),
        min_role,
        cache_ttl_s: None,
        deadline_ms: 0,
        readonly: None,
    }
}

pub(super) fn list_column(id: &str, kind: &str, label: &str, min_role: Role, order: i32) -> ContributionDecl {
    let point = Point::EntityListColumn { kind: kind.to_string(), label: label.to_string(), align: Align::Left };
    ContributionDecl { order, ..contribution(id, point, min_role) }
}

pub(super) fn module(name: &str, contributions: Vec<ContributionDecl>, actions: Vec<ActionDecl>, writes: bool) -> Manifest {
    Manifest { module: name.to_string(), contributions, actions, writes, ..Manifest::default() }
}

pub(super) fn action_decl(id: &str, point: ActionPoint, implemented: bool) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point,
        label: id.to_string(),
        icon: String::new(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Viewer,
        then: Then::Invoke,
        implemented,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    }
}

pub(super) fn text(value: &str) -> Cell {
    Cell { kind: CellKind::Text, value: value.to_string(), tone: None, link: None, bar: None, more: Vec::new(), row: false, label: None }
}

pub(super) fn table_row(entity: Option<(&str, &str)>, name: &str) -> Row {
    Row {
        entity: entity.map(|(kind, id)| EntityRef { kind: kind.to_string(), id: id.to_string() }),
        cells: vec![text(name), text("active")],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

/// A two-column table whose `player` list columns go after its first column.
pub(super) fn players_table(rows: Vec<Row>) -> Primitive {
    let column = |key: &str, label: &str| controlplane::Column {
        key: key.to_string(),
        label: label.to_string(),
        kind: CellKind::Text,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: false,
    };
    Primitive::DataTable(DataTable {
        columns: vec![column("name", "Name"), column("status", "Status")],
        rows,
        page: PageInfo { next_cursor: None, size: 25, total: None },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: Some("player".to_string()),
        list_columns_at: 1,
        item_noun: None,
    })
}

/// Two players, a guild and a row with no entity, in that order around the guild.
pub(super) fn mixed_rows() -> Vec<Row> {
    vec![
        table_row(Some(("player", "p-1")), "Anna"),
        table_row(Some(("guild", "g-7")), "Night Owls"),
        table_row(None, "system"),
        table_row(Some(("player", "p-2")), "Bjorn"),
    ]
}

/// Each module behind its own source: `players` serves the table page, `levels` (Level),
/// `guilds` (Guild) and `secrets` (Secret, admin only) are `player` list columns, and
/// `members` (Members) is a `guild` list column. Level answers `p-1`, and `g-7` too, which
/// no `player` row may draw.
pub(super) struct Fleet {
    engine: Arc<Engine>,
    pub(super) players: Arc<Recording>,
    pub(super) levels: Arc<Recording>,
    pub(super) guilds: Arc<Recording>,
    secrets: Arc<Recording>,
    pub(super) members: Arc<Recording>,
}

impl Fleet {
    pub(super) async fn new(table: Primitive, guild: Answer, players_write: bool, players_actions: Vec<ActionDecl>) -> Fleet {
        let page = contribution("list", Point::Page("players".to_string()), Role::Viewer);
        Fleet::serving(page, table, guild, players_write, players_actions).await
    }

    /// The fleet with `page` as the players page's declaration.
    pub(super) async fn serving(
        page: ContributionDecl,
        table: Primitive,
        guild: Answer,
        players_write: bool,
        players_actions: Vec<ActionDecl>,
    ) -> Fleet {
        let players = Recording::new(
            module("players", vec![page], players_actions, players_write),
            &[("list", answer(table))],
        );
        let levels_cells = BTreeMap::from([("p-1".to_string(), text("12")), ("g-7".to_string(), text("99"))]);
        let levels = Recording::new(
            module("levels", vec![list_column("level", "player", "Level", Role::Viewer, 0)], Vec::new(), false),
            &[("level", answer(Primitive::ColumnCells(levels_cells)))],
        );
        let guilds = Recording::new(
            module("guilds", vec![list_column("guild", "player", "Guild", Role::Viewer, 1)], Vec::new(), false),
            &[("guild", guild)],
        );
        let secrets = Recording::new(
            module("secrets", vec![list_column("secret", "player", "Secret", Role::Admin, 2)], Vec::new(), false),
            &[("secret", answer(Primitive::ColumnCells(BTreeMap::new())))],
        );
        let members = Recording::new(
            module("members", vec![list_column("members", "guild", "Members", Role::Viewer, 3)], Vec::new(), false),
            &[("members", answer(Primitive::ColumnCells(BTreeMap::new())))],
        );
        let providers: Vec<Arc<dyn controlplane::Provider>> =
            vec![players.clone(), levels.clone(), guilds.clone(), secrets.clone(), members.clone()];
        let engine = Arc::new(sourced(providers).await);
        assert_eq!(engine.snapshot().modules.len(), 5, "every source's manifest is routed");
        Fleet { engine, players, levels, guilds, secrets, members }
    }

    pub(super) async fn get(&self, st: &Arc<AdminState>, cookie: &str, uri: &str) -> (StatusCode, String) {
        portal_get(&self.engine, st, cookie, uri).await
    }
}

/// An engine routing each provider through a source of its own, as split peers are.
pub(super) async fn sourced(providers: Vec<Arc<dyn controlplane::Provider>>) -> Engine {
    let sources = providers
        .into_iter()
        .map(|provider| Source {
            peer: format!("{}-svc", provider.manifest().module),
            face: Arc::new(controlplane::LocalFace::new(vec![provider])),
        })
        .collect();
    let engine = Engine::new();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    engine
}

pub(super) async fn portal_get(engine: &Arc<Engine>, st: &Arc<AdminState>, cookie: &str, uri: &str) -> (StatusCode, String) {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let req = Request::builder().uri(uri).header("cookie", cookie).body(Body::empty()).unwrap();
    let resp = crate::routes::router(portal).oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

/// An `operator` session cookie for a fresh user, who is below `secrets`' admin column.
pub(super) async fn operator_cookie(pool: &PgPool, user: &str) -> String {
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
    .bind(&token)
    .bind(user)
    .execute(pool)
    .await
    .unwrap();
    format!("{SESSION_COOKIE}={token}")
}

pub(super) const PLAYERS_PANEL: &str = "/admin/_panel/players/list";

pub(super) const GUILD_MARKER: &str = r#"<span class="muted" title="guilds module unavailable">"#;

/// The page as an operator sees it with Guild failing as `guild`: one call per allowed
/// `player` column with the page's player ids in row order, none for the admin-only or the
/// `guild` column, Level's cell at `list_columns_at` for the row it answered and empty
/// elsewhere, and Guild's marker in every row with exactly one warn banner.
pub(super) async fn assert_one_fan_out_with_guild_failing(guild: Answer, why: &str) {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols");
    let cookie = operator_cookie(&pool, &user).await;
    let fleet = Fleet::new(players_table(mixed_rows()), guild, true, Vec::new()).await;

    let (status, raw) = fleet.get(&st, &cookie, PLAYERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{why}: {raw}");
    assert!(raw.contains(r#"data-state="ok""#), "{why}: {raw}");
    let refs = vec!["p-1".to_string(), "p-2".to_string()];
    for (name, column) in [("levels", &fleet.levels), ("guilds", &fleet.guilds)] {
        let calls = column.calls();
        assert_eq!(calls.len(), 1, "{why}: {name} is called once per page: {calls:?}");
        assert_eq!(calls[0].refs, refs, "{why}: {name} gets the player ids in row order");
        assert_eq!(calls[0].entity, None, "{why}: {name}");
    }
    assert!(fleet.secrets.calls().is_empty(), "{why}: a column above the operator's role is never called");
    assert!(fleet.members.calls().is_empty(), "{why}: a column of another kind is never called");
    assert_eq!(fleet.players.calls().len(), 1, "{why}");
    assert!(fleet.players.calls()[0].refs.is_empty(), "{why}: a page panel's own query carries no refs");

    let (heads, rows) = table_grid(&raw);
    assert_eq!(heads, ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"], "{why}");
    assert_eq!(rows.len(), 4, "{why}");
    assert_eq!(rows[0][1], "12", "{why}: the answered row's cell");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            assert_eq!(row[1], "", "{why}: row {i} has no Level cell: {row:?}");
        }
        assert!(row[2].starts_with(GUILD_MARKER), "{why}: row {i} draws Guild's marker: {row:?}");
    }
    assert_eq!(raw.matches(r#"<div class="banner warn">"#).count(), 1, "{why}: {raw}");
    assert!(raw.contains("Guild column unavailable — guilds module did not answer."), "{why}: {raw}");
    assert!(!raw.contains("Secret") && !raw.contains("Members"), "{why}: {raw}");

    cleanup_user(&pool, &user).await;
}

/// A provider whose every panel call never answers.
pub(super) struct Hung {
    manifest: Manifest,
}

#[async_trait::async_trait]
impl controlplane::Provider for Hung {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, _req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        std::future::pending().await
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, _req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::forbidden("a hung provider writes nothing"))
    }
}

/// A `player` list column, the only contribution of module `name`, that never answers
/// within its 50 ms deadline.
pub(super) fn hung_column(name: &str, order: i32) -> Arc<dyn controlplane::Provider> {
    let decl = ContributionDecl { deadline_ms: 50, ..list_column(name, "player", name, Role::Viewer, order) };
    Arc::new(Hung { manifest: module(name, vec![decl], Vec::new(), false) })
}

/// Far past every deadline below, so a fan-out that never returns fails instead of hanging.
pub(super) const HANG_GUARD: Duration = Duration::from_secs(3600);

/// The `player` fan-out of `p-1` and `p-2` for an admin, and the virtual time it took.
pub(super) async fn fan_out_guarded(engine: &Engine) -> (Vec<columns::ListColumn>, Duration) {
    fan_out_refs(engine, vec!["p-1".to_string(), "p-2".to_string()]).await
}

/// The `player` fan-out of `refs` for an admin, and the virtual time it took.
pub(super) async fn fan_out_refs(engine: &Engine, refs: Vec<String>) -> (Vec<columns::ListColumn>, Duration) {
    let operator = Operator { login: "ops".to_string(), role: Role::Admin };
    let snapshot = engine.snapshot();
    let start = tokio::time::Instant::now();
    let fanned = tokio::time::timeout(HANG_GUARD, columns::fan_out(&snapshot, &operator, "player", refs))
        .await
        .expect("the fan-out returns once its deadlines elapse");
    (fanned, start.elapsed())
}

#[derive(Clone, Copy)]
pub(super) enum ChunkAnswer {
    Cells,
    Fail,
    Wrong,
}

/// A provider whose one `player` list column, under a 100 ms deadline, answers each call
/// after the delay and with the answer planned for the call's first ref (none and a cell per
/// ref by default); it records each call's refs and the instant it started.
pub(super) struct Chunked {
    manifest: Manifest,
    plan: BTreeMap<String, (Duration, ChunkAnswer)>,
    calls: Mutex<Vec<Vec<String>>>,
    starts: Mutex<Vec<tokio::time::Instant>>,
}

pub(super) const CHUNKED_DEADLINE: Duration = Duration::from_millis(100);

impl Chunked {
    pub(super) fn new(plan: &[(&str, Duration, ChunkAnswer)]) -> Arc<Chunked> {
        let decl = ContributionDecl { deadline_ms: 100, ..list_column("level", "player", "Level", Role::Viewer, 0) };
        Chunked::serving(module("levels", vec![decl], Vec::new(), false), plan)
    }

    /// The provider of `manifest`, answering each of its contributions as `new`'s column.
    pub(super) fn serving(manifest: Manifest, plan: &[(&str, Duration, ChunkAnswer)]) -> Arc<Chunked> {
        let plan = plan.iter().map(|(id, delay, answer)| (id.to_string(), (*delay, *answer))).collect();
        Arc::new(Chunked { manifest, plan, calls: Mutex::new(Vec::new()), starts: Mutex::new(Vec::new()) })
    }

    pub(super) fn starts(&self) -> Vec<tokio::time::Instant> {
        self.starts.lock().unwrap().clone()
    }

    pub(super) fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl controlplane::Provider for Chunked {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.calls.lock().unwrap().push(req.refs.clone());
        self.starts.lock().unwrap().push(tokio::time::Instant::now());
        let first = req.refs.first().cloned().unwrap_or_default();
        let (delay, answer) = self.plan.get(&first).copied().unwrap_or((Duration::ZERO, ChunkAnswer::Cells));
        tokio::time::sleep(delay).await;
        match answer {
            ChunkAnswer::Cells => {
                let cells = req.refs.iter().map(|id| (id.clone(), text(id))).collect();
                Ok(PanelBody::new(Primitive::ColumnCells(cells)))
            }
            ChunkAnswer::Fail => Err(opsapi::Error::unavailable(format!("chunk at {first} failed"))),
            ChunkAnswer::Wrong => Ok(PanelBody::new(Primitive::KpiTiles(Vec::new()))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, _req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        Err(opsapi::Error::forbidden("a chunked provider writes nothing"))
    }
}

/// `count` distinct player ids, `p-0000` upwards.
pub(super) fn player_ids(count: usize) -> Vec<String> {
    (0..count).map(|i| format!("p-{i:04}")).collect()
}

/// A `player` label, `handle`, under a 100 ms deadline.
pub(super) fn player_label(min_role: Role) -> ContributionDecl {
    let point = Point::EntityLabel { kind: "player".to_string() };
    ContributionDecl { deadline_ms: 100, ..contribution("handle", point, min_role) }
}

/// Module `accounts` declaring the `player` kind, with `label` as its one contribution.
pub(super) fn label_owner(label: ContributionDecl) -> Manifest {
    player_owner(module("accounts", vec![label], Vec::new(), false))
}

pub(super) fn player_ref(id: &str) -> EntityRef {
    EntityRef { kind: "player".to_string(), id: id.to_string() }
}

/// The label pass over `body` for `role`, guarded against a hang.
pub(super) async fn label_pass(engine: &Engine, role: Role, body: &Primitive) -> labels::Labels {
    let operator = Operator { login: "ops".to_string(), role };
    let snapshot = engine.snapshot();
    tokio::time::timeout(HANG_GUARD, labels::pass(&snapshot, &operator, body))
        .await
        .expect("the label pass returns once its deadlines elapse")
}

/// A cell linking player `id` that draws `value`.
pub(super) fn player_link(id: &str, value: &str) -> Cell {
    Cell { link: Some(controlplane::Link::Entity(player_ref(id))), ..text(value) }
}

/// `mixed_rows` with each entity row's name cell drawing its entity as its raw id.
pub(super) fn drawn_rows() -> Vec<Row> {
    mixed_rows()
        .into_iter()
        .map(|mut r| {
            if let Some(e) = &r.entity {
                r.cells[0] = Cell { link: Some(controlplane::Link::Entity(e.clone())), ..text(&e.id) };
            }
            r
        })
        .collect()
}

pub(super) fn labelled(pairs: &[(&str, &str)]) -> labels::Labels {
    pairs.iter().map(|(id, text)| (("player".to_string(), id.to_string()), text.to_string())).collect()
}

/// One module `m` behind one source serving `decl` with `actions`, answering `answer`.
pub(super) async fn single(
    decl: ContributionDecl,
    actions: Vec<ActionDecl>,
    writes: bool,
    answer: Answer,
) -> (Engine, Arc<Recording>) {
    let id = decl.id.clone();
    let rec = Recording::new(module("m", vec![decl], actions, writes), &[(id.as_str(), answer)]);
    let provider: Arc<dyn controlplane::Provider> = rec.clone();
    let source = Source { peer: "m-svc".to_string(), face: Arc::new(controlplane::LocalFace::new(vec![provider])) };
    let engine = Engine::new();
    engine.install(Snapshot::seeded(vec![source], None));
    refresh_once(&engine).await;
    (engine, rec)
}

pub(super) async fn resolve(engine: &Engine, decl: &ContributionDecl) -> panels::PanelView {
    resolve_refs(engine, decl, &[]).await
}

pub(super) async fn resolve_refs(engine: &Engine, decl: &ContributionDecl, refs: &[&str]) -> panels::PanelView {
    let query = PanelQuery {
        module: "m".to_string(),
        contribution: decl.id.clone(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: refs.iter().map(|r| r.to_string()).collect(),
    };
    let operator = Operator { login: "ops".to_string(), role: Role::Admin };
    panels::resolve(engine, &engine.snapshot(), &operator, "m", decl, query).await
}

/// An entity tab declared with `columns: 2` lays its panels out in a two-column grid; a
/// one-column tab does not.
pub(super) fn kpi_tile(series: Vec<f64>, capacity: Option<(f64, f64)>) -> KpiTile {
    KpiTile {
        label: "Online".to_string(),
        value: "12".to_string(),
        unit: None,
        delta: None,
        series,
        spark: Palette::Chart1,
        capacity,
        link: None,
    }
}

/// A face whose `cp.manifests` fails once `down` is set, as a peer that stopped answering.
pub(super) struct Flaky {
    pub(super) inner: controlplane::LocalFace,
    pub(super) down: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl controlplane::ControlPlane for Flaky {
    async fn manifests(&self) -> Result<Vec<Manifest>, opsapi::Error> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(opsapi::Error::unavailable("peer down"));
        }
        self.inner.manifests().await
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        self.inner.panel(req).await
    }

    async fn search(&self, req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        self.inner.search(req).await
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.inner.invoke(req).await
    }

    async fn prepare(&self, req: controlplane::PrepareCall) -> Result<Then, opsapi::Error> {
        self.inner.prepare(req).await
    }
}

/// A face over `modules`, one provider each, that the test can take down.
pub(super) fn flaky(modules: Vec<Arc<Recording>>) -> Arc<Flaky> {
    let providers = modules.into_iter().map(|m| m as Arc<dyn controlplane::Provider>).collect();
    Arc::new(Flaky { inner: controlplane::LocalFace::new(providers), down: std::sync::atomic::AtomicBool::new(false) })
}

pub(super) fn player_tab(id: &str, tab: &str) -> ContributionDecl {
    let (kind, tab, tab_label) = ("player".to_string(), tab.to_string(), tab.to_string());
    contribution(id, Point::EntityTab { kind, tab, tab_label, columns: 1, params: Vec::new() }, Role::Viewer)
}

/// `module` declaring the `player` entity kind.
pub(super) fn player_owner(module: Manifest) -> Manifest {
    let player =
        controlplane::EntityKindDecl { kind: "player".to_string(), label: "Player".to_string(), icon: String::new() };
    Manifest { entity_kinds: vec![player], ..module }
}

/// The `<button class="tab ..">` of tab `id` in an entity page.
pub(super) fn tab_button<'a>(raw: &'a str, id: &str) -> &'a str {
    let href = format!(r#"data-href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-1?tab={id}""#);
    let at = raw.find(&href).unwrap_or_else(|| panic!("tab {id} in {raw}"));
    &raw[at..at + raw[at..].find("</button>").expect("the tab closes")]
}

pub(super) async fn portal_post(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
) -> (StatusCode, String) {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = crate::routes::router(portal).oneshot(req).await.unwrap();
    let status = resp.status();
    (status, body_string(resp).await)
}

/// A form of no fields switching between `modes`.
pub(super) fn moded_spec(modes: Vec<controlplane::FormMode>) -> controlplane::FormSpec {
    controlplane::FormSpec {
        fields: Vec::new(),
        hidden: BTreeMap::new(),
        submit_label: "Apply".to_string(),
        note: None,
        revision: None,
        title: None,
        modes,
        reason: controlplane::ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// A mode running the action of its own id.
pub(super) fn form_mode(id: &str, label: &str) -> controlplane::FormMode {
    let (id, label) = (id.to_string(), label.to_string());
    controlplane::FormMode { action: id.clone(), submit_label: label.clone(), id, label }
}

/// The `_form` instance id a drawn form posts.
pub(super) fn form_id_of(raw: &str) -> String {
    let marker = r#"name="_form" value=""#;
    let at = raw.find(marker).unwrap_or_else(|| panic!("no form instance: {raw}")) + marker.len();
    raw[at..].split('"').next().unwrap().to_string()
}

/// A form of one optional `note` field and a request id switching between `modes`.
pub(super) fn request_id_spec(modes: Vec<controlplane::FormMode>) -> controlplane::FormSpec {
    let field = |key: &str, kind: controlplane::FieldKind| controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    };
    let fields = vec![field("note", controlplane::FieldKind::String), field("rid", controlplane::FieldKind::RequestId)];
    controlplane::FormSpec { fields, ..moded_spec(modes) }
}

/// The drawn request id field of a form posting as `form_id`: its value is that id, read-only
/// and with no `name`.
pub(super) fn assert_request_id_drawn(raw: &str, form_id: &str) {
    let drawn = format!(r#"<input class="input mono" style="width:100%;max-width:520px" value="{form_id}" readonly>"#);
    assert!(raw.contains(&drawn), "the request id field shows the instance id: {raw}");
    assert!(!raw.contains(r#"name="rid""#), "the request id field posts nothing: {raw}");
}

/// The note-and-request-id form asking for a change note of `reason`.
pub(super) fn reason_spec(reason: controlplane::ReasonReq) -> controlplane::FormSpec {
    controlplane::FormSpec {
        reason,
        reason_label: Some("Change note".to_string()),
        reason_hint: Some("Why? (recorded in the audit log)".to_string()),
        ..request_id_spec(Vec::new())
    }
}

/// A provider whose `support/list` panel is a table with a Region Select over eu and us.
pub(super) async fn region_select_engine() -> Arc<Engine> {
    let page = controlplane::PageDecl {
        id: "queue".to_string(),
        title: "Queue".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: controlplane::Layout::Stack(vec!["list".to_string()]),
        params: vec!["region".to_string()],
    };
    let list = contribution("list", Point::Page("queue".to_string()), Role::Viewer);
    let manifest = Manifest { pages: vec![page], ..module("support", vec![list], Vec::new(), false) };
    let mut table = players_table(vec![table_row(None, "Anna")]);
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Select(vec!["eu".to_string(), "us".to_string()]);
        t.filters = vec![controlplane::FilterDef { key: "region".to_string(), label: "Region".to_string(), kind }];
    }
    let recording = Recording::new(manifest, &[("list", answer(table))]);
    Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await)
}

/// The `list` panel of page `queue`, declaring `owner` and `region`, answering `table` with
/// an `owner` Text filter.
pub(super) async fn owner_text_engine(mut table: Primitive) -> Arc<Engine> {
    let page = controlplane::PageDecl {
        id: "queue".to_string(),
        title: "Queue".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: controlplane::Layout::Stack(vec!["list".to_string()]),
        params: vec!["owner".to_string(), "region".to_string()],
    };
    let list = contribution("list", Point::Page("queue".to_string()), Role::Viewer);
    let manifest = Manifest { pages: vec![page], ..module("support", vec![list], Vec::new(), false) };
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Text;
        t.filters = vec![controlplane::FilterDef { key: "owner".to_string(), label: "Owner".to_string(), kind }];
    }
    let recording = Recording::new(manifest, &[("list", answer(table))]);
    Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await)
}

/// A provider whose invokes all answer `outcome`, recorded in order; a set `failure` is the
/// answer of the next invoke only, and a set `form` answers every panel. Setting `hold` holds
/// the next invoke only: it signals `entered` and waits on `release`, so competing requests
/// overlap structurally, while any later invoke answers at once and fails its assertion
/// instead of hanging.
pub(super) struct Held {
    manifest: Manifest,
    pub(super) outcome: Mutex<InvokeOutcome>,
    pub(super) failure: Mutex<Option<opsapi::Error>>,
    pub(super) form: Mutex<Option<Primitive>>,
    pub(super) hold: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
    invoked: Mutex<Vec<InvokeCall>>,
    pub(super) prepared: Mutex<Result<Then, opsapi::Error>>,
    pub(super) prepares: AtomicU32,
}

impl Held {
    /// `mark` is the message of every `Ok` outcome, which scopes the test's flash rows.
    pub(super) fn new(manifest: Manifest, mark: &str) -> Arc<Held> {
        Arc::new(Held {
            manifest,
            outcome: Mutex::new(done(mark)),
            failure: Mutex::new(None),
            form: Mutex::new(None),
            hold: std::sync::atomic::AtomicBool::new(false),
            entered: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
            invoked: Mutex::new(Vec::new()),
            prepared: Mutex::new(Err(opsapi::Error::not_found("nothing prepared"))),
            prepares: AtomicU32::new(0),
        })
    }

    pub(super) fn calls(&self) -> Vec<InvokeCall> {
        self.invoked.lock().unwrap().clone()
    }

    /// The `request_id` of the last invoke.
    pub(super) fn last_request_id(&self) -> String {
        let calls = self.calls();
        calls.last().and_then(|c| c.request_id.clone()).expect("an invoke with a request id")
    }

    /// Waits until a held invoke has started; a guard, not a clock: the wait ends on the signal.
    pub(super) async fn wait_entered(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.entered.notified())
            .await
            .expect("the first POST reaches the provider");
    }
}

pub(super) fn done(message: &str) -> InvokeOutcome {
    InvokeOutcome::Ok { message: message.to_string(), reveal: None, redirect: None }
}

#[async_trait::async_trait]
impl controlplane::Provider for Held {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, opsapi::Error> {
        match self.form.lock().unwrap().clone() {
            Some(form) => Ok(PanelBody::new(form)),
            None => Err(opsapi::Error::internal(format!("no panel {}", req.contribution))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, opsapi::Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, opsapi::Error> {
        self.invoked.lock().unwrap().push(req);
        if self.hold.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if let Some(error) = self.failure.lock().unwrap().take() {
            return Err(error);
        }
        Ok(self.outcome.lock().unwrap().clone())
    }

    async fn prepare(&self, _req: controlplane::PrepareCall) -> Result<Then, opsapi::Error> {
        self.prepares.fetch_add(1, Ordering::SeqCst);
        self.prepared.lock().unwrap().clone()
    }
}

/// A portal POST answered in full; `htmx` sends it as htmx does.
pub(super) async fn portal_send(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
    htmx: bool,
) -> Response {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let mut req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("cookie", cookie)
        .header("content-type", "application/x-www-form-urlencoded");
    if htmx {
        req = req.header("hx-request", "true");
    }
    let req = req.body(Body::from(body.to_string())).unwrap();
    crate::routes::router(portal).oneshot(req).await.unwrap()
}

/// [`portal_send`] without htmx on a task of its own, so it can be held while others run.
pub(super) fn spawn_post(
    engine: &Arc<Engine>,
    st: &Arc<AdminState>,
    cookie: &str,
    uri: &str,
    body: &str,
) -> tokio::task::JoinHandle<Response> {
    let (engine, st) = (engine.clone(), st.clone());
    let (cookie, uri, body) = (cookie.to_string(), uri.to_string(), body.to_string());
    tokio::spawn(async move { portal_send(&engine, &st, &cookie, &uri, &body, false).await })
}

/// The flash rows whose message is `mark`.
pub(super) async fn flashes(pool: &PgPool, mark: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.reveals WHERE reveal::jsonb ->> 'message' = $1")
        .bind(mark)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Sends `post` and asserts the repeated-click answer: the neutral toast to htmx, else a
/// bare 303 with no flash, and no flash row of `mark` (the provider's `Ok` message) written.
/// The answer must come within 10 s, so a POST that waits on a held invoke fails, not hangs.
pub(super) async fn assert_repeated(
    pool: &PgPool,
    mark: &str,
    post: impl std::future::Future<Output = Response>,
    htmx: bool,
    why: &str,
) {
    let before = flashes(pool, mark).await;
    let resp = tokio::time::timeout(Duration::from_secs(10), post)
        .await
        .unwrap_or_else(|_| panic!("{why}: answered without waiting on the held invoke"));
    if htmx {
        assert_eq!(resp.status(), StatusCode::OK, "{why}");
        assert!(resp.headers().get("hx-redirect").is_none(), "{why}: no redirect");
        let raw = body_string(resp).await;
        assert!(raw.contains("Already submitted"), "{why}: {raw}");
    } else {
        assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{why}");
        let at = location_of(&resp);
        assert!(!at.contains("reveal="), "{why}: no flash is stashed: {at}");
    }
    assert_eq!(flashes(pool, mark).await, before, "{why}: no flash row is written");
}

/// The 303 of a completed invoke, carrying its flash.
pub(super) fn assert_completed(resp: &Response, why: &str) {
    assert_eq!(resp.status(), StatusCode::SEE_OTHER, "{why}");
    assert!(location_of(resp).contains("reveal="), "{why}: the answer carries its flash");
}

/// Sets `column` of form row `id` to `secs` seconds before Postgres `now()`.
pub(super) async fn set_ago(pool: &PgPool, id: &str, column: &str, secs: i64) {
    let sql = format!("UPDATE admin.forms SET {column} = now() - make_interval(secs => $2) WHERE id = $1");
    sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(secs as f64).execute(pool).await.unwrap();
}

pub(super) async fn generation_of(pool: &PgPool, id: &str) -> i64 {
    sqlx::query_scalar("SELECT generation FROM admin.forms WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A modal `Then::Form` row action of no fields.
pub(super) fn modal_form(id: &str) -> ActionDecl {
    let point = ActionPoint::RowAction("player".to_string());
    ActionDecl { then: Then::Form(moded_spec(Vec::new())), ..action_decl(id, point, true) }
}

/// A `multi` prepared `Then::Confirm` table-row action of no reason.
pub(super) fn multi_confirm(id: &str) -> ActionDecl {
    let point = ActionPoint::TableRow("locks".to_string());
    ActionDecl { multi: true, prepare: true, then: Then::Confirm(confirm_spec(None)), ..action_decl(id, point, true) }
}

/// The modal URL of `ledger/<action>` opened on `items`.
pub(super) fn items_url(action: &str, items: &[&str]) -> String {
    let query: Vec<String> = items.iter().map(|i| format!("items={i}")).collect();
    format!("/admin/_action/ledger/{action}?{}", query.join("&"))
}

/// The `admin.action` detail of the actor's one `action` row.
pub(super) async fn action_detail(pool: &PgPool, actor: &str, action: &str) -> String {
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
pub(super) async fn stall_claims(pool: &PgPool, name: &str, id: &str, counter: &str) -> Stall {
    assert!(!id.contains('\'') && !counter.contains('\''), "the ids are quoted into the trigger");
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
    let stall = Stall { pool: pool.clone(), name: name.to_string(), table: "admin.forms" };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    stall
}

/// A trigger on `table` and its function `admin."<name>"`, installed by [`stall_claims`] or
/// [`refuse_audit`], dropped with the guard. The drop blocks in place, so it needs the
/// multi-thread runtime every claim test runs on.
pub(super) struct Stall {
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
pub(super) async fn claim_state(pool: &PgPool, id: &str) -> (bool, bool) {
    sqlx::query_as("SELECT claimed_at IS NOT NULL, consumed_at IS NOT NULL FROM admin.forms WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Makes every `admin.action` append naming `actor` fail until the returned guard drops: the
/// trigger `name` on `asyncevents.events` raises for a payload naming `actor` and only then.
pub(super) async fn refuse_audit(pool: &PgPool, name: &str, actor: &str) -> Stall {
    assert!(!actor.contains('\'') && !actor.contains('%'), "the actor is quoted into the trigger");
    let function = format!(
        "CREATE FUNCTION admin.\"{name}\"() RETURNS trigger LANGUAGE plpgsql AS $f$ \
         BEGIN RAISE EXCEPTION 'audit refused'; END $f$"
    );
    let trigger = format!(
        "CREATE TRIGGER \"{name}\" BEFORE INSERT ON asyncevents.events FOR EACH ROW \
         WHEN (NEW.payload::text LIKE '%{actor}%') EXECUTE FUNCTION admin.\"{name}\"()"
    );
    sqlx::query(sqlx::AssertSqlSafe(function)).execute(pool).await.unwrap();
    let refusal = Stall { pool: pool.clone(), name: name.to_string(), table: "asyncevents.events" };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    refusal
}

/// `raw` with the HTML escapes the portal's templates write undone.
pub(super) fn unescape(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
        .replace("&#x2f;", "/")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The value of attribute `name` in the attribute text `attrs` of one tag.
pub(super) fn attr(attrs: &str, name: &str) -> Option<String> {
    let marker = format!(" {name}=\"");
    let at = attrs.find(&marker)? + marker.len();
    Some(unescape(attrs[at..].split('"').next().unwrap_or_default()))
}

/// Whether the attribute text `attrs` of one tag carries the bare attribute `name`; quoted
/// values are not read, so a class word is never taken for one.
pub(super) fn flag(attrs: &str, name: &str) -> bool {
    let mut quoted = false;
    let bare: String = attrs
        .chars()
        .map(|c| {
            if c == '"' {
                quoted = !quoted;
            }
            if quoted || c == '"' { ' ' } else { c }
        })
        .collect();
    bare.split_whitespace().any(|w| w == name)
}

/// What a browser posts for the first form in `raw` drawing a `_form`: every named, enabled
/// `input` (a checkbox only when ticked), `textarea` and `select` (its selected option, else its
/// first), in document order.
pub(super) fn own_inputs(raw: &str) -> Vec<(String, String)> {
    let at = raw.find(r#"name="_form""#).unwrap_or_else(|| panic!("no form instance: {raw}"));
    let start = raw[..at].rfind("<form").expect("the form tag");
    let end = at + raw[at..].find("</form>").expect("the form's end");
    let mut pairs = Vec::new();
    let mut rest = &raw[start..end];
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        let close = rest.find('>').expect("a closed tag");
        let (kind, attrs) = rest[..close].split_once(' ').unwrap_or((&rest[..close], ""));
        let attrs = format!(" {attrs}");
        let Some(name) = attr(&attrs, "name") else { continue };
        if flag(&attrs, "disabled") {
            continue;
        }
        match kind {
            "input" if attr(&attrs, "type").as_deref() == Some("checkbox") && !flag(&attrs, "checked") => {}
            "input" => pairs.push((name, attr(&attrs, "value").unwrap_or_default())),
            "textarea" => {
                let text = &rest[close + 1..];
                pairs.push((name, unescape(&text[..text.find("</textarea>").expect("a closed textarea")])));
            }
            "select" => {
                let text = &rest[close + 1..];
                let options = &text[..text.find("</select>").expect("a closed select")];
                let mut drawn = options.split("<option").skip(1);
                let picked = drawn.clone().find(|o| o.starts_with(" selected")).or_else(|| drawn.next());
                let value = picked.and_then(|o| o.split_once('>')).map(|(_, t)| t.split('<').next());
                let value = value.flatten().unwrap_or_default();
                pairs.push((name, unescape(value)));
            }
            _ => {}
        }
    }
    pairs
}

/// The posted values of `key` among `pairs`.
pub(super) fn values_of(pairs: &[(String, String)], key: &str) -> Vec<String> {
    pairs.iter().filter(|(k, _)| k == key).map(|(_, v)| v.clone()).collect()
}

/// `pairs` as an `application/x-www-form-urlencoded` body.
pub(super) fn urlencode(pairs: &[(String, String)]) -> String {
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => (b as char).to_string(),
                b' ' => "+".to_string(),
                _ => format!("%{b:02X}"),
            })
            .collect()
    };
    pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect::<Vec<_>>().join("&")
}

/// An answer's status, its `HX-Retarget` and its body.
pub(super) async fn answered(resp: Response) -> (StatusCode, Option<String>, String) {
    let status = resp.status();
    let retarget = resp.headers().get("hx-retarget").map(|v| v.to_str().unwrap().to_string());
    (status, retarget, body_string(resp).await)
}

/// An optional field `key` of `kind` with `default`.
pub(super) fn plain_field(key: &str, kind: controlplane::FieldKind, default: Option<&str>) -> controlplane::Field {
    controlplane::Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        help: None,
        default: default.map(str::to_string),
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

/// A modal `Then::Form` row action of `fields`.
pub(super) fn modal_form_of(id: &str, fields: Vec<controlplane::Field>) -> ActionDecl {
    let spec = controlplane::FormSpec { fields, ..moded_spec(Vec::new()) };
    let point = ActionPoint::RowAction("player".to_string());
    ActionDecl { then: Then::Form(spec), ..action_decl(id, point, true) }
}

/// The `admin.forms` rows minted for `login`.
pub(super) async fn forms_of(pool: &PgPool, login: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM admin.forms WHERE login = $1")
        .bind(login)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Makes every `admin.forms` insert for `login` fail until the returned guard drops.
pub(super) async fn refuse_mint(pool: &PgPool, name: &str, login: &str) -> Stall {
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
    let refusal = Stall { pool: pool.clone(), name: name.to_string(), table: "admin.forms" };
    sqlx::query(sqlx::AssertSqlSafe(trigger)).execute(pool).await.unwrap();
    refusal
}

/// A portal GET sent as htmx sends it, answered in full.
pub(super) async fn portal_get_htmx(engine: &Arc<Engine>, st: &Arc<AdminState>, cookie: &str, uri: &str) -> Response {
    let portal = crate::routes::Portal { st: st.clone(), engine: engine.clone() };
    let req = Request::builder().uri(uri).header("cookie", cookie).header("hx-request", "true");
    crate::routes::router(portal).oneshot(req.body(Body::empty()).unwrap()).await.unwrap()
}

/// A confirm of no reason, asking for `type_to_confirm` when given.
pub(super) fn confirm_spec(type_to_confirm: Option<&str>) -> controlplane::ConfirmSpec {
    controlplane::ConfirmSpec {
        title: "Skip".to_string(),
        body: "Skip the event.".to_string(),
        tone: controlplane::ConfirmTone::Danger,
        impact: Vec::new(),
        reason: controlplane::ReasonReq::None,
        reason_hint: None,
        type_to_confirm: type_to_confirm.map(str::to_string),
        confirm_label: "Skip".to_string(),
    }
}
