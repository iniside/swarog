use controlplane::form_spec_errors;
use serde_json::json;
use sqlx::PgPool;
use storeapi::Order;
use testdb::test_pool;

use super::*;
use crate::admin::tests::{admin, call, prepare_call, query, table};
use crate::delivery::tests::forget;
use crate::order_delivery::tests::{shop, Shop, UNIT};
use crate::partial_refund_tests::{ask, asked, done_with, state_of, TOTAL};
use crate::partial_refund_worker_tests::{flagged, paid_at_fake, run};
use crate::partial_refunds::PartialRefund;
use crate::payment_tests::fake;
use crate::refunds::MAX_JOB_ATTEMPTS;
use crate::tests::{unique, DB_LOCK};
use crate::{FakeProvider, RefundAnswers};

const REST: i64 = TOTAL - UNIT;

fn sum_of(o: &Order, amount: &str) -> String {
    json!({ "amount": amount, "currency": o.currency }).to_string()
}

fn typed(minor: i64) -> String {
    format!("{}.{:02}", minor / 100, minor % 100)
}

/// The submit of a form opened on `part`; `form` is the id of that form.
fn submit(o: &Order, part: &PartialRefund, form: &str, amount: &str) -> InvokeCall {
    InvokeCall {
        request_id: Some(form.into()),
        ..call(REFUND_AMOUNT, Some(&part.id), &[(FIELD_SUM, &sum_of(o, amount))])
    }
}

/// The amounts asked for on the order, oldest first.
async fn amounts(pool: &PgPool, order_id: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT lines_amount FROM store.partial_refunds WHERE order_id = $1 ORDER BY created_at")
        .bind(order_id)
        .fetch_all(pool)
        .await
        .unwrap()
}

async fn rows(a: &StoreAdmin, needle: &str) -> Vec<Row> {
    table(a.panel(query(PARTIALS, Some(needle), None)).await.unwrap()).rows
}

/// An order with one piece refunded in part.
async fn refunded_in_part(s: &Shop, f: &FakeProvider, pool: &PgPool) -> (Order, PartialRefund) {
    let (o, _) = paid_at_fake(s, f).await;
    let part = asked(s, &ask(&o, &[(0, 1)], UNIT, 0)).await;
    run(s, pool, &o.id).await;
    assert_eq!(state_of(pool, &part).await, "done");
    (o, part)
}

#[test]
fn an_amount_is_read_in_units_with_at_most_two_decimals() {
    for (raw, minor) in [
        ("19", Some(1_900)),
        ("19.5", Some(1_950)),
        (" 19.05 ", Some(1_905)),
        ("0.01", Some(1)),
        ("0", None),
        ("0.00", None),
        ("-1", None),
        ("1.005", None),
        ("1,50", None),
        (".5", None),
        ("", None),
        ("99999999999999999999", None),
        ("92233720368547758.08", None),
    ] {
        assert_eq!(minor_units(raw), minor, "{raw:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_sent_twice_is_one_refund() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let a = admin(s.svc(), &pool, None);
    let (o, part) = refunded_in_part(&s, &f, &pool).await;

    let Then::Form(spec) = a.prepare(prepare_call(REFUND_AMOUNT, &part.id)).await.unwrap() else {
        panic!("the refund of an amount opens a form");
    };
    assert_eq!(form_spec_errors(&spec), Vec::<String>::new());
    assert!(spec.fields.iter().any(|f| f.kind == FieldKind::RequestId));
    assert!(spec.fields[0]
        .help
        .as_deref()
        .unwrap()
        .contains(&money(REST, &o.currency)));

    let form = unique("form:");
    let mut same = submit(&o, &part, &form, &typed(REST));
    same.entity = rows(&a, &o.id).await[0].entity.clone();
    let first = a.invoke(same.clone()).await.unwrap();
    assert!(matches!(first, InvokeOutcome::Ok { .. }), "{first:?}");
    assert_eq!(
        a.invoke(same).await.unwrap(),
        first,
        "nothing is left, and it is the same refund"
    );
    let other = a.invoke(submit(&o, &part, &form, "0.01")).await.unwrap();
    assert!(matches!(other, InvokeOutcome::NoOp { .. }), "{other:?}");
    assert_eq!(amounts(&pool, &o.id).await, [UNIT, REST]);

    run(&s, &pool, &o.id).await;
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT payload->>'key' FROM asyncevents.events \
          WHERE topic = 'store.partial_refund_settled' AND payload->>'order_id' = $1 AND payload->>'lines_amount' = $2",
    )
    .bind(&o.id)
    .bind(REST.to_string())
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(keys, [format!("admin:{form}")], "the audited event names the form");
    let err = a.prepare(prepare_call(REFUND_AMOUNT, &part.id)).await.unwrap_err();
    assert_eq!(err.status, Status::Conflict, "nothing is left");
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_form_is_over_and_a_new_one_asks_again() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let a = admin(s.svc(), &pool, None);
    let (o, part) = refunded_in_part(&s, &f, &pool).await;
    let form = unique("form:");

    for wrong in ["", "0", "1.005", "-1"] {
        let out = a.invoke(submit(&o, &part, &form, wrong)).await.unwrap();
        assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{wrong:?}: {out:?}");
    }
    let mut foreign = submit(&o, &part, &form, "1");
    foreign.input = BTreeMap::from([(FIELD_SUM.to_string(), r#"{"amount":"1","currency":"EUR"}"#.to_string())]);
    let out = a.invoke(foreign).await.unwrap();
    assert!(matches!(out, InvokeOutcome::FieldErrors(_)), "{out:?}");
    let mut keyless = submit(&o, &part, &form, "1");
    keyless.request_id = None;
    assert_eq!(a.invoke(keyless).await.unwrap_err().status, Status::Invalid);
    let mut mislabelled = submit(&o, &part, &form, "1");
    mislabelled.entity = Some(EntityRef {
        kind: ORDER_KIND.into(),
        id: "another".into(),
    });
    assert_eq!(a.invoke(mislabelled).await.unwrap_err().status, Status::Invalid);

    let above = a.invoke(submit(&o, &part, &form, &typed(REST + 1))).await.unwrap();
    let InvokeOutcome::NoOp { message } = above else {
        panic!("a refusal ends the form, got {above:?}");
    };
    assert!(message.contains("above what is left"), "{message}");
    let again = a.invoke(submit(&o, &part, &form, "1")).await.unwrap();
    let InvokeOutcome::NoOp { message } = again else {
        panic!("a refused key stays refused, got {again:?}");
    };
    assert!(message.contains("nothing new was asked for"), "{message}");
    assert_eq!(amounts(&pool, &o.id).await, [UNIT], "nothing was asked for");

    let new = a
        .invoke(submit(&o, &part, &unique("form:"), &typed(REST)))
        .await
        .unwrap();
    assert!(matches!(new, InvokeOutcome::Ok { .. }), "{new:?}");
    assert_eq!(amounts(&pool, &o.id).await, [UNIT, REST]);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_without_a_partial_refund_has_no_refund_of_an_amount() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let a = admin(s.svc(), &pool, None);
    let (o, _) = paid_at_fake(&s, &f).await;
    assert!(rows(&a, &o.id).await.is_empty());
    let err = a.prepare(prepare_call(REFUND_AMOUNT, &o.id)).await.unwrap_err();
    assert_eq!(err.status, Status::NotFound);
    let mut asked = call(REFUND_AMOUNT, Some(&o.id), &[(FIELD_SUM, &sum_of(&o, "1"))]);
    asked.request_id = Some(unique("form:"));
    assert_eq!(a.invoke(asked).await.unwrap_err().status, Status::NotFound);
    assert!(amounts(&pool, &o.id).await.is_empty());
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_offers_each_action_where_it_can_work_and_names_the_order_to_the_audit() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let a = admin(s.svc(), &pool, None);
    let (o, made) = refunded_in_part(&s, &f, &pool).await;
    let parked = asked(&s, &ask(&o, &[], 100, 0)).await;
    f.answer_refunds(RefundAnswers::LostAfter);
    f.lose_lookups(true);
    for _ in 0..MAX_JOB_ATTEMPTS {
        run(&s, &pool, &o.id).await;
    }

    let shown = rows(&a, o.number.as_deref().unwrap()).await;
    let ids: Vec<&str> = shown.iter().filter_map(|r| r.item.as_deref()).collect();
    assert_eq!(ids, [&parked.id, &made.id], "a parked one is first");
    assert_eq!(shown[0].actions, [REFUND_AMOUNT, LOOK_UP_REFUND]);
    assert!(shown[1].actions.is_empty());
    assert_eq!(shown[0].cells[1].value, money(100, &o.currency));
    assert_eq!(shown[0].cells[2].value, "parked");
    assert_ne!(shown[0].cells[5].value, dash().value, "the failure is shown");
    for row in &shown {
        let target = row.entity.as_ref().unwrap();
        assert_eq!((target.kind.as_str(), &target.id), ("order", &o.id));
    }

    let look = || a.invoke(call(LOOK_UP_REFUND, Some(&parked.id), &[]));
    assert!(matches!(look().await.unwrap(), InvokeOutcome::NoOp { .. }));
    assert_eq!(state_of(&pool, &parked).await, "parked");
    f.lose_lookups(false);
    assert_eq!(look().await.unwrap(), done("The provider made this refund"));
    assert_eq!(state_of(&pool, &parked).await, "done");
    assert!(!flagged(&s, &o.id).await);
    assert_eq!(look().await.unwrap_err().status, Status::Conflict);
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_problem_is_settled_with_a_note_only_as_the_form_showed_it() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let s = shop(&pool).await;
    let f = fake(s.svc(), &pool);
    let a = admin(s.svc(), &pool, None);
    let (o, part) = refunded_in_part(&s, &f, &pool).await;
    let withheld = std::sync::Arc::new(crate::partial_refund_worker_tests::Withheld::default());
    f.set_sink(withheld.clone());
    let form = || async {
        let Then::Form(spec) = a.prepare(prepare_call(SETTLE_PROBLEMS, &o.id)).await.unwrap() else {
            panic!("settling opens a form");
        };
        assert_eq!(form_spec_errors(&spec), Vec::<String>::new());
        assert_eq!(spec.reason, ReasonReq::Required);
        spec
    };
    let order_ref = |id: &str| {
        Some(EntityRef {
            kind: ORDER_KIND.into(),
            id: id.into(),
        })
    };
    let settle = |spec: &FormSpec, note: Option<&str>| {
        let mut req = call(SETTLE_PROBLEMS, Some(&o.id), &[(FIELD_SEEN, &spec.hidden[FIELD_SEEN])]);
        req.reason = note.map(str::to_string);
        req.entity = order_ref(&o.id);
        a.invoke(req)
    };
    let queue = || async {
        let body = a.panel(query(ORDERS, Some(&o.id), Some("paid"))).await.unwrap();
        let Primitive::WorkQueue(mut q) = body.primitive else {
            panic!("expected a work queue");
        };
        q.items.remove(0)
    };

    let before = form().await;
    f.fail_refund(&part.id, "the account is closed").await.unwrap();
    withheld.release(&s).await;
    assert!(flagged(&s, &o.id).await);
    let item = queue().await;
    assert!(item.actions.contains(&SETTLE_PROBLEMS.to_string()));
    let target = item.entity.expect("the audit row names the order");
    assert_eq!((target.kind.as_str(), &target.id), ("order", &o.id));
    let out = settle(&before, Some("paid by hand")).await.unwrap();
    assert!(
        matches!(out, InvokeOutcome::NoOp { .. }),
        "it did not show the failure: {out:?}"
    );
    assert!(flagged(&s, &o.id).await);

    let now = form().await;
    let shown = now.fields[0].default.clone().unwrap();
    assert!(shown.contains(&money(UNIT, &o.currency)), "{shown}");
    assert!(shown.contains("the account is closed"), "{shown}");
    for note in [None, Some("  "), Some("x".repeat(MAX_SETTLE_NOTE_BYTES + 1).as_str())] {
        assert_eq!(settle(&now, note).await.unwrap_err().status, Status::Invalid);
    }
    let mut mislabelled = call(SETTLE_PROBLEMS, Some(&o.id), &[(FIELD_SEEN, &now.hidden[FIELD_SEEN])]);
    mislabelled.reason = Some("paid by hand".into());
    mislabelled.entity = order_ref("another");
    assert_eq!(a.invoke(mislabelled).await.unwrap_err().status, Status::Invalid);
    assert!(flagged(&s, &o.id).await);
    settle(&now, Some("paid by hand")).await.unwrap();
    assert!(!flagged(&s, &o.id).await);
    assert_eq!(state_of(&pool, &part).await, "failed", "the refund itself is as it was");
    let kept: Vec<(String, String)> =
        sqlx::query_as("SELECT operator, note FROM store.refund_settlements WHERE order_id = $1")
            .bind(&o.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(kept, [("tester".to_string(), "paid by hand".to_string())]);
    let item = queue().await;
    assert!(!item.actions.contains(&SETTLE_PROBLEMS.to_string()));
    let attention = &item.cells[3];
    assert!(
        attention
            .more
            .iter()
            .any(|c| c.value.contains("by tester: paid by hand")),
        "{attention:?}"
    );
    done_with(&pool, &o.id).await;
    forget(&pool).await;
}
