//! Engine fixtures: a fleet routed through one source per provider, the panel and label passes over it, and their fan-out assertions.

use super::*;

/// Each module behind its own source: `users` serves the table page, `levels` (Level),
/// `guilds` (Guild) and `secrets` (Secret, admin only) are `user` list columns, and
/// `members` (Members) is a `guild` list column. Level answers `p-1`, and `g-7` too, which
/// no `user` row may draw.
pub(in crate::tests) struct Fleet {
    engine: Arc<Engine>,
    pub(in crate::tests) users: Arc<Recording>,
    pub(in crate::tests) levels: Arc<Recording>,
    pub(in crate::tests) guilds: Arc<Recording>,
    secrets: Arc<Recording>,
    pub(in crate::tests) members: Arc<Recording>,
}

impl Fleet {
    pub(in crate::tests) async fn new(
        table: Primitive,
        guild: Answer,
        users_write: bool,
        users_actions: Vec<ActionDecl>,
    ) -> Fleet {
        let page = contribution("list", Point::Page("users".to_string()), Role::Viewer);
        Fleet::serving(page, table, guild, users_write, users_actions).await
    }

    /// The fleet with `page` as the users page's declaration.
    pub(in crate::tests) async fn serving(
        page: ContributionDecl,
        table: Primitive,
        guild: Answer,
        users_write: bool,
        users_actions: Vec<ActionDecl>,
    ) -> Fleet {
        let users = Recording::new(
            module("users", vec![page], users_actions, users_write),
            &[("list", answer(table))],
        );
        let levels_cells = BTreeMap::from([("p-1".to_string(), text("12")), ("g-7".to_string(), text("99"))]);
        let levels = Recording::new(
            module(
                "levels",
                vec![list_column("level", "user", "Level", Role::Viewer, 0)],
                Vec::new(),
                false,
            ),
            &[("level", answer(Primitive::ColumnCells(levels_cells)))],
        );
        let guilds = Recording::new(
            module(
                "guilds",
                vec![list_column("guild", "user", "Guild", Role::Viewer, 1)],
                Vec::new(),
                false,
            ),
            &[("guild", guild)],
        );
        let secrets = Recording::new(
            module(
                "secrets",
                vec![list_column("secret", "user", "Secret", Role::Admin, 2)],
                Vec::new(),
                false,
            ),
            &[("secret", answer(Primitive::ColumnCells(BTreeMap::new())))],
        );
        let members = Recording::new(
            module(
                "members",
                vec![list_column("members", "guild", "Members", Role::Viewer, 3)],
                Vec::new(),
                false,
            ),
            &[("members", answer(Primitive::ColumnCells(BTreeMap::new())))],
        );
        let providers: Vec<Arc<dyn controlplane::Provider>> = vec![
            users.clone(),
            levels.clone(),
            guilds.clone(),
            secrets.clone(),
            members.clone(),
        ];
        let engine = Arc::new(sourced(providers).await);
        assert_eq!(engine.snapshot().modules.len(), 5, "every source's manifest is routed");
        Fleet {
            engine,
            users,
            levels,
            guilds,
            secrets,
            members,
        }
    }

    pub(in crate::tests) async fn get(&self, st: &Arc<AdminState>, cookie: &str, uri: &str) -> (StatusCode, String) {
        portal_get(&self.engine, st, cookie, uri).await
    }
}

/// An engine routing each provider through a source of its own, as split peers are.
pub(in crate::tests) async fn sourced(providers: Vec<Arc<dyn controlplane::Provider>>) -> Engine {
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

pub(in crate::tests) const USERS_PANEL: &str = "/admin/_panel/users/list";

pub(in crate::tests) const GUILD_MARKER: &str = r#"<span class="muted" title="guilds module unavailable">"#;

/// The page as an operator sees it with Guild failing as `guild`: one call per allowed
/// `user` column with the page's user ids in row order, none for the admin-only or the
/// `guild` column, Level's cell at `list_columns_at` for the row it answered and empty
/// elsewhere, and Guild's marker in every row with exactly one warn banner.
pub(in crate::tests) async fn assert_one_fan_out_with_guild_failing(guild: Answer, why: &str) {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-cols");
    let cookie = operator_cookie(&pool, &user).await;
    let fleet = Fleet::new(users_table(mixed_rows()), guild, true, Vec::new()).await;

    let (status, raw) = fleet.get(&st, &cookie, USERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{why}: {raw}");
    assert!(raw.contains(r#"data-state="ok""#), "{why}: {raw}");
    let refs = vec!["p-1".to_string(), "p-2".to_string()];
    for (name, column) in [("levels", &fleet.levels), ("guilds", &fleet.guilds)] {
        let calls = column.calls();
        assert_eq!(calls.len(), 1, "{why}: {name} is called once per page: {calls:?}");
        assert_eq!(calls[0].refs, refs, "{why}: {name} gets the user ids in row order");
        assert_eq!(calls[0].entity, None, "{why}: {name}");
    }
    assert!(
        fleet.secrets.calls().is_empty(),
        "{why}: a column above the operator's role is never called"
    );
    assert!(
        fleet.members.calls().is_empty(),
        "{why}: a column of another kind is never called"
    );
    assert_eq!(fleet.users.calls().len(), 1, "{why}");
    assert!(
        fleet.users.calls()[0].refs.is_empty(),
        "{why}: a page panel's own query carries no refs"
    );

    let (heads, rows) = table_grid(&raw);
    assert_eq!(
        heads,
        ["Name", "<span>Level</span>", "<span>Guild</span>", "Status"],
        "{why}"
    );
    assert_eq!(rows.len(), 4, "{why}");
    assert_eq!(rows[0][1], "12", "{why}: the answered row's cell");
    for (i, row) in rows.iter().enumerate() {
        if i > 0 {
            assert_eq!(row[1], "", "{why}: row {i} has no Level cell: {row:?}");
        }
        assert!(
            row[2].starts_with(GUILD_MARKER),
            "{why}: row {i} draws Guild's marker: {row:?}"
        );
    }
    assert_eq!(raw.matches(r#"<div class="banner warn">"#).count(), 1, "{why}: {raw}");
    assert!(
        raw.contains("Guild column unavailable — guilds module did not answer."),
        "{why}: {raw}"
    );
    assert!(!raw.contains("Secret") && !raw.contains("Members"), "{why}: {raw}");

    cleanup_user(&pool, &user).await;
}

/// Far past every deadline below, so a fan-out that never returns fails instead of hanging.
pub(in crate::tests) const HANG_GUARD: Duration = Duration::from_secs(3600);

/// The `user` fan-out of `p-1` and `p-2` for an admin, and the virtual time it took.
pub(in crate::tests) async fn fan_out_guarded(engine: &Engine) -> (Vec<columns::ListColumn>, Duration) {
    fan_out_refs(engine, vec!["p-1".to_string(), "p-2".to_string()]).await
}

/// The `user` fan-out of `refs` for an admin, and the virtual time it took.
pub(in crate::tests) async fn fan_out_refs(engine: &Engine, refs: Vec<String>) -> (Vec<columns::ListColumn>, Duration) {
    let operator = Operator {
        login: "ops".to_string(),
        role: Role::Admin,
    };
    let snapshot = engine.snapshot();
    let start = tokio::time::Instant::now();
    let fanned = tokio::time::timeout(HANG_GUARD, columns::fan_out(&snapshot, &operator, "user", refs))
        .await
        .expect("the fan-out returns once its deadlines elapse");
    (fanned, start.elapsed())
}

/// The label pass over `body` for `role`, guarded against a hang.
pub(in crate::tests) async fn label_pass(engine: &Engine, role: Role, body: &Primitive) -> labels::Labels {
    let operator = Operator {
        login: "ops".to_string(),
        role,
    };
    let snapshot = engine.snapshot();
    tokio::time::timeout(HANG_GUARD, labels::pass(&snapshot, &operator, body))
        .await
        .expect("the label pass returns once its deadlines elapse")
}

/// One module `m` behind one source serving `decl` with `actions`, answering `answer`.
pub(in crate::tests) async fn single(
    decl: ContributionDecl,
    actions: Vec<ActionDecl>,
    writes: bool,
    answer: Answer,
) -> (Engine, Arc<Recording>) {
    let id = decl.id.clone();
    let rec = Recording::new(module("m", vec![decl], actions, writes), &[(id.as_str(), answer)]);
    let provider: Arc<dyn controlplane::Provider> = rec.clone();
    let source = Source {
        peer: "m-svc".to_string(),
        face: Arc::new(controlplane::LocalFace::new(vec![provider])),
    };
    let engine = Engine::new();
    engine.install(Snapshot::seeded(vec![source], None));
    refresh_once(&engine).await;
    (engine, rec)
}

pub(in crate::tests) async fn resolve(engine: &Engine, decl: &ContributionDecl) -> panels::PanelView {
    resolve_refs(engine, decl, &[]).await
}

pub(in crate::tests) async fn resolve_refs(
    engine: &Engine,
    decl: &ContributionDecl,
    refs: &[&str],
) -> panels::PanelView {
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
    let operator = Operator {
        login: "ops".to_string(),
        role: Role::Admin,
    };
    panels::resolve(engine, &engine.snapshot(), &operator, "m", decl, query).await
}

/// A provider whose `support/list` panel is a table with a Region Select over eu and us.
pub(in crate::tests) async fn region_select_engine() -> Arc<Engine> {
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
    let manifest = Manifest {
        pages: vec![page],
        ..module("support", vec![list], Vec::new(), false)
    };
    let mut table = users_table(vec![table_row(None, "Anna")]);
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Select(vec!["eu".to_string(), "us".to_string()]);
        t.filters = vec![controlplane::FilterDef {
            key: "region".to_string(),
            label: "Region".to_string(),
            kind,
        }];
    }
    let recording = Recording::new(manifest, &[("list", answer(table))]);
    Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await)
}

/// The `list` panel of page `queue`, declaring `owner` and `region`, answering `table` with
/// an `owner` Text filter.
pub(in crate::tests) async fn owner_text_engine(mut table: Primitive) -> Arc<Engine> {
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
    let manifest = Manifest {
        pages: vec![page],
        ..module("support", vec![list], Vec::new(), false)
    };
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Text;
        t.filters = vec![controlplane::FilterDef {
            key: "owner".to_string(),
            label: "Owner".to_string(),
            kind,
        }];
    }
    let recording = Recording::new(manifest, &[("list", answer(table))]);
    Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await)
}
