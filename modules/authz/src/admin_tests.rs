//! The authz admin page against its manifest and a real pool.

use std::collections::BTreeMap;

use async_trait::async_trait;
use authzapi::{AuthzCatalog, AuthzWrite, CREATOR_ROLE, UNKNOWN_KIND};
use controlplane::{order, CellKind, DataTable, EntityRef, Layout, PanelQuery, Point, Primitive, Provider};
use lifecycle::{Context, Module};
use opsapi::Status;
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::service::{MALFORMED_CURSOR, ROLE_IN_USE, ROW_CHANGED};
use crate::tests::PURGE_LOCK;
use crate::Authz;

const OWNER: &str = "owner-admin";

/// The accounts `Directory` stand-in: every id names a player, and the handle
/// `player#<id>` names the player `<id>`; any other handle names none.
struct Handles;

#[async_trait]
impl accountsapi::Directory for Handles {
    async fn players_by_id(&self, ids: Vec<String>) -> Result<Vec<accountsapi::PlayerSummary>, Error> {
        Ok(ids.into_iter().map(|player_id| accountsapi::PlayerSummary { player_id, ..Default::default() }).collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<accountsapi::PlayerSummary>, Error> {
        Ok(handle
            .strip_prefix("player#")
            .map(|id| accountsapi::PlayerSummary { player_id: id.to_string(), ..Default::default() }))
    }
}

fn handle(player: &str) -> String {
    format!("player#{player}")
}

/// Registers and migrates `Authz` on `pool` with the [`Handles`] directory, as `init` would
/// resolve it.
async fn wired(pool: &PgPool) -> (Context, Arc<Service>) {
    let ctx = Context::with_db(pool.clone());
    let module = Authz::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    let svc = module.svc();
    svc.directory
        .set(Arc::new(Handles) as Arc<dyn accountsapi::Directory>)
        .unwrap_or_else(|_| panic!("directory OnceLock set once"));
    (ctx, svc)
}

/// `n` player ids, by id.
async fn players(pool: &PgPool, n: i32) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT id FROM (SELECT gen_random_uuid()::text AS id FROM generate_series(1, $1)) p ORDER BY id COLLATE \"C\"",
    )
        .bind(n)
        .fetch_all(pool)
        .await
        .unwrap()
}

fn user(id: &str) -> Principal {
    Principal { kind: PrincipalKind::User, id: id.to_string() }
}

async fn unique_kind(pool: &PgPool) -> String {
    let suffix: String =
        sqlx::query_scalar("SELECT substr(md5(random()::text), 1, 12)").fetch_one(pool).await.unwrap();
    format!("t-admin-{suffix}")
}

async fn cleanup(pool: &PgPool, kind: &str) {
    for table in ["grants", "global_roles", "kinds", "roles"] {
        let _ = sqlx::query(&format!("DELETE FROM authz.{table} WHERE kind = $1")).bind(kind).execute(pool).await;
    }
}

fn query(contribution: &str, entity: Option<EntityRef>) -> PanelQuery {
    PanelQuery {
        module: MODULE.to_string(),
        contribution: contribution.to_string(),
        entity,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

fn tab_query(contribution: &str, kind: &str, params: &[(&str, &str)], cursor: Option<String>) -> PanelQuery {
    PanelQuery {
        cursor,
        params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        ..query(contribution, Some(kind_ref(kind)))
    }
}

fn kind_ref(kind: &str) -> EntityRef {
    EntityRef { kind: KIND.to_string(), id: kind.to_string() }
}

fn table(body: PanelBody) -> DataTable {
    match body.primitive {
        Primitive::DataTable(t) => t,
        other => panic!("expected a data table, got {other:?}"),
    }
}

#[test]
fn the_manifest_declares_the_nav_page_kind_header_tabs_and_writes() {
    let m = manifest();
    assert_eq!(m.module, "authz");
    assert_eq!(m.entries.len(), 1);
    let nav = &m.entries[0];
    assert_eq!(
        (nav.section.as_str(), nav.page.as_str(), nav.order, nav.counter.as_deref()),
        ("platform", PAGE, order::platform_nav::AUTHZ, None)
    );
    assert_eq!(m.pages.len(), 1);
    assert_eq!(m.pages[0].id, PAGE);
    assert_eq!(m.pages[0].layout, Layout::Stack(vec![KINDS.to_string()]));
    assert_eq!(m.entity_kinds.len(), 1);
    assert_eq!(m.entity_kinds[0].kind, "authzkind");
    let points: Vec<(&str, &Point)> = m.contributions.iter().map(|c| (c.id.as_str(), &c.point)).collect();
    assert_eq!(
        points,
        vec![
            (KINDS, &Point::Page(PAGE.to_string())),
            (HEADER, &Point::EntityHeader(KIND.to_string())),
            (ROLES, &tab("roles", "Roles", &[])),
            (GLOBAL, &tab("global", "Global", &[])),
            (GRANTS, &tab("grants", "Grants", &[PARAM_RESOURCE, PARAM_PLAYER])),
            (EFFECTIVE, &tab("effective", "Effective", &[PARAM_PLAYER, PARAM_RESOURCE])),
        ]
    );
    let tabs: Vec<(&str, i32)> = m
        .contributions
        .iter()
        .filter_map(|c| match &c.point {
            Point::EntityTab { kind, tab, columns, .. } if kind == KIND => {
                assert_eq!(*columns, 1, "{tab}");
                Some((tab.as_str(), c.order))
            }
            _ => None,
        })
        .collect();
    assert_eq!(tabs, vec![("roles", 10), ("global", 20), ("grants", 30), ("effective", 40)]);
    let actions: Vec<(&str, &ActionPoint, bool)> =
        m.actions.iter().map(|a| (a.id.as_str(), &a.point, a.when_empty)).collect();
    let (tool, on_row) = (|c: &str| ActionPoint::PanelTool(c.to_string()), |c: &str| ActionPoint::TableRow(c.to_string()));
    assert_eq!(
        actions,
        vec![
            (ROLE_CREATE, &tool(ROLES), true),
            (CREATOR_SET, &tool(ROLES), false),
            (ROLE_EDIT, &on_row(ROLES), false),
            (ROLE_DELETE, &on_row(ROLES), false),
            (GLOBAL_SET, &tool(GLOBAL), true),
            (GLOBAL_CHANGE, &on_row(GLOBAL), false),
            (GLOBAL_CLEAR, &on_row(GLOBAL), false),
            (GRANT_SET, &tool(GRANTS), true),
            (GRANT_REVOKE, &on_row(GRANTS), false),
        ]
    );
    assert!(m.actions.iter().all(|a| a.prepare && a.implemented && a.min_role == Role::Operator));
    let danger: Vec<&str> = m.actions.iter().filter(|a| a.danger).map(|a| a.id.as_str()).collect();
    assert_eq!(danger, vec![ROLE_DELETE, GLOBAL_CLEAR, GRANT_REVOKE]);
    assert!(m.search.is_empty());
    assert!(m.writes);
}

#[test]
fn no_declared_kind_is_the_empty_state() {
    let body = kinds_body(&[]);
    assert_eq!(
        body.primitive,
        Primitive::Empty { title: NO_KINDS.to_string(), detail: NO_KINDS_DETAIL.to_string() }
    );
    assert_eq!(body.meta, None);
}

#[tokio::test]
async fn the_kinds_panel_lists_a_declared_kind_with_its_counts() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into(), "write".into(), "delete".into()])
        .await
        .unwrap();
    svc.create_role(&kind, "editor", vec!["read".into(), "write".into()]).await.unwrap();
    let admin = AuthzAdmin::new(svc.clone());

    let body = admin.panel(query(KINDS, None)).await.unwrap();
    let meta = body.meta.clone();
    let table = table(body);
    assert_eq!(meta, Some(table.rows.len().to_string()));
    let row = table
        .rows
        .iter()
        .find(|r| r.entity.as_ref() == Some(&kind_ref(&kind)))
        .expect("the declared kind has a row carrying its entity");
    let cells: Vec<(&CellKind, &str)> = row.cells.iter().map(|c| (&c.kind, c.value.as_str())).collect();
    assert_eq!(
        cells,
        vec![
            (&CellKind::Strong, kind.as_str()),
            (&CellKind::Mono, OWNER),
            (&CellKind::Number, "3"),
            (&CellKind::Mono, CREATOR_ROLE),
            (&CellKind::Number, "2"),
        ]
    );
    assert_eq!(table.columns.len(), row.cells.len());
    cleanup(&pool, &kind).await;
}

#[tokio::test]
async fn the_header_shows_the_declared_kind() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into(), "write".into()]).await.unwrap();
    let admin = AuthzAdmin::new(svc);

    let body = admin.panel(query(HEADER, Some(kind_ref(&kind)))).await.unwrap();
    let Primitive::EntityHeader(h) = body.primitive else {
        panic!("expected an entity header");
    };
    assert_eq!(h.title, kind);
    assert_eq!(h.subtitle, format!("Owned by {OWNER} · creator role {CREATOR_ROLE} · revision 1"));
    let badges: Vec<(&CellKind, &str)> = h.badges.iter().map(|c| (&c.kind, c.value.as_str())).collect();
    assert_eq!(badges, vec![(&CellKind::Label, "read"), (&CellKind::Label, "write")]);
    cleanup(&pool, &kind).await;
}

#[tokio::test]
async fn the_header_refuses_an_unknown_or_foreign_entity() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let undeclared = unique_kind(&pool).await;
    let admin = AuthzAdmin::new(svc);

    let foreign = EntityRef { kind: "player".to_string(), id: undeclared.clone() };
    for contribution in [HEADER, ROLES, GLOBAL, GRANTS, EFFECTIVE] {
        let e = admin.panel(query(contribution, Some(kind_ref(&undeclared)))).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, UNKNOWN_KIND), "{contribution}");
        for entity in [None, Some(foreign.clone()), Some(kind_ref("Not A Name"))] {
            let e = admin.panel(query(contribution, entity)).await.unwrap_err();
            assert_eq!(e.status, Status::Invalid, "{contribution}: {}", e.msg);
        }
    }
}

fn cells(row: &Row) -> Vec<(&CellKind, &str)> {
    row.cells.iter().map(|c| (&c.kind, c.value.as_str())).collect()
}

fn empty_state(body: PanelBody) -> (String, String) {
    match body.primitive {
        Primitive::Empty { title, detail } => (title, detail),
        other => panic!("expected the empty state, got {other:?}"),
    }
}

/// An empty table that still carries the tab's Text filters, and its note.
fn narrowed_state(body: PanelBody) -> (Vec<(String, FilterKind)>, String) {
    let note = body.note.clone().expect("the empty answer's message is its note");
    let t = table(body);
    assert!(t.rows.is_empty(), "{:?}", t.rows);
    (t.filters.into_iter().map(|f| (f.key, f.kind)).collect(), note)
}

fn text_filters(keys: &[&str]) -> Vec<(String, FilterKind)> {
    keys.iter().map(|k| (k.to_string(), FilterKind::Text)).collect()
}

fn player_link(id: &str) -> Option<Link> {
    Some(Link::Entity(EntityRef { kind: "player".to_string(), id: id.to_string() }))
}

#[test]
fn a_kind_without_roles_is_the_empty_state() {
    let (title, detail) = empty_state(roles_body(&["read".to_string()], &[]));
    assert_eq!((title.as_str(), detail.as_str()), (NO_ROLES, NO_ROLES_DETAIL));
}

/// One switch column per catalog action in catalog order: the creator role holds the whole
/// catalog, a role only its own actions, and the holder count covers grants and global roles.
#[tokio::test]
async fn the_roles_tab_is_the_role_matrix() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["write".into(), "read".into(), "delete".into()])
        .await
        .unwrap();
    svc.create_role(&kind, "editor", vec!["read".into(), "write".into()]).await.unwrap();
    let p = players(&pool, 2).await;
    svc.set_global_role(&kind, &user(&p[0]), "editor").await.unwrap();
    svc.grant(kind.clone(), "doc-1".into(), user(&p[1]), "editor".into()).await.unwrap();
    let admin = AuthzAdmin::new(svc);

    let body = admin.panel(tab_query(ROLES, &kind, &[], None)).await.unwrap();
    assert_eq!(body.meta.as_deref(), Some("2"));
    let table = table(body);
    let columns: Vec<(&str, &CellKind)> = table.columns.iter().map(|c| (c.label.as_str(), &c.kind)).collect();
    assert_eq!(
        columns,
        vec![
            ("Role", &CellKind::Strong),
            ("delete", &CellKind::Toggle),
            ("read", &CellKind::Toggle),
            ("write", &CellKind::Toggle),
            ("Holders", &CellKind::Number),
        ]
    );
    let by_name = |name: &str| table.rows.iter().find(|r| r.cells[0].value == name).expect(name).clone();
    let creator = by_name(CREATOR_ROLE);
    assert_eq!(
        cells(&creator)[1..],
        [
            (&CellKind::Toggle, "true"),
            (&CellKind::Toggle, "true"),
            (&CellKind::Toggle, "true"),
            (&CellKind::Number, "0"),
        ]
    );
    assert_eq!(creator.cells[0].more, vec![cell(CellKind::Label, "full catalog")]);
    let editor = by_name("editor");
    assert_eq!(
        cells(&editor)[1..],
        [
            (&CellKind::Toggle, "false"),
            (&CellKind::Toggle, "true"),
            (&CellKind::Toggle, "true"),
            (&CellKind::Number, "2"),
        ]
    );
    assert!(editor.cells[0].more.is_empty());
    cleanup(&pool, &kind).await;
}

/// The Global tab pages by principal, each a player link; a kind with no global role is the
/// empty state.
#[tokio::test]
async fn the_global_tab_pages_the_global_roles() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    let admin = AuthzAdmin::new(svc.clone());
    let (title, _) = empty_state(admin.panel(tab_query(GLOBAL, &kind, &[], None)).await.unwrap());
    assert_eq!(title, NO_GLOBAL);

    let p = players(&pool, PAGE_SIZE as i32 + 1).await;
    for id in &p {
        svc.set_global_role(&kind, &user(id), CREATOR_ROLE).await.unwrap();
    }
    let first = table(admin.panel(tab_query(GLOBAL, &kind, &[], None)).await.unwrap());
    assert_eq!(first.rows.len(), PAGE_SIZE as usize);
    let cursor = first.page.next_cursor.clone().expect("a second page");
    let second = table(admin.panel(tab_query(GLOBAL, &kind, &[], Some(cursor))).await.unwrap());
    assert_eq!(second.page.next_cursor, None);
    let rows: Vec<&Row> = first.rows.iter().chain(&second.rows).collect();
    assert_eq!(rows.len(), p.len());
    for (row, id) in rows.iter().zip(&p) {
        assert_eq!(cells(row), vec![(&CellKind::User, id.as_str()), (&CellKind::Mono, CREATOR_ROLE)]);
        assert_eq!(row.cells[0].link, player_link(id));
    }
    cleanup(&pool, &kind).await;
}

/// The Grants tab pages by resource then principal and narrows to a resource, a player by
/// handle and a player by id; an unknown handle and a filter matching nothing are their own
/// empty states.
#[tokio::test]
async fn the_grants_tab_pages_and_filters_the_grants() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    let admin = AuthzAdmin::new(svc.clone());
    let (title, _) = empty_state(admin.panel(tab_query(GRANTS, &kind, &[], None)).await.unwrap());
    assert_eq!(title, NO_GRANTS);

    let p = players(&pool, 2).await;
    let (a, b) = (p[0].as_str(), p[1].as_str());
    let resources: Vec<String> = (0..=PAGE_SIZE).map(|n| format!("res-{n:02}")).collect();
    for r in &resources {
        svc.grant(kind.clone(), r.clone(), user(a), CREATOR_ROLE.into()).await.unwrap();
    }
    svc.grant(kind.clone(), "res-03".into(), user(b), CREATOR_ROLE.into()).await.unwrap();

    let first = table(admin.panel(tab_query(GRANTS, &kind, &[], None)).await.unwrap());
    let filters: Vec<(&str, &FilterKind)> = first.filters.iter().map(|f| (f.key.as_str(), &f.kind)).collect();
    assert_eq!(filters, vec![(PARAM_RESOURCE, &FilterKind::Text), (PARAM_PLAYER, &FilterKind::Text)]);
    assert_eq!(first.rows.len(), PAGE_SIZE as usize);
    let cursor = first.page.next_cursor.clone().expect("a second page");
    let e = admin.panel(tab_query(GLOBAL, &kind, &[], Some(cursor.clone()))).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, MALFORMED_CURSOR));
    let second = table(admin.panel(tab_query(GRANTS, &kind, &[], Some(cursor))).await.unwrap());
    assert_eq!(second.page.next_cursor, None);
    let listed: Vec<(String, String)> = first
        .rows
        .iter()
        .chain(&second.rows)
        .map(|r| {
            assert_eq!(r.cells[1].link, player_link(&r.cells[1].value));
            (r.cells[0].value.clone(), r.cells[1].value.clone())
        })
        .collect();
    let mut expected: Vec<(String, String)> = resources.iter().map(|r| (r.clone(), a.to_string())).collect();
    expected.insert(4, ("res-03".to_string(), b.to_string()));
    assert_eq!(listed, expected);

    let on_res = table(admin.panel(tab_query(GRANTS, &kind, &[(PARAM_RESOURCE, "res-03")], None)).await.unwrap());
    let on_res: Vec<&str> = on_res.rows.iter().map(|r| r.cells[1].value.as_str()).collect();
    assert_eq!(on_res, vec![a, b]);
    let of_b = table(admin.panel(tab_query(GRANTS, &kind, &[(PARAM_PLAYER, &handle(b))], None)).await.unwrap());
    assert_eq!(
        cells(&of_b.rows[0]),
        vec![(&CellKind::Mono, "res-03"), (&CellKind::User, b), (&CellKind::Mono, CREATOR_ROLE)]
    );
    assert_eq!(of_b.rows.len(), 1);
    let upper = b.to_ascii_uppercase();
    let by_id = tab_query(GRANTS, &kind, &[(PARAM_PLAYER, &upper), (PARAM_RESOURCE, "res-03")], None);
    let of_b_by_id = table(admin.panel(by_id).await.unwrap());
    assert_eq!(of_b_by_id.rows, of_b.rows);
    let grant_filters = text_filters(&[PARAM_RESOURCE, PARAM_PLAYER]);
    let unknown = tab_query(GRANTS, &kind, &[(PARAM_PLAYER, "nobody#0001")], None);
    let (filters, note) = narrowed_state(admin.panel(unknown).await.unwrap());
    assert_eq!((filters, note.as_str()), (grant_filters.clone(), "No player has the handle nobody#0001."));
    let filtered = tab_query(GRANTS, &kind, &[(PARAM_RESOURCE, "res-99"), (PARAM_PLAYER, &handle(a))], None);
    let (filters, note) = narrowed_state(admin.panel(filtered).await.unwrap());
    assert_eq!((filters, note.as_str()), (grant_filters, NO_MATCHING_GRANTS));
    cleanup(&pool, &kind).await;
}

fn effective_rows(table: &DataTable) -> Vec<Vec<&str>> {
    table.rows.iter().map(|r| r.cells.iter().map(|c| c.value.as_str()).collect()).collect()
}

/// The Effective tab answers what the player is answered, each action with the global and the
/// resource role behind it; no player and an unknown handle are empty tables that keep the
/// filters.
#[tokio::test]
async fn the_effective_tab_names_the_roles_behind_each_action() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["delete".into(), "read".into(), "write".into()])
        .await
        .unwrap();
    svc.create_role(&kind, "editor", vec!["read".into(), "write".into()]).await.unwrap();
    svc.create_role(&kind, "viewer", vec!["read".into()]).await.unwrap();
    let p = players(&pool, 1).await;
    svc.set_global_role(&kind, &user(&p[0]), "viewer").await.unwrap();
    svc.grant(kind.clone(), "doc-1".into(), user(&p[0]), "editor".into()).await.unwrap();
    let admin = AuthzAdmin::new(svc);
    let h = handle(&p[0]);

    let effective_filters = text_filters(&[PARAM_PLAYER, PARAM_RESOURCE]);
    let (filters, note) = narrowed_state(admin.panel(tab_query(EFFECTIVE, &kind, &[], None)).await.unwrap());
    assert_eq!((filters, note.as_str()), (effective_filters.clone(), NO_PLAYER));
    let unknown = tab_query(EFFECTIVE, &kind, &[(PARAM_PLAYER, "nobody#0001")], None);
    let (filters, note) = narrowed_state(admin.panel(unknown).await.unwrap());
    assert_eq!((filters, note.as_str()), (effective_filters, "No player has the handle nobody#0001."));

    let on_doc = tab_query(EFFECTIVE, &kind, &[(PARAM_PLAYER, &h), (PARAM_RESOURCE, "doc-1")], None);
    let body = admin.panel(on_doc).await.unwrap();
    assert_eq!(body.heading.as_deref(), Some(h.as_str()));
    assert_eq!(body.meta.as_deref(), Some("2 of 3"));
    assert_eq!(body.note.as_deref(), Some("Global role: viewer · Resource role: editor on doc-1"));
    assert_eq!(body.banner, None);
    let on_doc = table(body);
    assert_eq!(
        effective_rows(&on_doc),
        vec![
            vec!["delete", "false", "—", "—"],
            vec!["read", "true", "viewer", "editor"],
            vec!["write", "true", "—", "editor"],
        ]
    );

    let body = admin.panel(tab_query(EFFECTIVE, &kind, &[(PARAM_PLAYER, &h)], None)).await.unwrap();
    assert_eq!(body.note.as_deref(), Some("Global role: viewer · Resource role: no resource given"));
    assert_eq!(
        effective_rows(&table(body)),
        vec![vec!["delete", "false", "—", "—"], vec!["read", "true", "viewer", "—"], vec!["write", "false", "—", "—"]]
    );
    cleanup(&pool, &kind).await;
}

/// A deleted player not yet swept still answers its roles; the tab reaches it by id, since
/// accounts no longer resolves its handle, and flags it purge pending.
#[tokio::test]
async fn the_effective_tab_flags_a_player_whose_purge_is_pending() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    let p = players(&pool, 1).await;
    svc.set_global_role(&kind, &user(&p[0]), CREATOR_ROLE).await.unwrap();
    sqlx::query("INSERT INTO authz.purged_players (player_id) VALUES ($1::uuid)")
        .bind(&p[0])
        .execute(&pool)
        .await
        .unwrap();
    let admin = AuthzAdmin::new(svc);

    let body = admin.panel(tab_query(EFFECTIVE, &kind, &[(PARAM_PLAYER, &p[0])], None)).await.unwrap();
    assert_eq!(body.banner, Some(Banner { tone: Tone::Warn, text: PURGE_PENDING.to_string() }));
    assert_eq!(effective_rows(&table(body)), vec![vec!["read", "true", CREATOR_ROLE, "—"]]);
    let (title, _) = empty_state(admin.panel(tab_query(GLOBAL, &kind, &[], None)).await.unwrap());
    assert_eq!(title, NO_GLOBAL, "the Global tab leaves out a deleted player");

    let _ = sqlx::query("DELETE FROM authz.purged_players WHERE player_id = $1::uuid").bind(&p[0]).execute(&pool).await;
    cleanup(&pool, &kind).await;
}

/// A directory whose handle lookup fails with `status`.
struct Failing(Status);

#[async_trait]
impl accountsapi::Directory for Failing {
    async fn players_by_id(&self, _ids: Vec<String>) -> Result<Vec<accountsapi::PlayerSummary>, Error> {
        Ok(Vec::new())
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<accountsapi::PlayerSummary>, Error> {
        Err(match self.0 {
            Status::Invalid => Error::invalid("handle too long"),
            _ => Error::internal("accounts down"),
        })
    }
}

/// A handle the directory refuses as Invalid stays Invalid; any other directory failure is
/// Unavailable, never an empty page.
#[tokio::test]
async fn a_directory_failure_on_the_player_filter_is_its_own_error() {
    let Some(pool) = test_pool().await else { return };
    for (status, expected) in [(Status::Invalid, Status::Invalid), (Status::Internal, Status::Unavailable)] {
        let ctx = Context::with_db(pool.clone());
        let module = Authz::new();
        module.register(&ctx).unwrap();
        module.migrate(&ctx).await.unwrap();
        let svc = module.svc();
        svc.directory
            .set(Arc::new(Failing(status)) as Arc<dyn accountsapi::Directory>)
            .unwrap_or_else(|_| panic!("directory OnceLock set once"));
        let kind = unique_kind(&pool).await;
        svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
        let admin = AuthzAdmin::new(svc);
        for contribution in [GRANTS, EFFECTIVE] {
            let req = tab_query(contribution, &kind, &[(PARAM_PLAYER, "Some#0001")], None);
            let e = admin.panel(req).await.unwrap_err();
            assert_eq!(e.status, expected, "{contribution}: {}", e.msg);
        }
        cleanup(&pool, &kind).await;
    }
}

fn call(action: &str, kind: &str, item: Option<&str>, input: &[(&str, &str)], revision: Option<u64>) -> InvokeCall {
    InvokeCall {
        module: MODULE.to_string(),
        action: action.to_string(),
        entity: Some(kind_ref(kind)),
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: revision,
        reason: None,
        operator: "tester".to_string(),
        item: item.map(str::to_string),
        request_id: None,
    }
}

fn prep(action: &str, kind: &str, item: Option<&str>) -> PrepareCall {
    PrepareCall {
        module: MODULE.to_string(),
        action: action.to_string(),
        entity: Some(kind_ref(kind)),
        item: item.map(str::to_string),
        operator: "tester".to_string(),
    }
}

fn form_of(then: Then) -> FormSpec {
    match then {
        Then::Form(f) => f,
        other => panic!("expected a form, got {other:?}"),
    }
}

fn confirm_of(then: Then) -> ConfirmSpec {
    match then {
        Then::Confirm(c) => c,
        other => panic!("expected a confirm, got {other:?}"),
    }
}

fn defaults(f: &FormSpec) -> Vec<(&str, Option<&str>)> {
    f.fields.iter().map(|x| (x.key.as_str(), x.default.as_deref())).collect()
}

fn assert_ok(o: InvokeOutcome) {
    assert!(matches!(o, InvokeOutcome::Ok { .. }), "{o:?}");
}

/// The one field error of `o`, which must be on `key`.
fn field_err(o: InvokeOutcome, key: &str) -> String {
    match o {
        InvokeOutcome::FieldErrors(m) => {
            assert_eq!(m.keys().collect::<Vec<_>>(), vec![key], "{m:?}");
            m[key].clone()
        }
        other => panic!("expected a field error on {key}, got {other:?}"),
    }
}

fn picked(actions: &[&str]) -> String {
    serde_json::to_string(actions).unwrap()
}

async fn role_of(svc: &Service, kind: &str, name: &str) -> Option<RoleEntry> {
    svc.roles_of_kind(kind).await.unwrap().into_iter().find(|r| r.name == name)
}

#[test]
fn a_full_catalog_role_row_has_no_edit_or_delete() {
    let entry = |name: &str, full_catalog: bool| RoleEntry {
        name: name.to_string(),
        actions: vec!["read".to_string()],
        full_catalog,
        revision: 1,
        holders: 0,
    };
    let t = table(roles_body(&["read".to_string()], &[entry("editor", false), entry(CREATOR_ROLE, true)]));
    let bound: Vec<(Option<&str>, Vec<&str>)> =
        t.rows.iter().map(|r| (r.item.as_deref(), r.actions.iter().map(String::as_str).collect())).collect();
    assert_eq!(bound, vec![(Some("editor"), vec![ROLE_EDIT, ROLE_DELETE]), (None, vec![])]);
}

#[test]
fn a_refused_cas_is_a_conflict_with_the_revision_only_when_it_moved() {
    assert_eq!(
        stale(Error::conflict(STALE_REVISION), 3, 4).unwrap(),
        InvokeOutcome::Conflict { current_revision: 4 }
    );
    let e = stale(Error::conflict(STALE_REVISION), 3, 3).unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, STALE_REVISION));
}

#[test]
fn an_over_cap_input_value_is_refused_before_the_store() {
    use crate::conformance::{conformance_cp_invoke_input_rejected, CP_INVOKE_INPUT_VALUE_BYTES};
    assert!(!conformance_cp_invoke_input_rejected(CP_INVOKE_INPUT_VALUE_BYTES));
    assert!(conformance_cp_invoke_input_rejected(CP_INVOKE_INPUT_VALUE_BYTES + 1));
}

/// Create, edit (a CAS on the role's revision) and delete reach the service; each refusal lands
/// on its field or answers as the service does.
#[tokio::test]
async fn the_role_actions_reach_the_service() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["write".into(), "read".into()]).await.unwrap();
    let admin = AuthzAdmin::new(svc.clone());

    let f = form_of(admin.prepare(prep(ROLE_CREATE, &kind, None)).await.unwrap());
    assert_eq!(defaults(&f), vec![(FIELD_NAME, None), (FIELD_ACTIONS, None)]);
    assert_eq!(f.fields[1].kind, FieldKind::Multi(vec!["read".to_string(), "write".to_string()]));
    assert_eq!(f.revision, None);

    let create = |name: &str, actions: &str| call(ROLE_CREATE, &kind, None, &[(FIELD_NAME, name), (FIELD_ACTIONS, actions)], None);
    assert_ok(admin.invoke(create("editor", &picked(&["read"]))).await.unwrap());
    assert_eq!(role_of(&svc, &kind, "editor").await.unwrap().actions, vec!["read".to_string()]);
    let msg = field_err(admin.invoke(create("editor", &picked(&["read"]))).await.unwrap(), FIELD_NAME);
    assert_eq!(msg, ROLE_EXISTS);
    let msg = field_err(admin.invoke(create("other", &picked(&["nope"]))).await.unwrap(), FIELD_ACTIONS);
    assert_eq!(msg, UNKNOWN_ACTION);
    let msg = field_err(admin.invoke(create("Bad Name", "")).await.unwrap(), FIELD_NAME);
    assert!(msg.starts_with("role:"), "{msg}");

    let before = role_of(&svc, &kind, "editor").await.unwrap().revision;
    let f = form_of(admin.prepare(prep(ROLE_EDIT, &kind, Some("editor"))).await.unwrap());
    assert_eq!(f.revision, Some(before as u64));
    assert_eq!(defaults(&f), vec![(FIELD_NAME, Some("editor")), (FIELD_ACTIONS, Some(picked(&["read"]).as_str()))]);
    assert!(f.fields[0].readonly);
    let edit = |revision: i64| {
        call(ROLE_EDIT, &kind, Some("editor"), &[(FIELD_ACTIONS, &picked(&["read", "write"]))], Some(revision as u64))
    };
    assert_ok(admin.invoke(edit(before)).await.unwrap());
    let after = role_of(&svc, &kind, "editor").await.unwrap();
    assert_eq!(after.actions, vec!["read".to_string(), "write".to_string()]);
    assert_eq!(admin.invoke(edit(before)).await.unwrap(), InvokeOutcome::Conflict { current_revision: after.revision as u64 });

    let e = admin.prepare(prep(ROLE_EDIT, &kind, Some(CREATOR_ROLE))).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, FULL_CATALOG_ROLE));
    let e = admin.invoke(call(ROLE_DELETE, &kind, Some(CREATOR_ROLE), &[], None)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Invalid, FULL_CATALOG_ROLE));

    let p = players(&pool, 1).await;
    svc.set_global_role(&kind, &user(&p[0]), "editor").await.unwrap();
    let e = admin.invoke(call(ROLE_DELETE, &kind, Some("editor"), &[], None)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROLE_IN_USE));

    assert_ok(admin.invoke(create("temp", "")).await.unwrap());
    let c = confirm_of(admin.prepare(prep(ROLE_DELETE, &kind, Some("temp"))).await.unwrap());
    assert_eq!(c.title, "Delete role temp?");
    assert_ok(admin.invoke(call(ROLE_DELETE, &kind, Some("temp"), &[], None)).await.unwrap());
    assert!(role_of(&svc, &kind, "temp").await.is_none());
    cleanup(&pool, &kind).await;
}

/// The creator role form picks the current creator role and is a CAS on the kind's revision.
#[tokio::test]
async fn the_creator_role_form_is_a_cas_on_the_kind() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    svc.create_role(&kind, "editor", vec!["read".into()]).await.unwrap();
    let admin = AuthzAdmin::new(svc.clone());

    let before = svc.kind_now(&kind).await.unwrap().revision;
    let f = form_of(admin.prepare(prep(CREATOR_SET, &kind, None)).await.unwrap());
    assert_eq!(f.revision, Some(before as u64));
    assert_eq!(defaults(&f), vec![(FIELD_ROLE, Some(CREATOR_ROLE))]);
    assert_eq!(f.fields[0].kind, FieldKind::Enum(vec![CREATOR_ROLE.to_string(), "editor".to_string()]));

    let set = |role: &str, revision: i64| call(CREATOR_SET, &kind, None, &[(FIELD_ROLE, role)], Some(revision as u64));
    assert_ok(admin.invoke(set("editor", before)).await.unwrap());
    let now = svc.kind_now(&kind).await.unwrap();
    assert_eq!(now.creator_role, "editor");
    assert_eq!(admin.invoke(set(CREATOR_ROLE, before)).await.unwrap(), InvokeOutcome::Conflict { current_revision: now.revision as u64 });
    assert_eq!(field_err(admin.invoke(set("ghost", now.revision)).await.unwrap(), FIELD_ROLE), UNKNOWN_ROLE);
    cleanup(&pool, &kind).await;
}

/// A global role is set by handle and changed or cleared only while its row still holds the
/// role the row showed.
#[tokio::test]
async fn the_global_actions_act_on_the_row_they_showed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    svc.create_role(&kind, "editor", vec!["read".into()]).await.unwrap();
    let p = players(&pool, 1).await;
    let admin = AuthzAdmin::new(svc.clone());

    let f = form_of(admin.prepare(prep(GLOBAL_SET, &kind, None)).await.unwrap());
    assert_eq!(defaults(&f), vec![(FIELD_PLAYER, None), (FIELD_ROLE, None)]);
    let set = |player: &str, role: &str| call(GLOBAL_SET, &kind, None, &[(FIELD_PLAYER, player), (FIELD_ROLE, role)], None);
    assert_eq!(field_err(admin.invoke(set("nobody#1", "editor")).await.unwrap(), FIELD_PLAYER), unknown_player("nobody#1"));
    assert_eq!(field_err(admin.invoke(set("player#bad", "editor")).await.unwrap(), FIELD_PLAYER), MALFORMED_PLAYER_ID);
    assert_eq!(field_err(admin.invoke(set(&handle(&p[0]), "ghost")).await.unwrap(), FIELD_ROLE), UNKNOWN_ROLE);
    assert_eq!(field_err(admin.invoke(set("", "editor")).await.unwrap(), FIELD_PLAYER), PLAYER_HELP);
    assert_ok(admin.invoke(set(&handle(&p[0]), "editor")).await.unwrap());

    let t = table(admin.panel(tab_query(GLOBAL, &kind, &[], None)).await.unwrap());
    let item = row_item("editor", &p[0], None);
    assert_eq!(t.rows[0].item.as_deref(), Some(item.as_str()));
    assert_eq!(t.rows[0].actions, vec![GLOBAL_CHANGE.to_string(), GLOBAL_CLEAR.to_string()]);

    let f = form_of(admin.prepare(prep(GLOBAL_CHANGE, &kind, Some(&item))).await.unwrap());
    assert_eq!(defaults(&f), vec![(FIELD_ROLE, Some("editor"))]);
    let stale_item = row_item(CREATOR_ROLE, &p[0], None);
    let change = |item: &str, role: &str| call(GLOBAL_CHANGE, &kind, Some(item), &[(FIELD_ROLE, role)], None);
    let e = admin.invoke(change(&stale_item, "editor")).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROW_CHANGED));
    assert!(matches!(admin.invoke(change(&item, "editor")).await.unwrap(), InvokeOutcome::NoOp { .. }));
    assert_ok(admin.invoke(change(&item, CREATOR_ROLE)).await.unwrap());
    assert_eq!(svc.explain(&user(&p[0]), &kind, None).await.unwrap().global.unwrap().role, CREATOR_ROLE);

    let clear = |item: &str| call(GLOBAL_CLEAR, &kind, Some(item), &[], None);
    let e = admin.invoke(clear(&item)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROW_CHANGED));
    let c = confirm_of(admin.prepare(prep(GLOBAL_CLEAR, &kind, Some(&stale_item))).await.unwrap());
    assert_eq!(c.title, format!("Clear global role {CREATOR_ROLE}?"));
    assert_ok(admin.invoke(clear(&stale_item)).await.unwrap());
    assert_eq!(svc.explain(&user(&p[0]), &kind, None).await.unwrap().global, None);
    assert_eq!(admin.invoke(clear("editor not-a-player")).await.unwrap_err().status, Status::Invalid);
    cleanup(&pool, &kind).await;
}

/// A grant is set by resource, handle and role and revoked only while its row still holds the
/// role the row showed.
#[tokio::test]
async fn the_grant_actions_act_on_the_row_they_showed() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    svc.create_role(&kind, "editor", vec!["read".into()]).await.unwrap();
    svc.drop_resource(kind.clone(), "gone".into()).await.unwrap();
    let p = players(&pool, 1).await;
    let admin = AuthzAdmin::new(svc.clone());

    let f = form_of(admin.prepare(prep(GRANT_SET, &kind, None)).await.unwrap());
    assert_eq!(defaults(&f), vec![(FIELD_RESOURCE, None), (FIELD_PLAYER, None), (FIELD_ROLE, None)]);
    let grant = |resource: &str, role: &str| {
        call(GRANT_SET, &kind, None, &[(FIELD_RESOURCE, resource), (FIELD_PLAYER, &handle(&p[0])), (FIELD_ROLE, role)], None)
    };
    assert_eq!(field_err(admin.invoke(grant("gone", "editor")).await.unwrap(), FIELD_RESOURCE), RESOURCE_DROPPED);
    assert!(field_err(admin.invoke(grant("", "editor")).await.unwrap(), FIELD_RESOURCE).starts_with("resource:"));
    assert_eq!(field_err(admin.invoke(grant("doc 1", "ghost")).await.unwrap(), FIELD_ROLE), UNKNOWN_ROLE);
    assert_ok(admin.invoke(grant("doc 1", "editor")).await.unwrap());

    let t = table(admin.panel(tab_query(GRANTS, &kind, &[], None)).await.unwrap());
    let item = row_item("editor", &p[0], Some("doc 1"));
    assert_eq!(t.rows[0].item.as_deref(), Some(item.as_str()));
    assert_eq!(t.rows[0].actions, vec![GRANT_REVOKE.to_string()]);

    let c = confirm_of(admin.prepare(prep(GRANT_REVOKE, &kind, Some(&item))).await.unwrap());
    assert_eq!(c.title, "Revoke editor on doc 1?");
    let revoke = |item: &str| call(GRANT_REVOKE, &kind, Some(item), &[], None);
    let e = admin.invoke(revoke(&row_item(CREATOR_ROLE, &p[0], Some("doc 1")))).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROW_CHANGED));
    assert_eq!(admin.invoke(revoke(&row_item("editor", &p[0], None))).await.unwrap_err().status, Status::Invalid);
    assert_ok(admin.invoke(revoke(&item)).await.unwrap());
    assert_eq!(svc.explain(&user(&p[0]), &kind, Some("doc 1")).await.unwrap().resource, None);
    cleanup(&pool, &kind).await;
}

/// The role `player` holds on the kind, or with `resource` on that resource.
async fn held_role(svc: &Service, kind: &str, player: &str, resource: Option<&str>) -> Option<String> {
    let now = svc.explain(&user(player), kind, resource).await.unwrap();
    let held = if resource.is_some() { now.resource } else { now.global };
    held.map(|h| h.role)
}

/// The longest row item, a longest role on a longest principal id and resource, is one the
/// portal forwards.
#[test]
fn the_longest_row_item_fits_the_portal_item_cap() {
    let role = "e".repeat(authzapi::MAX_NAME_BYTES);
    let id = "y".repeat(authzapi::MAX_PRINCIPAL_ID_BYTES);
    let resource = "r".repeat(authzapi::MAX_RESOURCE_BYTES);
    assert!(row_item(&role, &id, Some(&resource)).len() <= controlplane::MAX_ITEM_BYTES);
}

/// Each row write conditions on the role its row showed in the writing statement: a role
/// another operator set after the form opened answers `ROW_CHANGED` and stays, and the row
/// the operator saw writes, a grant on a longest resource included.
#[tokio::test]
async fn a_row_changed_after_prepare_keeps_the_other_operators_role() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    svc.create_role(&kind, "editor", vec!["read".into()]).await.unwrap();
    svc.create_role(&kind, "viewer", vec!["read".into()]).await.unwrap();
    let p = players(&pool, 1).await;
    let admin = AuthzAdmin::new(svc.clone());

    svc.set_global_role(&kind, &user(&p[0]), "editor").await.unwrap();
    let seen = row_item("editor", &p[0], None);
    form_of(admin.prepare(prep(GLOBAL_CHANGE, &kind, Some(&seen))).await.unwrap());
    confirm_of(admin.prepare(prep(GLOBAL_CLEAR, &kind, Some(&seen))).await.unwrap());
    svc.set_global_role(&kind, &user(&p[0]), "viewer").await.unwrap();
    let change = |item: &str| call(GLOBAL_CHANGE, &kind, Some(item), &[(FIELD_ROLE, CREATOR_ROLE)], None);
    let clear = |item: &str| call(GLOBAL_CLEAR, &kind, Some(item), &[], None);
    for e in [admin.invoke(change(&seen)).await.unwrap_err(), admin.invoke(clear(&seen)).await.unwrap_err()] {
        assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROW_CHANGED));
    }
    assert_eq!(held_role(&svc, &kind, &p[0], None).await.as_deref(), Some("viewer"));
    let now = row_item("viewer", &p[0], None);
    assert_ok(admin.invoke(change(&now)).await.unwrap());
    assert_eq!(held_role(&svc, &kind, &p[0], None).await.as_deref(), Some(CREATOR_ROLE));
    assert_ok(admin.invoke(clear(&row_item(CREATOR_ROLE, &p[0], None))).await.unwrap());
    assert_eq!(held_role(&svc, &kind, &p[0], None).await, None);
    let e = admin.invoke(clear(&now)).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROW_CHANGED));

    let long = "r".repeat(authzapi::MAX_RESOURCE_BYTES);
    for resource in ["doc 1", long.as_str()] {
        svc.grant(kind.clone(), resource.to_string(), user(&p[0]), "editor".into()).await.unwrap();
        let seen = row_item("editor", &p[0], Some(resource));
        confirm_of(admin.prepare(prep(GRANT_REVOKE, &kind, Some(&seen))).await.unwrap());
        svc.grant(kind.clone(), resource.to_string(), user(&p[0]), "viewer".into()).await.unwrap();
        let revoke = |item: &str| call(GRANT_REVOKE, &kind, Some(item), &[], None);
        let e = admin.invoke(revoke(&seen)).await.unwrap_err();
        assert_eq!((e.status, e.msg.as_str()), (Status::Conflict, ROW_CHANGED));
        assert_eq!(held_role(&svc, &kind, &p[0], Some(resource)).await.as_deref(), Some("viewer"));
        let now = row_item("viewer", &p[0], Some(resource));
        assert!(now.len() <= controlplane::MAX_ITEM_BYTES);
        assert_ok(admin.invoke(revoke(&now)).await.unwrap());
        assert_eq!(held_role(&svc, &kind, &p[0], Some(resource)).await, None);
    }
    cleanup(&pool, &kind).await;
}

/// A deleted player and one the directory does not know are the player field's error; a
/// directory outage is Unavailable.
#[tokio::test]
async fn a_deleted_unknown_or_unreachable_player_is_answered_on_the_set_forms() {
    let Some(pool) = test_pool().await else { return };
    let _purge = PURGE_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let kind = unique_kind(&pool).await;
    svc.declare_kind(kind.clone(), OWNER.into(), vec!["read".into()]).await.unwrap();
    let p = players(&pool, 2).await;
    sqlx::query("INSERT INTO authz.purged_players (player_id) VALUES ($1::uuid)")
        .bind(&p[0])
        .execute(&pool)
        .await
        .unwrap();
    let admin = AuthzAdmin::new(svc);
    let set = |player: &str| call(GLOBAL_SET, &kind, None, &[(FIELD_PLAYER, player), (FIELD_ROLE, CREATOR_ROLE)], None);
    assert_eq!(field_err(admin.invoke(set(&p[0])).await.unwrap(), FIELD_PLAYER), PLAYER_DELETED);
    let _ = sqlx::query("DELETE FROM authz.purged_players WHERE player_id = $1::uuid").bind(&p[0]).execute(&pool).await;

    let ctx = Context::with_db(pool.clone());
    let module = Authz::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    let svc = module.svc();
    svc.directory
        .set(Arc::new(Failing(Status::Internal)) as Arc<dyn accountsapi::Directory>)
        .unwrap_or_else(|_| panic!("directory OnceLock set once"));
    let admin = AuthzAdmin::new(svc);
    assert_eq!(field_err(admin.invoke(set(&p[1])).await.unwrap(), FIELD_PLAYER), UNKNOWN_PLAYER);
    assert_eq!(admin.invoke(set("Some#0001")).await.unwrap_err().status, Status::Unavailable);
    cleanup(&pool, &kind).await;
}
