use std::collections::BTreeMap;

use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::projection;
use crate::tests::{cleanup, kit, mark_paid, record, shipment, stored, uid, user, Kit, DB_LOCK};

fn call(action: &str, item: &str, input: &[(&str, &str)], request_id: &str) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: None,
        reason: None,
        operator: "tester".into(),
        item: Some(item.into()),
        items: Vec::new(),
        request_id: Some(request_id.into()),
    }
}

fn shipped_call(order_id: &str, tracking: &str, request_id: &str) -> InvokeCall {
    call(MARK_SHIPPED, order_id, &[(FIELD_TRACKING, tracking)], request_id)
}

fn query(contribution: &str, search: Option<&str>, queue_state: Option<&str>) -> PanelQuery {
    PanelQuery {
        module: MODULE.into(),
        contribution: contribution.into(),
        entity: None,
        search: search.map(String::from),
        cursor: None,
        before: None,
        queue_state: queue_state.map(String::from),
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    }
}

async fn queue(a: &ShippingAdmin, order_id: &str, tab: &str) -> Vec<QueueItem> {
    match a
        .panel(query(SHIPMENTS, Some(order_id), Some(tab)))
        .await
        .unwrap()
        .primitive
    {
        Primitive::WorkQueue(q) => {
            assert_eq!(q.selected, tab);
            q.items
        }
        other => panic!("expected a work queue, got {other:?}"),
    }
}

/// Whether the row of a paid order says that it is a present and opens its page, and what the page tells of it.
pub(crate) async fn present_seen(svc: &Arc<Service>, order_id: &str) -> (bool, Vec<(String, String)>) {
    let a = ShippingAdmin::new(svc.clone());
    let status = &queue(&a, order_id, "awaiting").await[0].cells[1];
    let row = (status.link.is_some(), status.more.iter().any(|c| c.value == "present"));
    assert_eq!(row.0, row.1, "without a carrier only a present opens the page");
    let facts = return_page::tests::page(&a, SHIPMENT_FACTS, shipment_page::SHIPMENT_KIND, order_id);
    match facts.await.unwrap().primitive {
        Primitive::PropertyList(p) => {
            let told = p.items.into_iter().map(|(name, cell)| (name, cell.value));
            (
                row.1,
                told.filter(|(name, _)| name.contains("present") || name.contains("Wished"))
                    .collect(),
            )
        }
        other => panic!("expected the facts, got {other:?}"),
    }
}

async fn paid_shipment(k: &Kit) -> String {
    let owner = user();
    let id = shipment(k, &owner).await;
    mark_paid(k, &id, &owner).await;
    id
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shipment_to_a_locker_names_it_with_its_code() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let (id, courier) = (paid_shipment(&k).await, paid_shipment(&k).await);
    sqlx::query(
        "INSERT INTO shipping.order_lockers (order_id, carrier, code, name) VALUES ($1, 'test', 'W1', 'By the mill')",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    for (order_id, want) in [
        (&id, vec!["By the mill (W1)", "Warszawa, PL"]),
        (&courier, vec!["Warszawa, PL"]),
    ] {
        let items = queue(&a, order_id, "awaiting").await;
        let ship_to = &items[0].cells[3];
        let more: Vec<&str> = ship_to.more.iter().map(|c| c.value.as_str()).collect();
        assert_eq!((ship_to.value.as_str(), more), ("Jan", want));
        cleanup(&pool, order_id).await;
    }
}

#[test]
fn every_invoked_action_needs_more_than_viewer() {
    let m = manifest(true, true);
    assert!(!m.actions.is_empty());
    for a in &m.actions {
        assert!(a.min_role > Role::Viewer, "{} is open to viewers", a.id);
        assert_eq!(a.min_role, Role::Operator, "{}", a.id);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mark_shipped_sets_status_and_tracking_once_per_request() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let id = paid_shipment(&k).await;

    let out = a.invoke(shipped_call(&id, " DPD-1 ", "r1")).await.unwrap();
    assert_eq!(out, done(format!("{id} marked shipped")));
    assert_eq!(stored(&pool, &id).await, Some(("shipped".into(), "DPD-1".into())));
    a.invoke(shipped_call(&id, "DPD-1", "r1")).await.unwrap();
    let e = a.invoke(shipped_call(&id, "DPD-1", "r2")).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);

    let mut no_request = shipped_call(&id, "DPD-2", "r3");
    no_request.request_id = None;
    assert_eq!(a.invoke(no_request).await.unwrap_err().status, Status::Invalid);
    let e = a.invoke(shipped_call(&id, "  ", "r4")).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mark_delivered_confirms_and_moves_a_shipped_order() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let id = paid_shipment(&k).await;
    record(&k, &id, ShipmentStatus::Shipped, "T-9", "erp-1").await.unwrap();

    let prep = PrepareCall {
        module: MODULE.into(),
        action: MARK_DELIVERED.into(),
        entity: None,
        item: Some(id.clone()),
        items: Vec::new(),
        operator: "tester".into(),
    };
    let Then::Confirm(c) = a.prepare(prep).await.unwrap() else {
        panic!("mark delivered prepares a confirm");
    };
    assert_eq!(c.title, format!("Mark {id} delivered?"));

    let out = a.invoke(call(MARK_DELIVERED, &id, &[], "d1")).await.unwrap();
    assert_eq!(out, done(format!("{id} delivered")));
    assert_eq!(stored(&pool, &id).await, Some(("delivered".into(), "T-9".into())));

    sqlx::query(
        "UPDATE shipping.fulfil_jobs SET state = 'parked', attempts = 3, last_error = 'boom' WHERE order_id = $1",
    )
    .bind(&id)
    .execute(&pool)
    .await
    .unwrap();
    let rows = match a.panel(query(JOBS, None, None)).await.unwrap().primitive {
        Primitive::DataTable(t) => t.rows,
        other => panic!("expected a data table, got {other:?}"),
    };
    let row = rows
        .iter()
        .find(|r| r.cells[0].value == id)
        .expect("the parked job is listed");
    assert_eq!(row.cells[1].value, "parked");
    assert_eq!(row.cells[3].value, "boom");
    sqlx::query("DELETE FROM shipping.fulfil_jobs WHERE order_id = $1")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mark_shipped_is_refused_for_a_purged_buyer() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let id = shipment(&k, &owner).await;
    mark_paid(&k, &id, &owner).await;
    let mut tx = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut tx, &uid(&owner)).await.unwrap();
    tx.commit().await.unwrap();

    let items = queue(&a, &id, "awaiting").await;
    assert_eq!(items.len(), 1);
    assert!(items[0].actions.is_empty(), "{:?}", items[0].actions);
    assert_eq!(items[0].cells[3].value, "address purged");

    let e = a.invoke(shipped_call(&id, "DPD-1", "p1")).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    assert_eq!(stored(&pool, &id).await, Some(("awaiting".into(), String::new())));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mark_shipped_refuses_a_tracking_over_its_cap() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let id = paid_shipment(&k).await;
    let long = "t".repeat(MAX_TRACKING_BYTES + 1);
    let e = a.invoke(shipped_call(&id, &long, "c1")).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    assert_eq!(stored(&pool, &id).await, Some(("awaiting".into(), String::new())));
    cleanup(&pool, &id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shipments_are_listed_per_status_tab() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let awaiting = paid_shipment(&k).await;
    let unpaid = shipment(&k, &user()).await;
    let shipped = paid_shipment(&k).await;
    record(&k, &shipped, ShipmentStatus::Shipped, "DPD-7", "s")
        .await
        .unwrap();
    let cancelled = paid_shipment(&k).await;
    record(&k, &cancelled, ShipmentStatus::Cancelled, "", "c")
        .await
        .unwrap();

    let items = queue(&a, &awaiting, "awaiting").await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].id, awaiting);
    assert_eq!(items[0].actions, vec![MARK_SHIPPED.to_string()]);
    assert_eq!(items[0].cells[3].value, "Jan");
    assert!(queue(&a, &unpaid, "awaiting").await.is_empty());
    assert!(queue(&a, &awaiting, "shipped").await.is_empty());

    let items = queue(&a, &shipped, "shipped").await;
    assert_eq!(items.len(), 1);
    assert_eq!(
        items[0].actions,
        [MARK_DELIVERED, super::CORRECT_NUMBER].map(str::to_string)
    );
    assert_eq!(items[0].cells[2].value, "DPD-7");

    let items = queue(&a, &cancelled, "cancelled").await;
    assert_eq!(items.len(), 1);
    assert!(items[0].actions.is_empty());
    assert!(queue(&a, &cancelled, "delivered").await.is_empty());

    let e = a.panel(query(SHIPMENTS, None, Some("lost"))).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    match a.panel(query(TILES, None, None)).await.unwrap().primitive {
        Primitive::KpiTiles(tiles) => assert_eq!(tiles.len(), TABS.len()),
        other => panic!("expected tiles, got {other:?}"),
    }
    for id in [&awaiting, &unpaid, &shipped, &cancelled] {
        cleanup(&pool, id).await;
    }
}
