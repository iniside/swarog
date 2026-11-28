//! The authz admin page against its manifest and a real pool.

use std::collections::BTreeMap;

use authzapi::{AuthzCatalog, CREATOR_ROLE};
use controlplane::{order, CellKind, DataTable, EntityRef, Layout, PanelQuery, Point, Primitive, Provider};
use lifecycle::{Context, Module};
use opsapi::Status;
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::Authz;

const OWNER: &str = "owner-admin";

/// Registers and migrates `Authz` on `pool`; the page's reads need no directory.
async fn wired(pool: &PgPool) -> (Context, Arc<Service>) {
    let ctx = Context::with_db(pool.clone());
    let module = Authz::new();
    module.register(&ctx).unwrap();
    module.migrate(&ctx).await.unwrap();
    (ctx, module.svc())
}

async fn unique_kind(pool: &PgPool) -> String {
    let suffix: String =
        sqlx::query_scalar("SELECT substr(md5(random()::text), 1, 12)").fetch_one(pool).await.unwrap();
    format!("t-admin-{suffix}")
}

async fn cleanup(pool: &PgPool, kind: &str) {
    for table in ["kinds", "roles"] {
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
fn the_manifest_declares_the_nav_page_kind_and_header_and_no_writes() {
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
        ]
    );
    assert!(m.actions.is_empty());
    assert!(m.search.is_empty());
    assert!(!m.writes, "the page writes nothing yet, so the manifest must not claim writes");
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

    let e = admin.panel(query(HEADER, Some(kind_ref(&undeclared)))).await.unwrap_err();
    assert_eq!((e.status, e.msg.as_str()), (Status::NotFound, UNKNOWN_KIND));
    let foreign = EntityRef { kind: "player".to_string(), id: undeclared };
    for entity in [None, Some(foreign), Some(kind_ref("Not A Name"))] {
        let e = admin.panel(query(HEADER, entity)).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{}", e.msg);
    }
}
