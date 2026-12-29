use std::sync::Arc;

use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::admin::return_page::tests::page;
use crate::carrier::ParcelState::*;
use crate::parcel_worker_tests::{asking, delete_user, drain, make_due, pretending, shipped, Desk};
use crate::parcels::Stored;
use crate::parcels_tests::{answer, event, lease, store};
use crate::tests::*;
use crate::Service;

fn admin(svc: &Arc<Service>) -> ShippingAdmin {
    ShippingAdmin::new(svc.clone())
}

fn call(action: &str, item: &str, input: &[(&str, &str)], operator: &str) -> InvokeCall {
    InvokeCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        expected_revision: None,
        reason: None,
        operator: operator.into(),
        item: Some(item.into()),
        items: Vec::new(),
        request_id: Some(uuid()),
    }
}

fn correction(order_id: &str, seen: &str, tracking: &str) -> InvokeCall {
    call(
        CORRECT_NUMBER,
        order_id,
        &[(FIELD_SEEN, seen), (FIELD_TRACKING, tracking)],
        "ola",
    )
}

async fn prepared(a: &ShippingAdmin, action: &str, item: &str) -> Result<FormSpec, Error> {
    let req = PrepareCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        operator: "ola".into(),
        item: Some(item.into()),
        items: Vec::new(),
    };
    match a.prepare(req).await? {
        Then::Form(form) => Ok(form),
        other => panic!("expected a form, got {other:?}"),
    }
}

/// The press that the form of a click leads to.
fn pressed(action: &str, item: &str, form: &FormSpec) -> InvokeCall {
    InvokeCall {
        expected_revision: form.revision,
        ..call(action, item, &[], "ola")
    }
}

/// The rows of the actions panel: what, now, the item and its actions.
async fn offered(a: &ShippingAdmin, order_id: &str) -> Vec<(String, String, String, Vec<String>)> {
    match page(a, SHIPMENT_ACTIONS, SHIPMENT_KIND, order_id)
        .await
        .unwrap()
        .primitive
    {
        Primitive::DataTable(t) => t
            .rows
            .into_iter()
            .map(|r| {
                let [what, now] = <[Cell; 2]>::try_from(r.cells).unwrap();
                (what.value, now.value, r.item.unwrap(), r.actions)
            })
            .collect(),
        Primitive::Empty { .. } => Vec::new(),
        other => panic!("expected a table, got {other:?}"),
    }
}

async fn number(pool: &sqlx::PgPool, order_id: &str) -> String {
    sqlx::query_scalar("SELECT tracking FROM shipping.shipments WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn conflict(a: &ShippingAdmin, req: InvokeCall) {
    let e = a.invoke(req).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "{}", e.msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_number_is_corrected_without_a_carrier_only_from_the_one_the_operator_saw() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = admin(&k.svc);
    let id = shipped(&k, &k.svc, "T-1").await;
    let form = prepared(&a, CORRECT_NUMBER, &id).await.unwrap();
    assert_eq!(form.hidden[FIELD_SEEN], "T-1");
    assert_eq!(form.fields[0].default.as_deref(), Some("T-1"));
    let rows = offered(&a, &id).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        (rows[0].2.as_str(), rows[0].3.clone()),
        (id.as_str(), vec!["shipment-correct-number".to_string()])
    );

    for same_or_none in ["T-1", "  "] {
        let out = a.invoke(correction(&id, "T-1", same_or_none)).await.unwrap();
        assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");
    }
    let first = InvokeCall {
        action: "shipment-correct-number".into(),
        ..correction(&id, "T-1", " T-2 ")
    };
    a.invoke(first.clone()).await.unwrap();
    // A repeat of one press is answered as the press was.
    a.invoke(first).await.unwrap();
    assert_eq!(number(&pool, &id).await, "T-2");
    conflict(&a, correction(&id, "T-1", "T-3")).await;

    let (left, right) = tokio::join!(
        a.invoke(correction(&id, "T-2", "L")),
        a.invoke(correction(&id, "T-2", "R"))
    );
    assert!(left.is_ok() != right.is_ok(), "{left:?} {right:?}");
    assert_eq!(number(&pool, &id).await, if left.is_ok() { "L" } else { "R" });

    let declared = a.manifest().actions;
    assert!(declared.iter().any(|x| x.id == CORRECT_NUMBER));
    assert!(declared
        .iter()
        .all(|x| x.id != MARK_SEEN && click_named(&x.id).is_none()));
    conflict(&a, call(MARK_SEEN, &uuid(), &[], "ola")).await;
    conflict(&a, call("parcel-move", &uuid(), &[], "ola")).await;

    let awaiting = shipment(&k, &user()).await;
    conflict(&a, correction(&awaiting, "", "T")).await;
    record(&k, &id, ShipmentStatus::Delivered, "", "hand").await.unwrap();
    let now = number(&pool, &id).await;
    conflict(&a, correction(&id, &now, "T-9")).await;
    assert_eq!(
        prepared(&a, CORRECT_NUMBER, &id).await.unwrap_err().status,
        Status::Conflict
    );
    assert_eq!(offered(&a, &id).await, []);

    let owner = user();
    let gone = shipment(&k, &owner).await;
    record(&k, &gone, ShipmentStatus::Shipped, "G", "hand-2").await.unwrap();
    delete_user(&pool, &uid(&owner)).await;
    conflict(&a, correction(&gone, "G", "H")).await;
    assert_eq!(offered(&a, &gone).await, []);
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_correction_drops_the_old_parcel_and_seen_is_of_the_parcel_on_the_screen() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let desk = Desk::new();
    let svc = asking(&k, &desk);
    let a = admin(&svc);
    assert!(a.manifest().actions.iter().all(|x| click_named(&x.id).is_none()));

    let id = shipped(&k, &svc, "T").await;
    let old = lease(&pool, &id).await;
    a.invoke(correction(&id, "T", "T-2")).await.unwrap();
    let way = answer(vec![event("there", 1, Delivered)]);
    assert_eq!(store(&pool, &old, way).await, Stored::Lost);
    conflict(&a, call(MARK_SEEN, &old.id, &[], "ola")).await;

    // A parcel on its way waits for nobody.
    let fresh = lease(&pool, &id).await;
    conflict(&a, call(MARK_SEEN, &fresh.id, &[], "ola")).await;
    store(&pool, &fresh, answer(vec![event("back", 1, Returned)])).await;
    let rows = offered(&a, &id).await;
    assert_eq!(rows[1].0, "Needs attention");
    assert_eq!(
        (rows[1].2.as_str(), rows[1].3[0].as_str()),
        (fresh.id.as_str(), "shipment-mark-seen")
    );
    let listed = match a.parcels_attention().await.unwrap().primitive {
        Primitive::DataTable(t) => t.rows,
        other => panic!("expected a table, got {other:?}"),
    };
    assert_eq!(listed[0].item.as_deref(), Some(fresh.id.as_str()));
    assert_eq!(listed[0].actions, [MARK_SEEN]);

    let (one, two) = tokio::join!(
        a.invoke(call(MARK_SEEN, &fresh.id, &[], "ola")),
        a.invoke(call("shipment-mark-seen", &fresh.id, &[], "jan"))
    );
    let outcomes = [one.unwrap(), two.unwrap()];
    let noop = |o: &&InvokeOutcome| matches!(o, InvokeOutcome::NoOp { .. });
    assert_eq!(outcomes.iter().filter(noop).count(), 1, "{outcomes:?}");
    assert_eq!(offered(&a, &id).await.len(), 1);
    let body = page(&a, SHIPMENT_PARCEL, SHIPMENT_KIND, &id).await.unwrap();
    assert_eq!(body.foot.as_deref(), Some("The parcel went back to the sender."));
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_click_is_offered_where_it_fits_and_made_only_on_the_way_the_operator_saw() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let svc = pretending(&k);
    let a = admin(&svc);
    let ids = |rows: &[(String, String, String, Vec<String>)]| {
        let row = rows.iter().find(|r| r.0 == "At the pretended carrier").expect("clicks");
        (row.1.clone(), row.2.clone(), row.3.clone())
    };
    let id = shipped(&k, &svc, "any").await;

    let (state, parcel, fits) = ids(&offered(&a, &id).await);
    assert_eq!((state.as_str(), fits), ("registered", vec!["parcel-move".to_string()]));
    let form = prepared(&a, "parcel-move", &parcel).await.unwrap();
    let (first, second) = tokio::join!(
        a.invoke(pressed("parcel-move", &parcel, &form)),
        a.invoke(pressed("parcel-move", &parcel, &form))
    );
    let outcomes = [first.unwrap(), second.unwrap()];
    let stale = |o: &&InvokeOutcome| matches!(o, InvokeOutcome::Conflict { .. });
    assert_eq!(outcomes.iter().filter(stale).count(), 1, "{outcomes:?}");
    assert_eq!(ids(&offered(&a, &id).await).0, "accepted");

    let all = ["parcel-move", "parcel-fail", "parcel-send-back"];
    for (state, fits) in [
        ("accepted", &[all[0], all[2]][..]),
        ("in transit", &[all[0], all[2]]),
        ("in transit", &[all[0], all[2]]),
        ("out for delivery", &all),
    ] {
        let (now, _, offers) = ids(&offered(&a, &id).await);
        assert_eq!(now, state);
        assert!(
            offers.iter().map(String::as_str).eq(fits.iter().copied()),
            "{state}: {offers:?}"
        );
        for unfit in all.iter().filter(|c| !fits.contains(c)) {
            assert_eq!(prepared(&a, unfit, &parcel).await.unwrap_err().status, Status::Conflict);
        }
        if state != "out for delivery" {
            let form = prepared(&a, "parcel-move", &parcel).await.unwrap();
            a.invoke(pressed("parcel-move", &parcel, &form)).await.unwrap();
        }
    }
    for (click, state) in [
        ("parcel-fail", "attempt failed"),
        ("parcel-send-back", "returning"),
        ("parcel-move", "returned"),
    ] {
        let form = prepared(&a, click, &parcel).await.unwrap();
        let out = a.invoke(pressed(click, &parcel, &form)).await.unwrap();
        assert_eq!(out, done(format!("The parcel is {state}")));
    }
    // A final state, then nobody asks.
    let (now, _, fits) = ids(&offered(&a, &id).await);
    assert_eq!((now.as_str(), fits.len()), ("returned", 0));
    make_due(&pool).await;
    drain(&svc).await;
    assert!(offered(&a, &id).await.iter().all(|r| r.0 != "At the pretended carrier"));
    let late = InvokeCall {
        expected_revision: Some(9),
        ..call("parcel-move", &parcel, &[], "ola")
    };
    assert!(matches!(
        a.invoke(late.clone()).await.unwrap(),
        InvokeOutcome::NoOp { .. }
    ));

    // A corrected number leaves the old parcel where it is.
    let other = shipped(&k, &svc, "first").await;
    let (_, parcel, _) = ids(&offered(&a, &other).await);
    let form = prepared(&a, "parcel-move", &parcel).await.unwrap();
    a.invoke(correction(&other, "first", "second")).await.unwrap();
    let out = a.invoke(pressed("parcel-move", &parcel, &form)).await.unwrap();
    assert!(matches!(out, InvokeOutcome::NoOp { .. }), "{out:?}");
    drop_database(&shared, database, pool).await;
}
