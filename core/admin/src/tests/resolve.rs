use super::super::*;
use super::support::*;

// ---- panels::resolve --------------------------------------------------------------

/// On a module that does not write, an implemented `TableRow` or `PanelTool` action that is
/// not a link makes its table panel readonly; the same action with `implemented: false`
/// leaves it ok.
#[tokio::test]
async fn an_unimplemented_row_or_tool_action_is_no_write_affordance() {
    let decl = contribution("list", Point::Page("players".to_string()), Role::Viewer);
    let points = [ActionPoint::TableRow("list".to_string()), ActionPoint::PanelTool("list".to_string())];
    for point in points {
        for (implemented, want) in [(false, PanelState::Ok), (true, PanelState::Readonly)] {
            let action = action_decl("ban", point.clone(), implemented);
            let table = answer(players_table(mixed_rows()));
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
    let cells = || answer(Primitive::ColumnCells(BTreeMap::from([("p-1".to_string(), text("12"))])));
    let cold = contribution("summary", Point::Page("players".to_string()), Role::Viewer);
    let (engine, rec) = single(cold.clone(), Vec::new(), true, cells()).await;
    let view = resolve(&engine, &cold).await;
    assert_eq!(view.state, PanelState::Error);
    assert!(view.body.is_none());
    assert!(view.error.as_deref().is_some_and(|e| e.contains("answered ColumnCells")), "{:?}", view.error);
    assert_eq!(rec.calls().len(), 1);

    let warm = ContributionDecl { cache_ttl_s: Some(3600), ..cold };
    let props = Primitive::PropertyList(PropertyList {
        items: vec![("Level".to_string(), text("12"))],
        columns: 1,
        item: None,
        code: None,
    });
    let (engine, rec) = single(warm.clone(), Vec::new(), true, answer(props.clone())).await;
    assert_eq!(resolve(&engine, &warm).await.state, PanelState::Ok, "the first answer is cached");
    rec.answer("summary", cells());
    let view = resolve(&engine, &warm).await;
    assert_eq!(view.state, PanelState::Stale);
    assert_eq!(view.body.map(|b| b.primitive), Some(props), "the cached copy, never the cells");
    assert!(view.error.as_deref().is_some_and(|e| e.contains("answered ColumnCells")), "{:?}", view.error);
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
        let mut table = players_table(vec![table_row(None, "Anna")]);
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
            item_noun: controlplane::Noun { one: "item".to_string(), many: "items".to_string() },
            columns: Vec::new(),
            page: PageInfo { next_cursor: None, size: 25, total: None },
            filters: keys.iter().map(|k| filter(k)).collect(),
            search_placeholder: None,
            selectable: false,
        }))
    };
    let (kind, tab, tab_label) = ("player".to_string(), "items".to_string(), "Items".to_string());
    let point = Point::EntityTab { kind, tab, tab_label, columns: 1, params: vec!["owner".to_string()] };
    let decl = contribution("items", point, Role::Viewer);
    let (engine, rec) = single(decl.clone(), Vec::new(), false, table(&["owner"])).await;
    let view = resolve(&engine, &decl).await;
    assert_eq!(view.state, PanelState::Ok, "a declared filter key draws: {:?}", view.error);

    for (what, body) in [("table", table(&["owner", "type"])), ("queue", queue(&["type"]))] {
        rec.answer("items", body);
        let view = resolve(&engine, &decl).await;
        assert_eq!(view.state, PanelState::Error, "{what}");
        assert!(view.body.is_none(), "{what}");
        let named = view.error.as_deref().is_some_and(|e| e.contains("filter \"type\" is not a param"));
        assert!(named, "{what}: {:?}", view.error);
    }
}

/// A panel answering a cell that holds both a link and a label, at the top or inside another
/// cell's `more`, is an error with no body.
#[tokio::test]
async fn a_panel_answering_a_linked_and_labelled_cell_is_an_error() {
    let decl = contribution("summary", Point::Page("players".to_string()), Role::Viewer);
    let both = Cell { label: Some(player_ref("p-1")), ..player_link("p-1", "p-1") };
    let nested = Cell { more: vec![both.clone()], ..text("Level 12") };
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
        assert!(error.is_some_and(|e| e.contains("both a link and a label")), "{at}: {error:?}");
    }
}

/// Queries that differ only in `refs` never share a cached copy: with `["a", "b"]` cached, a
/// failing call for `["ab"]` or for no refs is an error, and one for `["a", "b"]` is stale on it.
#[tokio::test]
async fn panel_queries_differing_only_in_refs_cache_apart() {
    let decl = ContributionDecl {
        cache_ttl_s: Some(3600),
        ..contribution("summary", Point::Page("players".to_string()), Role::Viewer)
    };
    let props = Primitive::PropertyList(PropertyList {
        items: vec![("Level".to_string(), text("12"))],
        columns: 1,
        item: None,
        code: None,
    });
    let (engine, rec) = single(decl.clone(), Vec::new(), true, answer(props)).await;
    assert_eq!(resolve_refs(&engine, &decl, &["a", "b"]).await.state, PanelState::Ok);

    rec.answer("summary", Answer::Fail(opsapi::Error::unavailable("summary store down")));
    for refs in [&["ab"][..], &[]] {
        assert_eq!(resolve_refs(&engine, &decl, refs).await.state, PanelState::Error, "refs {refs:?}");
    }
    assert_eq!(resolve_refs(&engine, &decl, &["a", "b"]).await.state, PanelState::Stale);
}

/// A `KpiTiles` answer with no tiles resolves to the empty state; one with a tile is ok.
#[tokio::test]
async fn an_empty_kpi_tiles_answer_resolves_empty() {
    let decl = contribution("tiles", Point::Page("overview".to_string()), Role::Viewer);
    for (tiles, want) in [(Vec::new(), PanelState::Empty), (vec![kpi_tile(vec![1.0], None)], PanelState::Ok)] {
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
    let tiles = vec![kpi_tile(vec![1.0], None), kpi_tile(vec![f64::NAN, 2.0], Some((f64::INFINITY, 10.0)))];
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
        let (kind, tab, tab_label, params) = ("player".to_string(), id.to_string(), id.to_string(), Vec::new());
        let point = Point::EntityTab { kind, tab, tab_label, columns, params };
        contribution(id, point, Role::Viewer)
    };
    let kind = EntityKindDecl { kind: "player".to_string(), label: "Player".to_string(), icon: String::new() };
    let manifest = Manifest {
        entity_kinds: vec![kind],
        ..module("players", vec![tab("stats", 2), tab("notes", 1)], Vec::new(), false)
    };
    let provider: Arc<dyn controlplane::Provider> = Recording::new(manifest, &[]);
    let engine = Arc::new(sourced(vec![provider]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1?tab=stats").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<div class="grid g-2">"#), "{raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1?tab=notes").await;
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
    let page = contribution("list", Point::Page("players".to_string()), Role::Viewer);
    let header = contribution("header", Point::EntityHeader("player".to_string()), Role::Viewer);
    let inspect = action_decl("guild.inspect", ActionPoint::RowAction("guild".to_string()), true);
    let provider: Arc<dyn controlplane::Provider> = Recording::new(
        module("players", vec![page, header], vec![inspect], true),
        &[("list", answer(players_table(mixed_rows())))],
    );
    let engine = Arc::new(sourced(vec![provider]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, PLAYERS_PANEL).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<tr class="clickable" data-href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-1">"#), "{raw}");
    assert!(raw.contains(r#"<tr class="clickable" data-href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-2">"#), "{raw}");
    assert_eq!(raw.matches(r#"<tr class="clickable""#).count(), 2, "only the player rows open a page: {raw}");
    assert!(!raw.contains("&#x2f;e&#x2f;guild"), "a kind with no EntityHeader has no entity page: {raw}");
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
    let row_action = |id: &str| action_decl(id, ActionPoint::RowAction("player".to_string()), true);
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
        .map(|(peer, face)| Source { peer: peer.to_string(), face })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    wallet.down.store(true, std::sync::atomic::Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(engine.snapshot().module_ok("accounts"));
    assert!(!engine.snapshot().module_ok("wallet"), "wallet keeps its last-good manifest, unhealthy");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.starts_with(r#"<div class="menu" data-menu-popup="" data-state="ok">"#), "{raw}");
    let unavailable = r#"<span style="color:var(--err)">unavailable</span>"#;
    let (accounts_group, wallet_group) = raw.split_once(r#"<div class="menu-sep">"#).expect("two groups");
    assert!(accounts_group.contains("<span>accounts</span>") && !accounts_group.contains(unavailable), "{raw}");
    assert!(accounts_group.contains(r#"<button type="button" class="menu-item""#), "{raw}");
    assert!(accounts_group.contains(r#"<div class="menu-group" data-state="ok">"#), "{raw}");
    assert!(!accounts_group.contains(r#"data-state="error""#), "{raw}");
    assert!(wallet_group.contains(r#"<div class="menu-group" data-state="error">"#), "{raw}");
    assert!(wallet_group.contains("<span>wallet</span>") && wallet_group.contains(unavailable), "{raw}");
    assert!(
        wallet_group.contains(
            r#"<div class="menu-item disabled" title="wallet module unavailable" data-refused-action="wallet/grant" data-refusal="module-down">"#
        ),
        "{raw}"
    );
    assert!(!wallet_group.contains("<button"), "a down module's item is not actionable: {raw}");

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
    let row_action = |id: &str| action_decl(id, ActionPoint::RowAction("player".to_string()), true);
    let face = |name: &str, action: &str| flaky(vec![Recording::new(module(name, Vec::new(), vec![row_action(action)], true), &[])]);
    let (accounts, wallet) = (face("accounts", "suspend"), face("wallet", "grant"));
    wallet.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts), ("wallet-svc", wallet.clone()), ("empty-svc", flaky(Vec::new()))]
        .into_iter()
        .map(|(peer, face)| Source { peer: peer.to_string(), face })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    assert!(engine.snapshot().module_ok("accounts"));
    assert!(engine.snapshot().route("wallet").is_none(), "wallet-svc has never answered");
    assert!(!engine.snapshot().complete());

    let page_root = |state: &str| format!(r#"<div class="app" data-state="{state}">"#);
    let menu_root = |state: &str| format!(r#"<div class="menu" data-menu-popup="" data-state="{state}">"#);
    let (status, page) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&page_root("error")), "{page}");
    let (status, menu) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{menu}");
    assert!(menu.starts_with(&menu_root("error")), "{menu}");
    assert!(menu.contains(r#"<div class="menu-group" data-state="ok"><span>accounts</span>"#), "{menu}");
    assert!(!menu.contains("<span>wallet</span>"), "a source that never answered draws no group: {menu}");

    wallet.down.store(false, std::sync::atomic::Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(engine.snapshot().complete());
    let (status, page) = portal_get(&engine, &st, &cookie, "/admin").await;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(page.contains(&page_root("ok")), "{page}");
    let (status, menu) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{menu}");
    assert!(menu.starts_with(&menu_root("ok")) && menu.contains("<span>wallet</span>"), "{menu}");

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
    let accounts = player_owner(module("accounts", vec![player_tab("profile", "profile")], Vec::new(), true));
    let accounts = flaky(vec![Recording::new(accounts, &[])]);
    let count = Point::EntityTabCount { kind: "player".to_string(), tab: "wallet".to_string() };
    let wallet_tab = vec![player_tab("balances", "wallet"), contribution("balance-count", count, Role::Viewer)];
    let wallet = module("wallet", wallet_tab, Vec::new(), true);
    let wallet = flaky(vec![Recording::new(wallet, &[])]);
    let engine = Arc::new(Engine::new());
    let sources = [("accounts-svc", accounts.clone()), ("wallet-svc", wallet.clone())]
        .into_iter()
        .map(|(peer, face)| Source { peer: peer.to_string(), face: face as Arc<dyn controlplane::ControlPlane> })
        .collect();
    engine.install(Snapshot::seeded(sources, None));
    refresh_once(&engine).await;
    wallet.down.store(true, Ordering::SeqCst);
    refresh_once(&engine).await;
    assert!(!engine.snapshot().module_ok("wallet"));

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1").await;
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
    let saves = ContributionDecl { readonly: Some(reason.to_string()), ..player_tab("saves", "saves") };
    let storage = player_owner(module("storage", vec![saves, player_tab("quota", "quota")], Vec::new(), true));
    let props = || {
        let items = vec![("Slots".to_string(), text("3"))];
        Primitive::PropertyList(PropertyList { items, columns: 1, item: None, code: None })
    };
    let storage = Recording::new(storage, &[("saves", answer(props())), ("quota", answer(props()))]);
    let engine = Arc::new(sourced(vec![storage as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let lock = r#"<span class="muted" title="read-only">"#;
    assert!(tab_button(&raw, "saves").contains(lock), "{raw}");
    assert!(!tab_button(&raw, "quota").contains(lock), "{raw}");

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/saves?entity=player:p-1").await;
    assert!(raw.contains(r#"data-state="readonly""#), "{raw}");
    assert!(raw.contains(&format!("{reason}</div>")), "the declared text is the banner: {raw}");
    assert!(!raw.contains("does not accept remote edits"), "{raw}");
    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/quota?entity=player:p-1").await;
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
        contribution(id, Point::EntityTabTile { kind: kind.to_string(), tab: tab.to_string() }, Role::Viewer)
    };
    let contributions = vec![
        player_tab("items", "items"),
        player_tab("history", "history"),
        tile("items-tile", "player", "items"),
        tile("history-tile", "player", "history"),
        tile("guild-tile", "guild", "items"),
    ];
    let inventory = player_owner(module("inventory", contributions, Vec::new(), false));
    let engine = Arc::new(sourced(vec![Recording::new(inventory, &[]) as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/e/player/p-1?tab=items").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let url = |id: &str| format!("&#x2f;admin&#x2f;_panel&#x2f;inventory&#x2f;{id}?");
    let at = raw.find(r#"<div class="grid g-tiles""#).unwrap_or_else(|| panic!("a tiles row in {raw}"));
    let row = &raw[at..at + raw[at..].find(&url("items")).expect("the tab's panel follows its tiles")];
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
    let saves = ContributionDecl { readonly: Some(reason.to_string()), ..player_tab("saves", "saves") };
    let wipe = action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true);
    let storage = player_owner(module("storage", vec![saves], vec![wipe], true));
    let items = vec![("Slots".to_string(), text("3"))];
    let props = Primitive::PropertyList(PropertyList { items, columns: 1, item: None, code: None });
    let storage = Recording::new(storage, &[("saves", answer(props))]);
    let engine = Arc::new(sourced(vec![storage.clone() as Arc<dyn controlplane::Provider>]).await);

    let (_, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/storage/saves?entity=player:p-1").await;
    assert!(raw.contains(&format!(r#"disabled title="{reason}""#)), "{raw}");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/storage/wipe", "_csrf=csrf").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{raw}");
    assert!(raw.contains(reason), "{raw}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0, "a refused write never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A POST of an action id its module never declared is the portal's 404 naming
/// `<module>/<action>`, and the provider is never invoked: the portal's own lookup is the
/// only guard, controlplane does not refuse an undeclared id.
#[tokio::test(flavor = "multi_thread")]
async fn a_post_of_an_undeclared_action_is_a_404_and_never_reaches_the_provider() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undeclared-action");
    let cookie = operator_cookie(&pool, &user).await;
    let wipe = action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true);
    let storage = player_owner(module("storage", vec![player_tab("saves", "saves")], vec![wipe], true));
    let storage = Recording::new(storage, &[]);
    let engine = Arc::new(sourced(vec![storage.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) =
        portal_post(&engine, &st, &cookie, "/admin/_action/storage/save.download", "_csrf=csrf").await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{raw}");
    assert!(raw.contains("storage&#x2f;save.download: not found"), "{raw}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0, "an undeclared action never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A panel form's modes: an operator's GET draws only the modes it may use, picking the
/// first; a body naming no mode, or a mode the row does not hold, is refused before the
/// provider runs; a held mode invokes that mode's action.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_draws_the_admitted_modes_and_submits_the_posted_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-modes");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let burn = ActionDecl { min_role: Role::Admin, ..action_decl("burn", point.clone(), true) };
    let actions = vec![action_decl("grant", point.clone(), true), action_decl("revoke", point, true), burn];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let modes = vec![form_mode("grant", "Grant"), form_mode("revoke", "Revoke"), form_mode("burn", "Burn")];
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(moded_spec(modes))))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let panel = "/admin/_panel/ledger/funds?entity=player:p-1";

    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"data-mode="grant""#) && raw.contains(r#"data-mode="revoke""#), "{raw}");
    assert!(!raw.contains(r#"data-mode="burn""#), "an admin-only mode is not drawn to an operator: {raw}");
    assert!(raw.contains(r#"name="_mode" value="grant""#), "the first admitted mode is picked: {raw}");
    for (mode, why) in [("&_mode=burn", "a mode the row does not hold"), ("", "a body naming no mode")] {
        let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
        let body = format!("_csrf=csrf&_form={}{mode}", form_id_of(&raw));
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}: {raw}");
        assert!(ledger.invoked_actions().is_empty(), "{why} never reaches the provider");
    }
    let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
    let body = format!("_csrf=csrf&_form={}&_mode=revoke", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(ledger.invoked_actions(), vec!["revoke".to_string()], "the posted mode's action runs");

    cleanup_user(&pool, &user).await;
}

/// A claimed form row whose stored spec no longer decodes answers 503 and is released
/// before the answer, so it is not held for the claim window; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_claimed_form_answers_503_and_is_released() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undecodable-form");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let grant = vec![action_decl("grant", point, true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], grant, true));
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(moded_spec(Vec::new()))))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    sqlx::query("UPDATE admin.forms SET spec = '{\"kind\":\"Form\"}'::jsonb WHERE id = $1")
        .bind(&form_id)
        .execute(&pool)
        .await
        .unwrap();
    let held = || async {
        sqlx::query_scalar::<_, bool>("SELECT claimed_at IS NOT NULL FROM admin.forms WHERE id = $1")
            .bind(&form_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let body = format!("_csrf=csrf&_form={form_id}");
    for attempt in ["the first submit", "a resubmit"] {
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{attempt}: {raw}");
        assert!(!held().await, "{attempt}: the undecodable row is released before the 503");
    }
    assert!(ledger.invoked_actions().is_empty(), "an undecodable row never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A claimed click row whose stored spec no longer decodes answers 503 and is released
/// before the answer, so it is not held for the claim window; the provider is never called.
#[tokio::test(flavor = "multi_thread")]
async fn an_undecodable_claimed_click_answers_503_and_is_released() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-undecodable-click");
    let cookie = operator_cookie(&pool, &user).await;
    let kick = vec![action_decl("kick", ActionPoint::RowAction("player".to_string()), true)];
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), kick, true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let who = crate::engine::actions::Claimant {
        login: user.clone(),
        module: "ledger".to_string(),
        action: "kick".to_string(),
    };
    let entity = player_ref("p-1");
    let click_id = crate::engine::actions::click_row_id(&who, Some(&entity), None);
    crate::engine::forms::upsert_click(&pool, &click_id, &who, Some(&entity), None).await.unwrap();
    sqlx::query("UPDATE admin.forms SET spec = '{\"kind\":\"Unknown\"}'::jsonb WHERE id = $1")
        .bind(&click_id)
        .execute(&pool)
        .await
        .unwrap();
    let held = || async {
        sqlx::query_scalar::<_, bool>("SELECT claimed_at IS NOT NULL FROM admin.forms WHERE id = $1")
            .bind(&click_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for attempt in ["the first click", "a repeated click"] {
        let body = "_csrf=csrf&_entity=player:p-1";
        let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/kick", body).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{attempt}: {raw}");
        assert!(!held().await, "{attempt}: the undecodable click row is released before the 503");
    }
    assert!(ledger.invoked_actions().is_empty(), "an undecodable click row never reaches the provider");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form`'s mode actions draw in no menu and are refused as a bare click; the
/// modal's form posted with a mode invokes that mode's action.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_mode_actions_run_only_from_the_form() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-modes");
    let cookie = operator_cookie(&pool, &user).await;
    let row = || ActionPoint::RowAction("player".to_string());
    let spec = moded_spec(vec![form_mode("credit", "Credit"), form_mode("debit", "Debit")]);
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", row(), true) };
    let actions = vec![adjust, action_decl("credit", row(), true), action_decl("debit", row(), true)];
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), actions, true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_menu/player/p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("adjust"), "the form's action is in the menu: {raw}");
    assert!(!raw.contains("credit") && !raw.contains("debit"), "a mode action is in no menu: {raw}");
    let bare = "_csrf=csrf&_entity=player:p-1";
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/credit", bare).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a bare click on a mode action never reaches the provider");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let body = format!("_csrf=csrf&_form={}&_mode=debit", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    assert_eq!(ledger.invoked_actions(), vec!["debit".to_string()], "the posted mode's action runs");

    cleanup_user(&pool, &user).await;
}

/// A panel form's request id field shows the id of the instance it posts as, which the
/// submit sends as `request_id` whatever mode it picks; the field never enters the input, and
/// a body posting its key is refused before the provider runs.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_s_request_id_is_its_instance_id_and_never_its_input() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-rid");
    let cookie = operator_cookie(&pool, &user).await;
    let point = ActionPoint::PanelForm("funds".to_string());
    let actions = vec![action_decl("grant", point.clone(), true), action_decl("revoke", point, true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let spec = request_id_spec(vec![form_mode("grant", "Grant"), form_mode("revoke", "Revoke")]);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let panel = "/admin/_panel/ledger/funds?entity=player:p-1";

    let (_, raw) = portal_get(&engine, &st, &cookie, panel).await;
    let hostile = format!("_csrf=csrf&_form={}&_mode=grant&rid=forged", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &hostile).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a body posting the request id never reaches the provider");

    let (status, raw) = portal_get(&engine, &st, &cookie, panel).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    assert_request_id_drawn(&raw, &form_id);
    let body = format!("_csrf=csrf&_form={form_id}&_mode=revoke&note=hi");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].action, "revoke");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "the drawn id is the one sent");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the request id never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form`'s request id field shows the id of the instance the modal posts as,
/// which the submit sends as `request_id`, and stays out of the input.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_request_id_is_its_instance_id_and_never_its_input() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-rid");
    let cookie = operator_cookie(&pool, &user).await;
    let row = || ActionPoint::RowAction("player".to_string());
    let spec = request_id_spec(Vec::new());
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", row(), true) };
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_action/ledger/adjust?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let form_id = form_id_of(&raw);
    assert_request_id_drawn(&raw, &form_id);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].request_id.as_deref(), Some(form_id.as_str()), "the drawn id is the one sent");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the request id never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A panel form with a required change note draws it as `_reason`; a submit without one is
/// a 422 naming the note and never reaches the provider, and one with it sends the trimmed
/// note as `InvokeCall::reason`, outside the input.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_s_required_reason_is_refused_when_missing_and_sent_when_given() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![action_decl("grant", ActionPoint::PanelForm("funds".to_string()), true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let spec = reason_spec(controlplane::ReasonReq::Required);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<input name="_reason" class="input""#), "the change note is drawn: {raw}");
    assert!(raw.contains(r#"placeholder="Why? (recorded in the audit log)""#), "{raw}");
    assert!(raw.contains("Change note"), "{raw}");
    let form_id = form_id_of(&raw);
    let body = format!("_csrf=csrf&_form={form_id}&note=hi&_reason=+++");
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{raw}");
    assert!(raw.contains("a reason is required"), "the note's error is drawn: {raw}");
    assert!(ledger.invoked_actions().is_empty(), "a submit without the required note never invokes");

    let body = format!("_csrf=csrf&_form={form_id}&note=hi&_reason=+fix+typo+");
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 1, "one invoke");
    assert_eq!(calls[0].reason.as_deref(), Some("fix typo"), "the trimmed note is the call's reason");
    let want = BTreeMap::from([("note".to_string(), "hi".to_string())]);
    assert_eq!(calls[0].input, want, "the note never enters the input");

    cleanup_user(&pool, &user).await;
}

/// A panel form drawing no change note refuses a posted `_reason` as an unexpected field, and
/// the provider is never invoked.
#[tokio::test(flavor = "multi_thread")]
async fn a_panel_form_without_a_change_note_refuses_a_posted_reason() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-panel-no-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let actions = vec![action_decl("grant", ActionPoint::PanelForm("funds".to_string()), true)];
    let manifest = player_owner(module("ledger", vec![player_tab("funds", "funds")], actions, true));
    let spec = reason_spec(controlplane::ReasonReq::None);
    let ledger = Recording::new(manifest, &[("funds", answer(Primitive::Form(spec)))]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/ledger/funds?entity=player:p-1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(!raw.contains(r#"name="_reason""#), "no change note is drawn: {raw}");
    let body = format!("_csrf=csrf&_form={}&note=hi&_reason=sneaked", form_id_of(&raw));
    let (status, raw) = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/grant", &body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
    assert!(raw.contains("unexpected field"), "{raw}");
    assert!(ledger.invoked_actions().is_empty(), "a refused body never invokes");

    cleanup_user(&pool, &user).await;
}

/// A modal `Then::Form` with an optional change note draws it as `_reason`, submits without
/// one, and sends a given one as `InvokeCall::reason`.
#[tokio::test(flavor = "multi_thread")]
async fn a_modal_form_s_optional_reason_is_sent_when_given() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-modal-reason");
    let cookie = operator_cookie(&pool, &user).await;
    let spec = reason_spec(controlplane::ReasonReq::Optional);
    let row = ActionPoint::RowAction("player".to_string());
    let adjust = ActionDecl { then: Then::Form(spec), ..action_decl("adjust", row, true) };
    let ledger = Recording::new(player_owner(module("ledger", Vec::new(), vec![adjust], true)), &[]);
    let engine = Arc::new(sourced(vec![ledger.clone() as Arc<dyn controlplane::Provider>]).await);
    let open = "/admin/_action/ledger/adjust?entity=player:p-1";

    let (status, raw) = portal_get(&engine, &st, &cookie, open).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"<input name="_reason" class="input""#), "the change note is drawn: {raw}");
    assert!(!raw.contains(r#"autocomplete="off" required"#), "an optional note is not required: {raw}");
    let body = format!("_csrf=csrf&_form={}&note=hi", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let (_, raw) = portal_get(&engine, &st, &cookie, open).await;
    let body = format!("_csrf=csrf&_form={}&note=hi&_reason=player+asked", form_id_of(&raw));
    let _ = portal_post(&engine, &st, &cookie, "/admin/_action/ledger/adjust", &body).await;
    let calls = ledger.invoked.lock().unwrap().clone();
    assert_eq!(calls.len(), 2, "both submits invoke: {calls:?}");
    assert_eq!(calls[0].reason, None, "no note, no reason");
    assert_eq!(calls[1].reason.as_deref(), Some("player asked"), "the note is the call's reason");

    cleanup_user(&pool, &user).await;
}

/// `LocalFace::invoke` refuses an action on a contribution declaring `readonly` before its
/// provider runs, as it refuses one of a module that does not write, and refuses a link as
/// invalid; another action of the same module reaches the provider.
#[tokio::test]
async fn the_local_face_refuses_a_write_on_a_readonly_contribution() {
    use controlplane::ControlPlane as _;
    let saves = ContributionDecl { readonly: Some("inspection only".to_string()), ..player_tab("saves", "saves") };
    let link = controlplane::Link::Page {
        module: "storage".to_string(),
        page: "saves".to_string(),
        params: BTreeMap::new(),
    };
    let actions = vec![
        action_decl("wipe", ActionPoint::PanelTool("saves".to_string()), true),
        action_decl("kick", ActionPoint::RowAction("player".to_string()), true),
        ActionDecl { then: Then::Link(link), ..action_decl("open", ActionPoint::PanelTool("saves".to_string()), true) },
    ];
    let storage = Recording::new(module("storage", vec![saves], actions, true), &[]);
    let face = controlplane::LocalFace::new(vec![storage.clone() as Arc<dyn controlplane::Provider>]);
    let call = |action: &str| InvokeCall {
        module: "storage".to_string(),
        action: action.to_string(),
        entity: None,
        input: BTreeMap::new(),
        expected_revision: None,
        reason: None,
        operator: "ops".to_string(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let refused = face.invoke(call("wipe")).await.expect_err("a read-only contribution's action is refused");
    assert_eq!(refused.status, opsapi::Status::Forbidden, "{refused}");
    assert!(refused.to_string().contains(r#"contribution "saves""#), "{refused}");
    let invalid = face.invoke(call("open")).await.expect_err("a link has no invoke");
    assert_eq!(invalid.status, opsapi::Status::Invalid, "{invalid}");
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 0);
    let _ = face.invoke(call("kick")).await;
    let off = "an action off the read-only contribution reaches the provider";
    assert_eq!(storage.invokes.load(Ordering::SeqCst), 1, "{off}");
}

/// A search hit opens its one destination: an entity hit the entity's page, a page hit the
/// module page with its params.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_hit_opens_its_entity_or_its_page() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-search-link");
    let cookie = operator_cookie(&pool, &user).await;
    let decl = SearchDecl {
        kind: "player".to_string(),
        label: "Players".to_string(),
        icon: "user".to_string(),
        deadline_ms: 0,
    };
    let manifest = Manifest { search: vec![decl], ..module("players", Vec::new(), Vec::new(), false) };
    let recording = Recording::new(manifest, &[]);
    let hit = |title: &str, link: Link| SearchHit { link, title: title.to_string(), subtitle: String::new(), badge: None };
    let params = BTreeMap::from([("state".to_string(), "open".to_string())]);
    recording.hits(vec![
        hit("Anna", Link::Entity(EntityRef { kind: "player".to_string(), id: "p-1".to_string() })),
        hit("Open tickets", Link::Page { module: "support".to_string(), page: "queue".to_string(), params }),
    ]);
    let engine = Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_search?q=ann").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains(r#"href="&#x2f;admin&#x2f;e&#x2f;player&#x2f;p-1""#), "the entity hit opens the entity: {raw}");
    let page = r#"href="&#x2f;admin&#x2f;p&#x2f;support&#x2f;queue?state=open""#;
    assert!(raw.contains(page), "the page hit opens the page: {raw}");
    assert_eq!(raw.matches(r#"<a class="palette-item"#).count(), 2, "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A Select filter's current value outside its declared options (a stale bookmark) is drawn
/// as a selected option of its own, so the select does not read "all" over a filtered table.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_filter_draws_an_undeclared_current_value_selected() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-select-undeclared");
    let cookie = operator_cookie(&pool, &user).await;
    let engine = region_select_engine().await;

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=apac").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = r#"<option value="">Region: all</option><option>eu</option><option>us</option><option selected>apac</option>"#;
    assert!(raw.contains(drawn), "the undeclared current value is the one selected option: {raw}");
    assert!(!raw.contains("<option selected>eu") && !raw.contains("<option selected>us"), "{raw}");

    cleanup_user(&pool, &user).await;
}

/// An empty Select filter value (its "all" option) narrows nothing, so the select draws its
/// "all" placeholder with no option selected and no extra option.
#[tokio::test(flavor = "multi_thread")]
async fn a_select_filter_reads_empty_as_no_filter() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-select-empty");
    let cookie = operator_cookie(&pool, &user).await;
    let engine = region_select_engine().await;

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let drawn = r#"<option value="">Region: all</option><option>eu</option><option>us</option></select>"#;
    assert!(raw.contains(drawn), "an empty value draws the declared options only, none selected: {raw}");

    cleanup_user(&pool, &user).await;
}

/// A Text filter draws an input named by its key, holding the current value, in a form that
/// submits to the panel URL without that key or the cursor and with the other keys. An empty
/// table keeps the input, so a filter that matched nothing can be changed or cleared.
#[tokio::test(flavor = "multi_thread")]
async fn a_text_filter_draws_an_input_bound_to_the_panel_url() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-text-filter");
    let cookie = operator_cookie(&pool, &user).await;
    let form = r#"<form class="input-icon" hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;list?region=eu" hx-target="closest .slot" hx-swap="outerHTML">"#;
    let input = |value: &str| {
        format!(r#"<input class="input" name="owner" style="width:160px" placeholder="Owner" aria-label="Owner" value="{value}">"#)
    };

    for (rows, state) in [(vec![table_row(None, "Anna")], "ok"), (Vec::new(), "empty")] {
        let engine = owner_text_engine(players_table(rows)).await;
        let uri = "/admin/_panel/support/list?region=eu&owner=anna&cursor=c";
        let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        assert!(raw.contains(&format!(r#"data-state="{state}""#)), "{state}: {raw}");
        assert!(raw.contains(form), "{state}: the form submits to the panel URL minus owner and cursor: {raw}");
        assert!(raw.contains(&input("anna")), "{state}: the input holds the current value: {raw}");
        assert!(!raw.contains("filter-chip\">Owner"), "{state}: no inert chip: {raw}");
        let narrowed = raw.contains("No matching rows");
        assert_eq!(narrowed, state == "empty", "{state}: an empty filtered table says so: {raw}");

        let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=eu&owner=").await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        assert!(raw.contains(form) && raw.contains(&input("")), "{state}: an empty value is no filter: {raw}");
    }

    cleanup_user(&pool, &user).await;
}

/// A page passes to its panels, and the panel route to its provider, only the URL keys a
/// page placing the contribution declares in `PageDecl::params`; an undeclared key is
/// dropped while the portal's own keys keep their typed fields. An empty or `any` value of a
/// declared key narrows nothing, so it reaches neither the provider nor the panel's URLs.
#[tokio::test(flavor = "multi_thread")]
async fn only_declared_page_params_reach_the_panel_query() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-page-params");
    let cookie = operator_cookie(&pool, &user).await;
    let page = controlplane::PageDecl {
        id: "queue".to_string(),
        title: "Queue".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: controlplane::Layout::Stack(vec!["list".to_string()]),
        params: vec!["region".to_string(), "tier".to_string()],
    };
    let ops = controlplane::PageDecl {
        id: "ops".to_string(),
        title: "Ops".to_string(),
        subtitle: String::new(),
        head_actions: Vec::new(),
        tiles: vec!["load".to_string()],
        layout: controlplane::Layout::Stack(Vec::new()),
        params: vec!["shard".to_string()],
    };
    let list = contribution("list", Point::Page("queue".to_string()), Role::Viewer);
    let load = contribution("load", Point::DashboardTile, Role::Viewer);
    let manifest = Manifest { pages: vec![page, ops], ..module("support", vec![list, load], Vec::new(), false) };
    let mut table = players_table(vec![table_row(None, "Anna")]);
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Select(vec!["eu".to_string(), "us".to_string()]);
        let tier = controlplane::FilterKind::Enum(vec!["gold".to_string()]);
        t.filters = vec![
            controlplane::FilterDef { key: "region".to_string(), label: "Region".to_string(), kind },
            controlplane::FilterDef { key: "tier".to_string(), label: "Tier".to_string(), kind: tier },
        ];
    }
    let tiles = Primitive::KpiTiles(vec![kpi_tile(vec![1.0], None)]);
    let recording = Recording::new(manifest, &[("list", answer(table)), ("load", answer(tiles))]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) =
        portal_get(&engine, &st, &cookie, "/admin/p/support/queue?region=eu&undeclared=x&q=ann").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(raw.contains("region=eu"), "the declared key reaches the page's slots: {raw}");
    assert!(raw.contains("q=ann"), "the search key reaches the page's slots: {raw}");
    assert!(!raw.contains("undeclared"), "an undeclared key reaches no slot: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/p/support/queue?shard=s1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let list_slot = r#"hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;list""#;
    assert!(raw.contains(list_slot), "the list slot carries no other page's key: {raw}");
    assert!(!raw.contains("shard"), "another page's key reaches no slot of this page: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/p/support/ops?shard=s1&region=eu").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let tile_slot = r#"hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;load?shard=s1""#;
    assert!(raw.contains(tile_slot), "a tile slot gets its page's keys: {raw}");
    assert!(!raw.contains("region"), "a tile slot gets no other page's keys: {raw}");

    let uri = "/admin/_panel/support/list?region=eu&tier=&undeclared=x&shard=s1&q=ann&state=open&cursor=c&before=b";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the panel reaches its provider");
    let declared = BTreeMap::from([("region".to_string(), "eu".to_string())]);
    assert_eq!(req.params, declared, "only the declared keys with a narrowing value reach PanelQuery.params");
    assert_eq!(req.search.as_deref(), Some("ann"));
    assert_eq!(req.queue_state.as_deref(), Some("open"));
    assert_eq!(req.cursor.as_deref(), Some("c"));
    assert_eq!(req.before.as_deref(), Some("b"));
    assert!(!raw.contains("undeclared"), "an undeclared key stays out of the panel's URLs: {raw}");
    assert!(!raw.contains("tier="), "an empty value stays out of the panel's URLs: {raw}");
    assert!(raw.contains(r#"<select class="select""#), "a Select filter draws a select: {raw}");
    assert!(raw.contains("<option selected>eu</option><option>us</option>"), "{raw}");
    assert!(raw.contains("Tier: <b>any</b>"), "a blank filter value narrows nothing: {raw}");
    assert!(raw.contains("q=ann") && raw.contains("state=open"), "the panel's own links keep its typed keys: {raw}");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=any&tier=any").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the panel reaches its provider");
    let any = BTreeMap::from([("region".to_string(), "any".to_string()), ("tier".to_string(), "any".to_string())]);
    assert_eq!(req.params, any, "\"any\" is a real value and reaches the provider");
    assert!(raw.contains("region=any") && raw.contains("tier=any"), "an any value stays in the panel's URLs: {raw}");
    assert!(raw.contains("<option>eu</option><option>us</option><option selected>any</option>"), "any is the selected option: {raw}");
    assert!(raw.contains("Tier: <b>any</b>"), "the chip shows the any value: {raw}");

    let uri = "/admin/_panel/support/load?shard=s1&region=eu&range=7d";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tile reaches its provider");
    assert_eq!(req.contribution, "load");
    let shard = BTreeMap::from([("shard".to_string(), "s1".to_string())]);
    assert_eq!(req.params, shard, "a tile gets its own page's keys and not another page's");
    assert_eq!(req.range, Some(controlplane::TimeRange::D7), "the range reaches the typed field");

    cleanup_user(&pool, &user).await;
}

/// An entity tab sits on no page, so the keys its `Point::EntityTab::params` declare are the
/// only ones its panel route forwards; another tab's declared key does not reach it.
#[tokio::test(flavor = "multi_thread")]
async fn only_an_entity_tabs_declared_params_reach_its_panel_query() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-params");
    let cookie = operator_cookie(&pool, &user).await;
    let tab = |id: &str, params: &[&str]| {
        let (kind, tab, tab_label) = ("player".to_string(), id.to_string(), id.to_string());
        let params = params.iter().map(|k| k.to_string()).collect();
        contribution(id, Point::EntityTab { kind, tab, tab_label, columns: 1, params }, Role::Viewer)
    };
    let contributions = vec![tab("items", &["owner"]), tab("plain", &[])];
    let manifest = module("inventory", contributions, Vec::new(), false);
    let table = || answer(players_table(vec![table_row(None, "Anna")]));
    let recording = Recording::new(manifest, &[("items", table()), ("plain", table())]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let uri = "/admin/_panel/inventory/items?entity=player%3Ap1&owner=c1&type=sword&q=ann";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "items");
    let owner = BTreeMap::from([("owner".to_string(), "c1".to_string())]);
    assert_eq!(req.params, owner, "the tab's declared key reaches PanelQuery.params, an undeclared one does not");
    assert_eq!(req.search.as_deref(), Some("ann"), "the typed keys keep their fields");
    assert!(!raw.contains("sword"), "an undeclared key stays out of the panel's URLs: {raw}");

    let uri = "/admin/_panel/inventory/plain?entity=player%3Ap1&owner=c1";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "plain");
    assert!(req.params.is_empty(), "another tab's declared key does not reach this tab: {:?}", req.params);

    cleanup_user(&pool, &user).await;
}

/// A `Link::EntityTab` URL's params reach the selected tab's panel URL when the tab declares
/// them, and that URL's panel gets them as `PanelQuery.params`; an undeclared key, and another
/// tab's declared key, reach no panel URL.
#[tokio::test(flavor = "multi_thread")]
async fn an_entity_pages_query_reaches_the_selected_tabs_panel_through_its_declared_params() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-tab-link");
    let cookie = operator_cookie(&pool, &user).await;
    let tab = |id: &str, params: &[&str]| {
        let (kind, tab, tab_label) = ("player".to_string(), id.to_string(), id.to_string());
        let params = params.iter().map(|k| k.to_string()).collect();
        contribution(id, Point::EntityTab { kind, tab, tab_label, columns: 1, params }, Role::Viewer)
    };
    let kind = EntityKindDecl { kind: "player".to_string(), label: "Player".to_string(), icon: String::new() };
    let manifest = Manifest {
        entity_kinds: vec![kind],
        ..module("players", vec![tab("items", &["owner"]), tab("notes", &["note"])], Vec::new(), false)
    };
    let table = || answer(players_table(vec![table_row(None, "Anna")]));
    let recording = Recording::new(manifest, &[("items", table()), ("notes", table())]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let mut params = BTreeMap::from([("owner".to_string(), "c1".to_string())]);
    params.insert("type".to_string(), "sword".to_string());
    params.insert("note".to_string(), "nzq".to_string());
    let entity = EntityRef { kind: "player".to_string(), id: "p-1".to_string() };
    let link = controlplane::Link::EntityTab { entity, tab: "items".to_string(), params };
    let uri = crate::render::link_url(&link);
    assert_eq!(uri, "/admin/e/player/p-1?tab=items&note=nzq&owner=c1&type=sword");
    let (status, raw) = portal_get(&engine, &st, &cookie, &uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let panel = "&#x2f;admin&#x2f;_panel&#x2f;players&#x2f;items?entity=player%3Ap-1&amp;owner=c1";
    assert!(raw.contains(panel), "the tab's declared key reaches its panel URL: {raw}");
    assert!(!raw.contains("sword") && !raw.contains("nzq"), "an undeclared key reaches no panel URL: {raw}");

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/players/items?entity=player%3Ap-1&owner=c1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "items");
    assert_eq!(req.params, BTreeMap::from([("owner".to_string(), "c1".to_string())]));

    cleanup_user(&pool, &user).await;
}
