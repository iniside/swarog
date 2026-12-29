//! The page of a shipment and the list of parcels that need an operator. The list is of the whole database, so its
//! tests have their own.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use opsapi::Status;
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::admin::return_page::tests::page;
use crate::carrier::ParcelState::*;
use crate::carrier::{Answer, Tracked};
use crate::parcel_worker_tests::{asking, delete_user, drain, make_due, pretending, shipped, Desk, DESK};
use crate::parcels_tests::{answer, event, lease, ship, store};
use crate::projection::PURGE_SCHEDULE_NAME;
use crate::tests::*;
use crate::Service;

const PANELS: [&str; 5] = [
    SHIPMENT_HEADER,
    SHIPMENT_FACTS,
    SHIPMENT_PARCEL,
    SHIPMENT_EVENTS,
    SHIPMENT_RECORDS,
];

const HOUR: i64 = 3600;

fn admin(svc: &Arc<Service>) -> ShippingAdmin {
    ShippingAdmin::new(svc.clone())
}

async fn shown(a: &ShippingAdmin, panel: &str, order_id: &str) -> PanelBody {
    page(a, panel, SHIPMENT_KIND, order_id).await.unwrap()
}

/// The parcel's facts, each with the lines below it, and the foot.
async fn parcel(a: &ShippingAdmin, order_id: &str) -> (BTreeMap<String, Vec<String>>, Option<String>) {
    let body = shown(a, SHIPMENT_PARCEL, order_id).await;
    match body.primitive {
        Primitive::PropertyList(p) => {
            let lines = |c: Cell| {
                [c.value]
                    .into_iter()
                    .chain(c.more.into_iter().map(|m| m.value))
                    .collect()
            };
            (p.items.into_iter().map(|(k, c)| (k, lines(c))).collect(), body.foot)
        }
        other => panic!("expected the parcel, got {other:?}"),
    }
}

async fn why_none(a: &ShippingAdmin, panel: &str, order_id: &str) -> String {
    match shown(a, panel, order_id).await.primitive {
        Primitive::Empty { detail, .. } => detail,
        other => panic!("expected nothing, got {other:?}"),
    }
}

fn cells(body: PanelBody) -> Vec<Vec<String>> {
    match body.primitive {
        Primitive::DataTable(t) => {
            assert!(t.rows.iter().all(|r| r.cells.len() == t.columns.len()));
            let values = |r: Row| r.cells.into_iter().map(|c| c.value).collect();
            t.rows.into_iter().map(values).collect()
        }
        Primitive::Empty { .. } => Vec::new(),
        other => panic!("expected a table, got {other:?}"),
    }
}

/// The orders on the list with the reason of each.
async fn listed(a: &ShippingAdmin) -> Vec<(String, String)> {
    let rows = cells(a.parcels_attention().await.unwrap());
    rows.into_iter().map(|r| (r[0].clone(), r[1].clone())).collect()
}

/// The page that the row of an order on the Shipping page opens.
async fn row_opens(a: &ShippingAdmin, order_id: &str, tab: &str) -> Option<Link> {
    let query = PanelQuery {
        module: MODULE.into(),
        contribution: SHIPMENTS.into(),
        entity: None,
        search: Some(order_id.into()),
        cursor: None,
        before: None,
        queue_state: Some(tab.into()),
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    };
    match a.panel(query).await.unwrap().primitive {
        Primitive::WorkQueue(q) => q.items[0].cells[1].link.clone(),
        other => panic!("expected a work queue, got {other:?}"),
    }
}

fn layout(a: &ShippingAdmin) -> Vec<String> {
    match a
        .manifest()
        .pages
        .into_iter()
        .find(|p| p.id == SHIPPING_PAGE)
        .unwrap()
        .layout
    {
        Layout::Stack(panels) => panels,
        other => panic!("expected a stack, got {other:?}"),
    }
}

/// A shipped order of `owner` whose parcel is on the list for `reason`.
async fn waiting(k: &Kit, svc: &Service, owner: &opsapi::Identity, reason: &str) -> String {
    let id = shipment(k, owner).await;
    ship(svc, &id, "T").await;
    match reason {
        "given up" => {
            sqlx::query(
                "UPDATE shipping.parcels SET created_at = now() - interval '31 days', answered_at = now(), \
                        next_ask_at = now() WHERE order_id = $1",
            )
            .bind(&id)
            .execute(&k.pool)
            .await
            .unwrap();
            drain(svc).await;
        }
        "returned" => {
            let way = answer(vec![event("back", 1, Returned)]);
            store(&k.pool, &lease(&k.pool, &id).await, way).await;
        }
        _ => {
            let way = answer(vec![event("way", -25 * HOUR, InTransit), event("back", 1, Returned)]);
            store(&k.pool, &lease(&k.pool, &id).await, way).await;
        }
    }
    id
}

async fn see(pool: &PgPool, order_id: &str) {
    sqlx::query("UPDATE shipping.parcels SET seen_at = now(), seen_by = 'ola' WHERE order_id = $1")
        .bind(order_id)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn each_reason_puts_a_parcel_on_the_list_and_each_way_out_takes_it_off() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    desk.tells("fine", InTransit);
    let svc = asking(&k, &desk);
    let a = admin(&svc);
    shipped(&k, &svc, "fine").await;
    drain(&svc).await;
    assert_eq!(listed(&a).await, []);

    for reason in ["returned", "given up", "not believed"] {
        for way_out in ["delivered", "refunded", "corrected", "seen", "deleted"] {
            let owner = user();
            let id = waiting(&k, &svc, &owner, reason).await;
            assert_eq!(listed(&a).await, [(id.clone(), reason.to_string())], "{way_out}");
            let (facts, foot) = parcel(&a, &id).await;
            assert_eq!(facts["Needs attention"], [reason]);
            assert!(foot.is_some());
            match way_out {
                "delivered" => record(&k, &id, ShipmentStatus::Delivered, "", "hand").await.unwrap(),
                "refunded" => mark_refunded(&k, &id).await,
                "corrected" => ship(&svc, &id, "T-2").await,
                "seen" => see(&pool, &id).await,
                _ => delete_user(&pool, &uid(&owner)).await,
            }
            assert_eq!(listed(&a).await, [], "{reason}, {way_out}");
            if way_out == "seen" {
                let foot = parcel(&a, &id).await.1.unwrap();
                assert!(!foot.contains("stays shipped"), "{foot}");
                let seen = &parcel(&a, &id).await.0["Needs attention"];
                assert!(seen[1].starts_with("seen by ola "), "{seen:?}");
            }
            // The number was corrected by a process without a carrier, which leaves the parcel of the old one.
            if way_out == "corrected" {
                let again = waiting(&k, &svc, &owner, reason).await;
                record(&k, &again, ShipmentStatus::Shipped, "T-3", "plain")
                    .await
                    .unwrap();
                assert_eq!(listed(&a).await, [], "{reason}");
                assert!(why_none(&a, SHIPMENT_PARCEL, &again).await.contains("Nobody asked"));
            }
        }
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_shows_our_state_the_carriers_words_and_who_recorded_what() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let svc = asking(&k, &desk);
    let a = admin(&svc);
    let id = shipped(&k, &svc, "T").await;
    assert_eq!(
        row_opens(&a, &id, "shipped").await,
        Some(Link::Entity(shipment_ref(&id)))
    );
    assert_eq!(parcel(&a, &id).await.0["Last answer"], ["none yet"]);
    assert!(why_none(&a, SHIPMENT_EVENTS, &id).await.contains("nothing"));

    let told = Answer {
        parcel: Some(Tracked {
            estimate: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_900_000_000)),
            page: Some("https://carrier.example/T".parse().unwrap()),
            events: vec![event("way", 10, OutForDelivery), event("odd", 80, None)],
        }),
        ask_again: Duration::from_secs(600),
    };
    store(&pool, &lease(&pool, &id).await, told).await;
    let events = cells(shown(&a, SHIPMENT_EVENTS, &id).await);
    let events: Vec<Vec<&str>> = events
        .iter()
        .map(|r| r[1..].iter().map(String::as_str).collect())
        .collect();
    assert_eq!(
        events,
        [
            ["—", "word of odd", "Łódź"],
            ["out for delivery", "word of way", "Łódź"]
        ]
    );

    // The carrier fails to answer: the state stays, the error is shown.
    make_due(&pool).await;
    drain(&svc).await;
    let (facts, foot) = parcel(&a, &id).await;
    for (key, value) in [
        ("Carrier", DESK),
        ("Number", "T"),
        ("State", "out for delivery"),
        ("Estimated delivery", "2030-03-17 17:46"),
        ("Error since that answer", "the desk is away"),
        ("The carrier's page", "https://carrier.example/T"),
        ("Needs attention", "—"),
    ] {
        assert_eq!(facts[key][0], value, "{key}");
    }
    assert!(facts["Error since that answer"][1].ends_with(": 1"), "{facts:?}");
    assert_ne!(facts["Last answer"], ["none yet"]);
    assert_eq!(foot, None);

    let unknown = Answer {
        parcel: None,
        ask_again: Duration::from_secs(600),
    };
    store(&pool, &lease(&pool, &id).await, unknown).await;
    let facts = parcel(&a, &id).await.0;
    assert_eq!(facts["Last answer"][1], "the carrier does not know the number");
    assert_eq!(facts["Error since that answer"], ["—"]);

    desk.tells("T", Delivered);
    make_due(&pool).await;
    drain(&svc).await;
    match shown(&a, SHIPMENT_HEADER, &id).await.primitive {
        Primitive::EntityHeader(h) => assert_eq!(h.status.unwrap().value, "delivered"),
        other => panic!("expected a header, got {other:?}"),
    }
    let records = cells(shown(&a, SHIPMENT_RECORDS, &id).await);
    let records: Vec<Vec<&str>> = records
        .iter()
        .map(|r| r[1..].iter().map(String::as_str).collect())
        .collect();
    assert_eq!(records, [["delivered", "—", "carrier"], ["shipped", "T", "admin"]]);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_carrier_only_the_page_of_an_older_parcel_is_left() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    desk.tells("T", InTransit);
    let before = asking(&k, &desk);
    let older = shipped(&k, &before, "T").await;
    drain(&before).await;

    let a = admin(&k.svc);
    assert_eq!(layout(&a), [SHIPMENTS, JOBS]);
    assert!(a.manifest().contributions.iter().all(|c| c.id != PARCELS));
    assert_eq!(layout(&admin(&before)), [SHIPMENTS, PARCELS, JOBS]);
    let plain = shipped(&k, &k.svc, "T-2").await;
    assert_eq!(row_opens(&a, &plain, "shipped").await, None);
    assert!(why_none(&a, SHIPMENT_PARCEL, &plain)
        .await
        .contains("No carrier is set"));

    assert!(row_opens(&a, &older, "shipped").await.is_some());
    // Also when another carrier is set.
    for a in [a, admin(&pretending(&k))] {
        let (facts, foot) = parcel(&a, &older).await;
        assert_eq!(
            (facts["Carrier"][0].as_str(), facts["State"][0].as_str()),
            (DESK, "in transit")
        );
        assert_ne!(facts["Last answer"], ["none yet"]);
        assert!(foot.unwrap().contains("Desk is not the carrier"));
    }
    assert_eq!(parcel(&admin(&before), &older).await.1, None);
    drop_database(&shared, database, pool).await;
}

/// The parcel disappears with the tombstone, before the purge deletes it, and every panel still answers.
#[tokio::test(flavor = "multi_thread")]
async fn the_page_of_a_deleted_user_tells_nothing_of_the_parcel() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = asking(&k, &Desk::new());
    let a = admin(&svc);
    let owner = user();
    let id = waiting(&k, &svc, &owner, "returned").await;
    delete_user(&pool, &uid(&owner)).await;
    for swept in [false, true] {
        if swept {
            fire(&svc, &pool, PURGE_SCHEDULE_NAME).await;
        }
        for panel in PANELS {
            let drawn = format!("{:?}", shown(&a, panel, &id).await);
            for told in ["Łódź", "word of", "Jan", "Warszawa"] {
                assert!(!drawn.contains(told), "{panel}: {drawn}");
            }
        }
        for panel in [SHIPMENT_PARCEL, SHIPMENT_EVENTS] {
            assert_eq!(why_none(&a, panel, &id).await, PARCEL_GONE);
        }
        let records = cells(shown(&a, SHIPMENT_RECORDS, &id).await);
        assert!(records.iter().all(|r| r[2] == "—"), "{records:?}");
        match shown(&a, SHIPMENT_FACTS, &id).await.primitive {
            Primitive::PropertyList(p) => {
                let tracking = p.items.iter().find(|(k, _)| k == "Tracking").unwrap();
                assert_eq!(tracking.1.value, "—");
            }
            other => panic!("expected the facts, got {other:?}"),
        }
        assert_eq!(listed(&a).await, []);
    }
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_without_a_parcel_says_why_and_an_unknown_one_is_not_found() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = asking(&k, &Desk::new());
    let a = admin(&svc);
    let id = shipment(&k, &user()).await;
    assert!(why_none(&a, SHIPMENT_PARCEL, &id).await.contains("when it is shipped"));
    assert!(why_none(&a, SHIPMENT_RECORDS, &id).await.contains("Nobody has moved"));
    ship(&svc, &id, "").await;
    assert!(why_none(&a, SHIPMENT_PARCEL, &id).await.contains("no tracking number"));
    mark_refunded(&k, &id).await;
    assert!(why_none(&a, SHIPMENT_PARCEL, &id).await.contains("given back"));

    for panel in PANELS {
        for unknown in [uuid(), "none".into(), "a\0b".into()] {
            let e = page(&a, panel, SHIPMENT_KIND, &unknown).await.unwrap_err();
            assert_eq!(e.status, Status::NotFound, "{panel} {unknown:?}");
        }
        let e = page(&a, panel, "order", &id).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{panel}");
        let m = a.manifest();
        let c = m.contributions.iter().find(|c| c.id == panel).unwrap();
        assert_eq!(c.cache_ttl_s, None, "{panel}");
    }
    drop_database(&shared, database, pool).await;
}
