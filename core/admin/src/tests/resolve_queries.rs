use super::super::*;
use super::support::*;

/// A search hit opens its one destination: an entity hit the entity's page, a page hit the
/// module page with its params.
#[tokio::test(flavor = "multi_thread")]
async fn a_search_hit_opens_its_entity_or_its_page() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-search-link");
    let cookie = operator_cookie(&pool, &user).await;
    let decl = SearchDecl {
        kind: "user".to_string(),
        label: "Users".to_string(),
        icon: "user".to_string(),
        deadline_ms: 0,
    };
    let manifest = Manifest {
        search: vec![decl],
        ..module("users", Vec::new(), Vec::new(), false)
    };
    let recording = Recording::new(manifest, &[]);
    let hit = |title: &str, link: Link| SearchHit {
        link,
        title: title.to_string(),
        subtitle: String::new(),
        badge: None,
    };
    let params = BTreeMap::from([("state".to_string(), "open".to_string())]);
    recording.hits(vec![
        hit(
            "Anna",
            Link::Entity(EntityRef {
                kind: "user".to_string(),
                id: "p-1".to_string(),
            }),
        ),
        hit(
            "Open tickets",
            Link::Page {
                module: "support".to_string(),
                page: "queue".to_string(),
                params,
            },
        ),
    ]);
    let engine = Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_search?q=ann").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.contains(r#"href="&#x2f;admin&#x2f;e&#x2f;user&#x2f;p-1""#),
        "the entity hit opens the entity: {raw}"
    );
    let page = r#"href="&#x2f;admin&#x2f;p&#x2f;support&#x2f;queue?state=open""#;
    assert!(raw.contains(page), "the page hit opens the page: {raw}");
    assert_eq!(raw.matches(r#"<a class="palette-item"#).count(), 2, "{raw}");

    cleanup_user(&pool, &user).await;
}

/// `pick=1` answers the hits that open an entity of the asked kind as JSON `{id, label,
/// detail}`, once per id; page hits and other kinds are dropped. A kind no source declares
/// is not searchable, and a pick without a kind is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_pick_search_answers_the_entities_of_its_kind() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, st) = wired(&pool, false, true).await;
    let user = uniq("t-search-pick");
    let cookie = operator_cookie(&pool, &user).await;
    let decl = SearchDecl {
        kind: "user".to_string(),
        label: "Users".to_string(),
        icon: "user".to_string(),
        deadline_ms: 0,
    };
    let manifest = Manifest {
        search: vec![decl],
        ..module("users", Vec::new(), Vec::new(), false)
    };
    let recording = Recording::new(manifest, &[]);
    let entity = |kind: &str, id: &str| EntityRef {
        kind: kind.to_string(),
        id: id.to_string(),
    };
    let hit = |title: &str, subtitle: &str, link: Link| SearchHit {
        link,
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        badge: None,
    };
    recording.hits(vec![
        hit("Anna#1001", "p-1", Link::Entity(entity("user", "p-1"))),
        hit(
            "Open tickets",
            "",
            Link::Page {
                module: "support".to_string(),
                page: "queue".to_string(),
                params: BTreeMap::new(),
            },
        ),
        hit("Sword", "", Link::Entity(entity("item", "i-1"))),
        hit(
            "Anna again",
            "",
            Link::EntityTab {
                entity: entity("user", "p-1"),
                tab: "t".to_string(),
                params: BTreeMap::new(),
            },
        ),
        hit(
            "Bob#2002",
            "p-2",
            Link::EntityTab {
                entity: entity("user", "p-2"),
                tab: "t".to_string(),
                params: BTreeMap::new(),
            },
        ),
    ]);
    let engine = Arc::new(sourced(vec![recording as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_search?pick=1&kind=user&q=a").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let picks: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{e}: {raw}"));
    let expected = serde_json::json!({
        "searchable": true,
        "hits": [
            {"id": "p-1", "label": "Anna#1001", "detail": "p-1"},
            {"id": "p-2", "label": "Bob#2002", "detail": "p-2"},
        ],
        "errors": [],
    });
    assert_eq!(picks, expected);

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_search?pick=1&kind=repository&q=a").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let none: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("{e}: {raw}"));
    assert_eq!(none, serde_json::json!({"searchable": false, "hits": [], "errors": []}));

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_search?pick=1&q=a").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");

    cleanup_user(&pool, &user).await;
}

/// A Ref field carries its kind's pick URL; other fields carry none.
#[test]
fn a_ref_field_carries_its_pick_url() {
    use controlplane::{Field, FieldKind, FormSpec};
    let field = |key: &str, kind: FieldKind| Field {
        key: key.to_string(),
        label: key.to_string(),
        kind,
        required: false,
        readonly: false,
        default: None,
        placeholder: None,
        help: None,
        mono: false,
    };
    let spec = FormSpec {
        fields: vec![
            field("owner", FieldKind::Ref("lore repo".to_string())),
            field("name", FieldKind::String),
        ],
        hidden: BTreeMap::new(),
        submit_label: "Add".to_string(),
        note: None,
        revision: None,
        title: None,
        modes: Vec::new(),
        reason: controlplane::ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    };
    let view = crate::render::form(&spec, None, None, &BTreeMap::new());
    assert_eq!(view.fields[0].ref_search, "/admin/_search?pick=1&kind=lore%20repo");
    assert_eq!(view.fields[1].ref_search, "");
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
    let drawn =
        r#"<option value="">Region: all</option><option>eu</option><option>us</option><option selected>apac</option>"#;
    assert!(
        raw.contains(drawn),
        "the undeclared current value is the one selected option: {raw}"
    );
    assert!(
        !raw.contains("<option selected>eu") && !raw.contains("<option selected>us"),
        "{raw}"
    );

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
    assert!(
        raw.contains(drawn),
        "an empty value draws the declared options only, none selected: {raw}"
    );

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
        format!(
            r#"<input class="input" name="owner" style="width:160px" placeholder="Owner" aria-label="Owner" value="{value}">"#
        )
    };

    for (rows, state) in [(vec![table_row(None, "Anna")], "ok"), (Vec::new(), "empty")] {
        let engine = owner_text_engine(users_table(rows)).await;
        let uri = "/admin/_panel/support/list?region=eu&owner=anna&cursor=c";
        let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        assert!(raw.contains(&format!(r#"data-state="{state}""#)), "{state}: {raw}");
        assert!(
            raw.contains(form),
            "{state}: the form submits to the panel URL minus owner and cursor: {raw}"
        );
        assert!(
            raw.contains(&input("anna")),
            "{state}: the input holds the current value: {raw}"
        );
        assert!(!raw.contains("filter-chip\">Owner"), "{state}: no inert chip: {raw}");
        let narrowed = raw.contains("No matching rows");
        assert_eq!(
            narrowed,
            state == "empty",
            "{state}: an empty filtered table says so: {raw}"
        );

        let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=eu&owner=").await;
        assert_eq!(status, StatusCode::OK, "{raw}");
        assert!(
            raw.contains(form) && raw.contains(&input("")),
            "{state}: an empty value is no filter: {raw}"
        );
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
    let manifest = Manifest {
        pages: vec![page, ops],
        ..module("support", vec![list, load], Vec::new(), false)
    };
    let mut table = users_table(vec![table_row(None, "Anna")]);
    if let Primitive::DataTable(t) = &mut table {
        let kind = controlplane::FilterKind::Select(vec!["eu".to_string(), "us".to_string()]);
        let tier = controlplane::FilterKind::Enum(vec!["gold".to_string()]);
        t.filters = vec![
            controlplane::FilterDef {
                key: "region".to_string(),
                label: "Region".to_string(),
                kind,
            },
            controlplane::FilterDef {
                key: "tier".to_string(),
                label: "Tier".to_string(),
                kind: tier,
            },
        ];
    }
    let tiles = Primitive::KpiTiles(vec![kpi_tile(vec![1.0], None)]);
    let recording = Recording::new(manifest, &[("list", answer(table)), ("load", answer(tiles))]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let (status, raw) = portal_get(
        &engine,
        &st,
        &cookie,
        "/admin/p/support/queue?region=eu&undeclared=x&q=ann",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    assert!(
        raw.contains("region=eu"),
        "the declared key reaches the page's slots: {raw}"
    );
    assert!(raw.contains("q=ann"), "the search key reaches the page's slots: {raw}");
    assert!(!raw.contains("undeclared"), "an undeclared key reaches no slot: {raw}");
    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/p/support/queue?shard=s1").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let list_slot = r#"hx-get="&#x2f;admin&#x2f;_panel&#x2f;support&#x2f;list""#;
    assert!(
        raw.contains(list_slot),
        "the list slot carries no other page's key: {raw}"
    );
    assert!(
        !raw.contains("shard"),
        "another page's key reaches no slot of this page: {raw}"
    );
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
    assert_eq!(
        req.params, declared,
        "only the declared keys with a narrowing value reach PanelQuery.params"
    );
    assert_eq!(req.search.as_deref(), Some("ann"));
    assert_eq!(req.queue_state.as_deref(), Some("open"));
    assert_eq!(req.cursor.as_deref(), Some("c"));
    assert_eq!(req.before.as_deref(), Some("b"));
    assert!(
        !raw.contains("undeclared"),
        "an undeclared key stays out of the panel's URLs: {raw}"
    );
    assert!(
        !raw.contains("tier="),
        "an empty value stays out of the panel's URLs: {raw}"
    );
    assert!(
        raw.contains(r#"<select class="select""#),
        "a Select filter draws a select: {raw}"
    );
    assert!(raw.contains("<option selected>eu</option><option>us</option>"), "{raw}");
    assert!(
        raw.contains("Tier: <b>any</b>"),
        "a blank filter value narrows nothing: {raw}"
    );
    assert!(
        raw.contains("q=ann") && raw.contains("state=open"),
        "the panel's own links keep its typed keys: {raw}"
    );

    let (status, raw) = portal_get(&engine, &st, &cookie, "/admin/_panel/support/list?region=any&tier=any").await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the panel reaches its provider");
    let any = BTreeMap::from([
        ("region".to_string(), "any".to_string()),
        ("tier".to_string(), "any".to_string()),
    ]);
    assert_eq!(req.params, any, "\"any\" is a real value and reaches the provider");
    assert!(
        raw.contains("region=any") && raw.contains("tier=any"),
        "an any value stays in the panel's URLs: {raw}"
    );
    assert!(
        raw.contains("<option>eu</option><option>us</option><option selected>any</option>"),
        "any is the selected option: {raw}"
    );
    assert!(raw.contains("Tier: <b>any</b>"), "the chip shows the any value: {raw}");

    let uri = "/admin/_panel/support/load?shard=s1&region=eu&range=7d";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tile reaches its provider");
    assert_eq!(req.contribution, "load");
    let shard = BTreeMap::from([("shard".to_string(), "s1".to_string())]);
    assert_eq!(
        req.params, shard,
        "a tile gets its own page's keys and not another page's"
    );
    assert_eq!(
        req.range,
        Some(controlplane::TimeRange::D7),
        "the range reaches the typed field"
    );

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
        let (kind, tab, tab_label) = ("user".to_string(), id.to_string(), id.to_string());
        let params = params.iter().map(|k| k.to_string()).collect();
        contribution(
            id,
            Point::EntityTab {
                kind,
                tab,
                tab_label,
                columns: 1,
                params,
            },
            Role::Viewer,
        )
    };
    let contributions = vec![tab("items", &["owner"]), tab("plain", &[])];
    let manifest = module("inventory", contributions, Vec::new(), false);
    let table = || answer(users_table(vec![table_row(None, "Anna")]));
    let recording = Recording::new(manifest, &[("items", table()), ("plain", table())]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let uri = "/admin/_panel/inventory/items?entity=user%3Ap1&owner=c1&type=sword&q=ann";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "items");
    let owner = BTreeMap::from([("owner".to_string(), "c1".to_string())]);
    assert_eq!(
        req.params, owner,
        "the tab's declared key reaches PanelQuery.params, an undeclared one does not"
    );
    assert_eq!(req.search.as_deref(), Some("ann"), "the typed keys keep their fields");
    assert!(
        !raw.contains("sword"),
        "an undeclared key stays out of the panel's URLs: {raw}"
    );

    let uri = "/admin/_panel/inventory/plain?entity=user%3Ap1&owner=c1";
    let (status, raw) = portal_get(&engine, &st, &cookie, uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "plain");
    assert!(
        req.params.is_empty(),
        "another tab's declared key does not reach this tab: {:?}",
        req.params
    );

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
        let (kind, tab, tab_label) = ("user".to_string(), id.to_string(), id.to_string());
        let params = params.iter().map(|k| k.to_string()).collect();
        contribution(
            id,
            Point::EntityTab {
                kind,
                tab,
                tab_label,
                columns: 1,
                params,
            },
            Role::Viewer,
        )
    };
    let kind = EntityKindDecl {
        kind: "user".to_string(),
        label: "User".to_string(),
        icon: String::new(),
    };
    let manifest = Manifest {
        entity_kinds: vec![kind],
        ..module(
            "users",
            vec![tab("items", &["owner"]), tab("notes", &["note"])],
            Vec::new(),
            false,
        )
    };
    let table = || answer(users_table(vec![table_row(None, "Anna")]));
    let recording = Recording::new(manifest, &[("items", table()), ("notes", table())]);
    let engine = Arc::new(sourced(vec![recording.clone() as Arc<dyn controlplane::Provider>]).await);

    let mut params = BTreeMap::from([("owner".to_string(), "c1".to_string())]);
    params.insert("type".to_string(), "sword".to_string());
    params.insert("note".to_string(), "nzq".to_string());
    let entity = EntityRef {
        kind: "user".to_string(),
        id: "p-1".to_string(),
    };
    let link = controlplane::Link::EntityTab {
        entity,
        tab: "items".to_string(),
        params,
    };
    let uri = crate::render::link_url(&link);
    assert_eq!(uri, "/admin/e/user/p-1?tab=items&note=nzq&owner=c1&type=sword");
    let (status, raw) = portal_get(&engine, &st, &cookie, &uri).await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let panel = "&#x2f;admin&#x2f;_panel&#x2f;users&#x2f;items?entity=user%3Ap-1&amp;owner=c1";
    assert!(
        raw.contains(panel),
        "the tab's declared key reaches its panel URL: {raw}"
    );
    assert!(
        !raw.contains("sword") && !raw.contains("nzq"),
        "an undeclared key reaches no panel URL: {raw}"
    );

    let (status, raw) = portal_get(
        &engine,
        &st,
        &cookie,
        "/admin/_panel/users/items?entity=user%3Ap-1&owner=c1",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{raw}");
    let calls = recording.calls();
    let req = calls.last().expect("the tab panel reaches its provider");
    assert_eq!(req.contribution, "items");
    assert_eq!(req.params, BTreeMap::from([("owner".to_string(), "c1".to_string())]));

    cleanup_user(&pool, &user).await;
}
