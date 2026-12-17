use super::super::*;
use super::support::*;

// ---- panels::resolve --------------------------------------------------------------

/// On a module that does not write, an implemented `TableRow` or `PanelTool` action that is
/// not a link makes its table panel readonly; the same action with `implemented: false`
/// leaves it ok.
#[tokio::test]
async fn an_unimplemented_row_or_tool_action_is_no_write_affordance() {
    let decl = contribution("list", Point::Page("users".to_string()), Role::Viewer);
    let points = [
        ActionPoint::TableRow("list".to_string()),
        ActionPoint::PanelTool("list".to_string()),
    ];
    for point in points {
        for (implemented, want) in [(false, PanelState::Ok), (true, PanelState::Readonly)] {
            let action = action_decl("ban", point.clone(), implemented);
            let table = answer(users_table(mixed_rows()));
            let (engine, _) = single(decl.clone(), vec![action], false, table).await;
            let view = resolve(&engine, &decl).await;
            assert_eq!(view.state, want, "{point:?} implemented: {implemented}");
        }
    }
}

/// A page panel answering `ColumnCells` is an error with nothing cached; with a cached
/// copy it is stale on that copy, the error kept.
#[tokio::test]
async fn a_page_panel_answering_column_cells_is_an_error_or_stale_on_its_cache() {
    let cells = || {
        answer(Primitive::ColumnCells(BTreeMap::from([(
            "p-1".to_string(),
            text("12"),
        )])))
    };
    let cold = contribution("summary", Point::Page("users".to_string()), Role::Viewer);
    let (engine, rec) = single(cold.clone(), Vec::new(), true, cells()).await;
    let view = resolve(&engine, &cold).await;
    assert_eq!(view.state, PanelState::Error);
    assert!(view.body.is_none());
    assert!(
        view.error
            .as_deref()
            .is_some_and(|e| e.contains("answered ColumnCells")),
        "{:?}",
        view.error
    );
    assert_eq!(rec.calls().len(), 1);

    let warm = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..cold
    };
    let props = Primitive::PropertyList(PropertyList {
        items: vec![("Level".to_string(), text("12"))],
        columns: 1,
        item: None,
        code: None,
    });
    let (engine, rec) = single(warm.clone(), Vec::new(), true, answer(props.clone())).await;
    assert_eq!(
        resolve(&engine, &warm).await.state,
        PanelState::Ok,
        "the first answer is cached"
    );
    rec.answer("summary", cells());
    let view = resolve(&engine, &warm).await;
    assert_eq!(view.state, PanelState::Stale);
    assert_eq!(
        view.body.map(|b| b.primitive),
        Some(props),
        "the cached copy, never the cells"
    );
    assert!(
        view.error
            .as_deref()
            .is_some_and(|e| e.contains("answered ColumnCells")),
        "{:?}",
        view.error
    );
}

/// A table or queue filter on a key its tab declares draws; one on a key it does not declare
/// is an error naming the key, since the panel route drops that key and the filter could
/// never narrow.
#[tokio::test]
async fn a_panel_filter_on_an_undeclared_key_is_an_error() {
    let filter = |key: &str| controlplane::FilterDef {
        key: key.to_string(),
        label: key.to_string(),
        kind: controlplane::FilterKind::Text,
    };
    let table = |keys: &[&str]| {
        let mut table = users_table(vec![table_row(None, "Anna")]);
        if let Primitive::DataTable(t) = &mut table {
            t.filters = keys.iter().map(|k| filter(k)).collect();
        }
        answer(table)
    };
    let queue = |keys: &[&str]| {
        answer(Primitive::WorkQueue(controlplane::WorkQueue {
            states: Vec::new(),
            selected: String::new(),
            items: Vec::new(),
            item_label: "Id".to_string(),
            item_noun: controlplane::Noun {
                one: "item".to_string(),
                many: "items".to_string(),
            },
            columns: Vec::new(),
            page: PageInfo {
                next_cursor: None,
                size: 25,
                total: None,
            },
            filters: keys.iter().map(|k| filter(k)).collect(),
            search_placeholder: None,
            selectable: false,
        }))
    };
    let (kind, tab, tab_label) = ("user".to_string(), "items".to_string(), "Items".to_string());
    let point = Point::EntityTab {
        kind,
        tab,
        tab_label,
        columns: 1,
        params: vec!["owner".to_string()],
    };
    let decl = contribution("items", point, Role::Viewer);
    let (engine, rec) = single(decl.clone(), Vec::new(), false, table(&["owner"])).await;
    let view = resolve(&engine, &decl).await;
    assert_eq!(
        view.state,
        PanelState::Ok,
        "a declared filter key draws: {:?}",
        view.error
    );

    for (what, body) in [("table", table(&["owner", "type"])), ("queue", queue(&["type"]))] {
        rec.answer("items", body);
        let view = resolve(&engine, &decl).await;
        assert_eq!(view.state, PanelState::Error, "{what}");
        assert!(view.body.is_none(), "{what}");
        let named = view
            .error
            .as_deref()
            .is_some_and(|e| e.contains("filter \"type\" is not a param"));
        assert!(named, "{what}: {:?}", view.error);
    }
}

/// A panel answering a cell that holds both a link and a label, at the top or inside another
/// cell's `more`, is an error with no body.
#[tokio::test]
async fn a_panel_answering_a_linked_and_labelled_cell_is_an_error() {
    let decl = contribution("summary", Point::Page("users".to_string()), Role::Viewer);
    let both = Cell {
        label: Some(user_ref("p-1")),
        ..user_link("p-1", "p-1")
    };
    let nested = Cell {
        more: vec![both.clone()],
        ..text("Level 12")
    };
    for (c, at) in [(both, "top"), (nested, "more")] {
        let props = Primitive::PropertyList(PropertyList {
            items: vec![("Owner".to_string(), c)],
            columns: 1,
            item: None,
            code: None,
        });
        let (engine, _) = single(decl.clone(), Vec::new(), true, answer(props)).await;
        let view = resolve(&engine, &decl).await;
        assert_eq!(view.state, PanelState::Error, "{at}");
        assert!(view.body.is_none(), "{at}");
        let error = view.error.as_deref();
        assert!(
            error.is_some_and(|e| e.contains("both a link and a label")),
            "{at}: {error:?}"
        );
    }
}

/// Queries that differ only in `refs` never share a cached copy: with `["a", "b"]` cached, a
/// failing call for `["ab"]` or for no refs is an error, and one for `["a", "b"]` is stale on it.
#[tokio::test]
async fn panel_queries_differing_only_in_refs_cache_apart() {
    let decl = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("summary", Point::Page("users".to_string()), Role::Viewer)
    };
    let props = Primitive::PropertyList(PropertyList {
        items: vec![("Level".to_string(), text("12"))],
        columns: 1,
        item: None,
        code: None,
    });
    let (engine, rec) = single(decl.clone(), Vec::new(), true, answer(props)).await;
    assert_eq!(resolve_refs(&engine, &decl, &["a", "b"]).await.state, PanelState::Ok);

    rec.answer(
        "summary",
        Answer::Fail(opsapi::Error::unavailable("summary store down")),
    );
    for refs in [&["ab"][..], &[]] {
        assert_eq!(
            resolve_refs(&engine, &decl, refs).await.state,
            PanelState::Error,
            "refs {refs:?}"
        );
    }
    assert_eq!(resolve_refs(&engine, &decl, &["a", "b"]).await.state, PanelState::Stale);
}

/// A `KpiTiles` answer with no tiles resolves to the empty state; one with a tile is ok.
#[tokio::test]
async fn an_empty_kpi_tiles_answer_resolves_empty() {
    let decl = contribution("tiles", Point::Page("overview".to_string()), Role::Viewer);
    for (tiles, want) in [
        (Vec::new(), PanelState::Empty),
        (vec![kpi_tile(vec![1.0], None)], PanelState::Ok),
    ] {
        let count = tiles.len();
        let (engine, _) = single(decl.clone(), Vec::new(), false, answer(Primitive::KpiTiles(tiles))).await;
        assert_eq!(resolve(&engine, &decl).await.state, want, "{count} tile(s)");
    }
}

/// A non-finite series value or capacity in any tile of a `KpiTiles` answer reaches the portal
/// as 0.
#[tokio::test]
async fn every_kpi_tiles_tile_is_made_finite() {
    let decl = contribution("tiles", Point::Page("overview".to_string()), Role::Viewer);
    let tiles = vec![
        kpi_tile(vec![1.0], None),
        kpi_tile(vec![f64::NAN, 2.0], Some((f64::INFINITY, 10.0))),
    ];
    let (engine, _) = single(decl.clone(), Vec::new(), false, answer(Primitive::KpiTiles(tiles))).await;
    let view = resolve(&engine, &decl).await;
    let Some(Primitive::KpiTiles(tiles)) = view.body.map(|b| b.primitive) else {
        panic!("a KpiTiles body in state {:?}", view.state)
    };
    assert_eq!(tiles[1].series, [0.0, 2.0]);
    assert_eq!(tiles[1].capacity, Some((0.0, 10.0)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_two_column_entity_tab_draws_a_grid() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-grid");
    let cookie = operator_cookie(&pool, &user).await;
    let tab = |id: &str, columns: u8| {
        let (kind, tab, tab_label, params) = ("user".to_string(), id.to_string(), id.to_string(), Vec::new());
        let point = Point::EntityTab {
            kind,
            tab,
            tab_label,
            columns,
            params,
        };
        contribution(id, point, Role::Viewer)
    };
    let kind = EntityKindDecl {
        kind: "user".to_string(),
        label: "User".to_string(),
        icon: String::new(),
    };
    let manifest = Manifest {
        entity_kinds: vec![kind],
        ..module("users", vec![tab("stats", 2), tab("notes", 1)], Vec::new(), false)
    };
    let provider: Arc<dyn controlplane::Provider> = Recording::new(manifest, &[]);
    let engine = Arc::new(sourced(vec![provider]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/user/p-1?tab=stats").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<div class="grid g-2">"#), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/user/p-1?tab=notes").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(!raw.contains(r#"<div class="grid g-2">"#), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A table row opens its entity page only when its kind has an `EntityHeader`: a `guild`
/// row, whose kind has none, keeps its row-action menu without becoming a link.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_is_clickable_only_when_its_kind_has_an_entity_header() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-row-link");
    let cookie = operator_cookie(&pool, &user).await;
    let page = contribution("list", Point::Page("users".to_string()), Role::Viewer);
    let header = contribution("header", Point::EntityHeader("user".to_string()), Role::Viewer);
    let inspect = action_decl("guild.inspect", ActionPoint::RowAction("guild".to_string()), true);
    let provider: Arc<dyn controlplane::Provider> = Recording::new(
        module("users", vec![page, header], vec![inspect], true),
        &[("list", answer(users_table(mixed_rows())))],
    );
    let engine = Arc::new(sourced(vec![provider]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, USERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.contains(r#"<tr class="clickable" data-href="&#x2f;admin&#x2f;e&#x2f;user&#x2f;p-1">"#),
        "{raw}"
    );
    assert!(
        raw.contains(r#"<tr class="clickable" data-href="&#x2f;admin&#x2f;e&#x2f;user&#x2f;p-2">"#),
        "{raw}"
    );
    assert_eq!(
        raw.matches(r#"<tr class="clickable""#).count(),
        2,
        "only the user rows open a page: {raw}"
    );
    assert!(
        !raw.contains("&#x2f;e&#x2f;guild"),
        "a kind with no EntityHeader has no entity page: {raw}"
    );
    let menu = r#"data-menu-url="&#x2f;admin&#x2f;_menu&#x2f;guild&#x2f;g-7""#;
    assert!(raw.contains(menu), "the guild row keeps its menu: {raw}");

    cleanup_user(&pool, &user).await;
}

/// The row menu of a module whose source missed the latest refresh marks its group
/// unavailable, `data-state="error"`, and draws its items disabled; a healthy module's group
/// is unchanged and `data-state="ok"`. The menu root stays `ok`: the down source has answered
/// before, so its module is drawn.
#[tokio::test(flavor = "multi_thread")]
async fn a_row_menu_group_of_a_down_module_is_unavailable_and_disabled() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-menu-down");
    let cookie = operator_cookie(&pool, &user).await;
    let row_action = |id: &str| action_decl(id, ActionPoint::RowAction("user".to_string()), true);
    let face = |name: &str, action: &str| {
        let provider: Arc<dyn controlplane::Provider> =
            Recording::new(module(name, Vec::new(), vec![row_action(action)], true), &[]);
        Arc::new(Flaky {
            inner: controlplane::LocalFace::new(vec![provider]),
            down: std::sync::atomic::AtomicBool::new(false),
        })
    };
    let (accounts, wallet) = (face("accounts", "suspend"), face("wallet", "grant"));
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts.clone()), ("wallet-svc", wallet.clone())]
        .into_iter()
        .map(|(peer, face)| Source {
            peer: peer.to_string(),
            face,
        })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    wallet.down.store(true, std::sync::atomic::Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(engine.snapshot().module_ok("accounts"));
    assert!(
        !engine.snapshot().module_ok("wallet"),
        "wallet keeps its last-good manifest, unhealthy"
    );

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_menu/user/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.starts_with(r#"<div class="menu" data-menu-popup="" data-state="ok">"#),
        "{raw}"
    );
    let unavailable = r#"<span style="color:var(--err)">unavailable</span>"#;
    let (accounts_group, wallet_group) = raw.split_once(r#"<div class="menu-sep">"#).expect("two groups");
    assert!(
        accounts_group.contains("<span>accounts</span>") && !accounts_group.contains(unavailable),
        "{raw}"
    );
    assert!(
        accounts_group.contains(r#"<button type="button" class="menu-item""#),
        "{raw}"
    );
    assert!(
        accounts_group.contains(r#"<div class="menu-group" data-state="ok">"#),
        "{raw}"
    );
    assert!(!accounts_group.contains(r#"data-state="error""#), "{raw}");
    assert!(
        wallet_group.contains(r#"<div class="menu-group" data-state="error">"#),
        "{raw}"
    );
    assert!(
        wallet_group.contains("<span>wallet</span>") && wallet_group.contains(unavailable),
        "{raw}"
    );
    assert!(
        wallet_group.contains(
            r#"<div class="menu-item disabled" title="wallet module unavailable" data-refused-action="wallet/grant" data-refusal="module-down">"#
        ),
        "{raw}"
    );
    assert!(
        !wallet_group.contains("<button"),
        "a down module's item is not actionable: {raw}"
    );

    cleanup_user(&pool, &user).await;
}

/// A manifest source that has never answered draws no module, so the page root and the row
/// menu root carry `data-state="error"` while the answered module's group stays `ok`; once the
/// source answers, both roots are `ok`. A source answering an empty manifest list has
/// answered: it draws nothing and keeps the roots `ok`.
#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_never_answered_marks_the_page_and_menu_root_error() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-root-incomplete");
    let cookie = operator_cookie(&pool, &user).await;
    let row_action = |id: &str| action_decl(id, ActionPoint::RowAction("user".to_string()), true);
    let face = |name: &str, action: &str| {
        flaky(vec![Recording::new(
            module(name, Vec::new(), vec![row_action(action)], true),
            &[],
        )])
    };
    let (accounts, wallet) = (face("accounts", "suspend"), face("wallet", "grant"));
    wallet.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let engine = Arc::new(Engine::new());
    let sources = [
        ("accounts-svc", accounts),
        ("wallet-svc", wallet.clone()),
        ("empty-svc", flaky(Vec::new())),
    ]
    .into_iter()
    .map(|(peer, face)| Source {
        peer: peer.to_string(),
        face,
    })
    .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    assert!(engine.snapshot().module_ok("accounts"));
    assert!(
        engine.snapshot().route("wallet").is_none(),
        "wallet-svc has never answered"
    );
    assert!(!engine.snapshot().complete());

    let page_root = |state: &str| format!(r#"<div class="app" data-state="{state}">"#);
    let menu_root = |state: &str| format!(r#"<div class="menu" data-menu-popup="" data-state="{state}">"#);
    let (status, page) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&page_root("error")), "{page}");
    let (status, menu) = portal_get(&engine, &st, &cookie, "/admin/_menu/user/p-1").await;
    assert_eq!(status, StatusCode::OK, "{menu}");
    assert!(menu.starts_with(&menu_root("error")), "{menu}");
    assert!(
        menu.contains(r#"<div class="menu-group" data-state="ok"><span>accounts</span>"#),
        "{menu}"
    );
    assert!(
        !menu.contains("<span>wallet</span>"),
        "a source that never answered draws no group: {menu}"
    );

    wallet.down.store(false, std::sync::atomic::Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(engine.snapshot().complete());
    let (status, page) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&page_root("ok")), "{page}");
    let (status, menu) = portal_get(&engine, &st, &cookie, "/admin/_menu/user/p-1").await;
    assert_eq!(status, StatusCode::OK, "{menu}");
    assert!(
        menu.starts_with(&menu_root("ok")) && menu.contains("<span>wallet</span>"),
        "{menu}"
    );

    cleanup_user(&pool, &user).await;
}

/// A tab whose module's source missed the latest refresh draws the error dot; a healthy
/// module's tab does not.
#[tokio::test(flavor = "multi_thread")]
async fn a_tab_of_a_down_module_draws_the_error_dot() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-down");
    let cookie = operator_cookie(&pool, &user).await;
    let accounts = user_owner(module(
        "accounts",
        vec![user_tab("profile", "profile")],
        Vec::new(),
        true,
    ));
    let accounts = flaky(vec![Recording::new(accounts, &[])]);
    let count = Point::EntityTabCount {
        kind: "user".to_string(),
        tab: "wallet".to_string(),
    };
    let wallet_tab = vec![
        user_tab("balances", "wallet"),
        contribution("balance-count", count, Role::Viewer),
    ];
    let wallet = module("wallet", wallet_tab, Vec::new(), true);
    let wallet = flaky(vec![Recording::new(wallet, &[])]);
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts.clone()), ("wallet-svc", wallet.clone())]
        .into_iter()
        .map(|(peer, face)| Source {
            peer: peer.to_string(),
            face: face as Arc<dyn controlplane::ControlPlane>,
        })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    wallet.down.store(true, Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(!engine.snapshot().module_ok("wallet"));

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/user/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let dot = r#"<span class="dot err" title="module unavailable"></span>"#;
    let again = "a down tab loads no count that would dot it again";
    assert!(!tab_button(&raw, "wallet").contains("balance-count"), "{again}: {raw}");
    assert!(tab_button(&raw, "wallet").contains(dot), "{raw}");
    assert!(!tab_button(&raw, "profile").contains(dot), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A contribution declaring `readonly` draws the read-only state with its own text in a
/// module that writes, and its tab shows the lock; a tab without one shows none.
#[tokio::test(flavor = "multi_thread")]
async fn a_readonly_decl_forces_the_readonly_state_with_its_text() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-readonly-decl");
    let cookie = operator_cookie(&pool, &user).await;
    let reason = "Read-only: storage exposes saves for inspection only.";
    let saves = ContributionDecl {
        readonly: Some(reason.to_string()),
        ..user_tab("saves", "saves")
    };
    let storage = user_owner(module(
        "storage",
        vec![saves, user_tab("quota", "quota")],
        Vec::new(),
        true,
    ));
    let props = || {
        let items = vec![("Slots".to_string(), text("3"))];
        Primitive::PropertyList(PropertyList {
            items,
            columns: 1,
            item: None,
            code: None,
        })
    };
    let storage = Recording::new(storage, &[("saves", answer(props())), ("quota", answer(props()))]);
    let engine = Arc::new(sourced(vec![storage as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/user/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let lock = r#"<span class="muted" title="read-only">"#;
    assert!(tab_button(&raw, "saves").contains(lock), "{raw}");
    assert!(!tab_button(&raw, "quota").contains(lock), "{raw}");

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/saves?entity=user:p-1").await;
    assert!(raw.contains(r#"data-state="readonly""#), "{raw}");
    assert!(
        raw.contains(&format!("{reason}</div>")),
        "the declared text is the banner: {raw}"
    );
    assert!(!raw.contains("does not accept remote edits"), "{raw}");
    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/quota?entity=user:p-1").await;
    assert!(raw.contains(r#"data-state="ok""#), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// The selected tab's `EntityTabTile` contributions of the page's kind draw in the tiles row
/// above its panels; another tab's and another kind's draw nowhere.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_selected_tabs_tiles_draw_above_its_panels() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-tiles");
    let cookie = operator_cookie(&pool, &user).await;
    let tile = |id: &str, kind: &str, tab: &str| {
        contribution(
            id,
            Point::EntityTabTile {
                kind: kind.to_string(),
                tab: tab.to_string(),
            },
            Role::Viewer,
        )
    };
    let contributions = vec![
        user_tab("items", "items"),
        user_tab("history", "history"),
        tile("items-tile", "user", "items"),
        tile("history-tile", "user", "history"),
        tile("guild-tile", "guild", "items"),
    ];
    let inventory = user_owner(module("inventory", contributions, Vec::new(), false));
    let engine = Arc::new(sourced(vec![Recording::new(inventory, &[]) as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/user/p-1?tab=items").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let url = |id: &str| format!("&#x2f;admin&#x2f;_panel&#x2f;inventory&#x2f;{id}?");
    let at = raw
        .find(r#"<div class="grid g-tiles""#)
        .unwrap_or_else(|| panic!("a tiles row in {raw}"));
    let row = &raw[at..at
        + raw[at..]
            .find(&url("items"))
            .expect("the tab's panel follows its tiles")];
    assert!(row.contains(&url("items-tile")), "{row}");
    for other in ["history-tile", "guild-tile"] {
        assert!(!raw.contains(&url(other)), "{other} draws on the items tab: {raw}");
    }

    cleanup_user(&pool, &user).await;
}

/// A tool on a contribution declaring `readonly` draws disabled with the declared text, and
/// its POST is refused with that text before the provider is called, in a module that writes.
#[tokio::test(flavor = "multi_thread")]
async fn a_tool_on_a_readonly_contribution_is_disabled_and_its_post_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-readonly-tool");
    let cookie = operator_cookie(&pool, &user).await;
    let reason = "Read-only: storage exposes saves for inspection only.";
    let saves = ContributionDecl {
        readonly: Some(reason.to_string()),
        ..user_tab("saves", "saves")
    };
    let wipe = action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true);
    let storage = user_owner(module("storage", vec![saves], vec![wipe], true));
    let items = vec![("Slots".to_string(), text("3"))];
    let props = Primitive::PropertyList(PropertyList {
        items,
        columns: 1,
        item: None,
        code: None,
    });
    let storage = Recording::new(storage, &[("saves", answer(props))]);
    let engine = Arc::new(sourced(vec![storage.clone() as Arc<dyn controlplane::Provider>]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/saves?entity=user:p-1").await;
    assert!(raw.contains(&format!(r#"disabled title="{reason}""#)), "{raw}");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/storage/wipe", "_csrf=csrf").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{raw}");
    assert!(raw.contains(reason), "{raw}");
    assert_eq!(
        storage.invokes.load(Ordering::SeqCst),
        0,
        "a refused write never reaches the provider"
    );

    cleanup_user(&pool, &user).await;
}
