use opsapi::{Error, Status};
use shippingapi::ShipmentStatus;
use storeapi::{Order, OrderState};
use testdb::test_pool;

use super::*;
use crate::admin::return_page::tests::{history, shown};
use crate::admin::return_page::RETURN_NOTE;
use crate::projection;
use crate::return_extras_tests::delivered_engraved;
use crate::returns::DEFAULT_RETURN_DAYS;
use crate::returns_tests::{ask, bought, count, delivered, delivered_days_ago, put, read, store_has, withdraw};
use crate::service::lock_user;
use crate::tests::{cleanup, kit, record, shipment, uid, user, uuid, wait_parked};

async fn form_of(a: &ShippingAdmin, order: &str) -> Result<FormSpec, Error> {
    let call = PrepareCall {
        module: MODULE.into(),
        action: OPEN_RETURN.into(),
        entity: None,
        item: Some(order.into()),
        items: Vec::new(),
        operator: "ola".into(),
    };
    a.prepare(call).await.map(|then| match then {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    })
}

fn send(order: &str, seen: u64, pieces: &[(&str, &str)], note: &str) -> InvokeCall {
    let mut input: BTreeMap<String, String> = pieces
        .iter()
        .map(|(index, quantity)| (format!("{LINE_PREFIX}{index}"), quantity.to_string()))
        .collect();
    input.insert(FIELD_REASON.into(), "damaged".into());
    input.insert(FIELD_NOTE.into(), note.into());
    InvokeCall {
        module: MODULE.into(),
        action: OPEN_RETURN.into(),
        entity: Some(order_ref(order)),
        input,
        expected_revision: Some(seen),
        reason: None,
        operator: "ola".into(),
        item: Some(order.into()),
        items: Vec::new(),
        request_id: Some("r1".into()),
    }
}

/// The id of the return whose page the operator is sent to.
fn opened(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::Ok {
            redirect: Some(Link::Entity(e)),
            ..
        } if e.kind == "return" => e.id,
        other => panic!("expected an opened return, got {other:?}"),
    }
}

fn refused<T: std::fmt::Debug>(answer: Result<T, Error>, status: Status, part: &str) {
    let e = answer.unwrap_err();
    assert_eq!(e.status, status, "{}", e.msg);
    assert!(e.msg.contains(part), "{}", e.msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_operator_opens_a_return_for_a_customer_after_the_last_day() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    delivered_days_ago(&pool, &order, DEFAULT_RETURN_DAYS + 100).await;
    refused(ask(&k, &owner, &order, &[(0, 1)]).await, Status::Conflict, "last day");

    let form = form_of(&a, &order).await.unwrap();
    assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
    let last_day = read(&k, &owner, &order).await.last_day.unwrap();
    assert!(form.note.unwrap().contains(&last_day));
    let lines: Vec<(&str, &str)> = form.fields[..2]
        .iter()
        .map(|f| (f.label.as_str(), f.help.as_deref().unwrap()))
        .collect();
    assert_eq!(
        lines,
        [
            ("Pan 0", "2 of 2 bought can be returned. Paid 1.00 PLN each."),
            ("Pan 1", "1 of 1 bought can be returned. Paid 0.50 PLN each.")
        ]
    );

    let outcome = a
        .invoke(send(&order, 0, &[("0", "1"), ("1", "0")], " by phone\r\ntoday "))
        .await;
    let id = opened(outcome.unwrap());
    let seen = read(&k, &owner, &order).await;
    assert_eq!(seen.returns.len(), 1);
    assert_eq!(seen.returns[0].id, id);
    assert_eq!(seen.held, crate::returns_tests::request(&[(0, 1)]).lines);
    assert_eq!(seen.returns[0].changes[0].text.as_deref(), Some("by phone\ntoday"));
    assert_eq!(
        history(&a, &id).await,
        [(
            "operator ola".to_string(),
            "requested".to_string(),
            "Opened for the customer.".to_string(),
            None
        )]
    );
    match shown(&a, RETURN_NOTE, &id).await.primitive {
        Primitive::PropertyList(p) => assert_eq!(p.items[0].1.value, "operator ola"),
        other => panic!("expected the note, got {other:?}"),
    }
    cleanup(&pool, &order).await;
}

/// The rule that holds the customer is on the form, and it does not hold the operator.
#[tokio::test(flavor = "multi_thread")]
async fn an_operator_opens_a_return_of_an_engraved_piece_for_any_reason() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered_engraved(&k, &owner).await;
    let form = form_of(&a, &order).await.unwrap();
    assert_eq!(controlplane::form_spec_errors(&form), Vec::<String>::new());
    let help: Vec<&str> = form.fields[..2].iter().map(|f| f.help.as_deref().unwrap()).collect();
    assert_eq!(
        help,
        [
            "2 of 2 bought can be returned. Paid 1.30 PLN each. With Gift wrap 0.05 PLN, Engraving 0.25 PLN \"Anna\". \
             The customer can ask for this only when it is damaged, wrong or not as described.",
            "1 of 1 bought can be returned. Paid 0.55 PLN each. With Gift wrap 0.05 PLN."
        ]
    );
    let mut call = send(&order, 0, &[("0", "2"), ("1", "1")], "");
    call.input.insert(FIELD_REASON.into(), "changed_mind".into());
    let id = opened(a.invoke(call).await.unwrap());
    let paid: Vec<i64> =
        sqlx::query_scalar("SELECT unit_price FROM shipping.return_lines WHERE return_id = $1 ORDER BY line_index")
            .bind(&id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(paid, [130, 55]);
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_form_sent_twice_opens_one_return() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    let form = form_of(&a, &order).await.unwrap();
    let again = || send(&order, form.revision.unwrap(), &[("0", "1")], "");

    // Both copies are under way before either decides.
    let mut gate = pool.begin().await.unwrap();
    lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let (x, y, ()) = tokio::join!(a.invoke(again()), a.invoke(again()), async {
        wait_parked(&pool, &owner, 2, || false).await;
        gate.commit().await.unwrap();
    });
    let stale = InvokeOutcome::Conflict { current_revision: 1 };
    let (won, lost) = if x.as_ref().unwrap() == &stale { (y, x) } else { (x, y) };
    let id = opened(won.unwrap());
    assert_eq!(lost.unwrap(), stale);

    // A late copy after the return has ended, when the order could take another one.
    withdraw(&k, &owner, &id).await.unwrap();
    assert_eq!(a.invoke(again()).await.unwrap(), stale);
    assert_eq!(count(&pool, &order).await, 1);

    let fresh = form_of(&a, &order).await.unwrap();
    opened(
        a.invoke(send(&order, fresh.revision.unwrap(), &[("0", "1")], ""))
            .await
            .unwrap(),
    );
    assert_eq!(count(&pool, &order).await, 2);
    let mut unnumbered = again();
    unnumbered.expected_revision = None;
    refused(a.invoke(unnumbered).await, Status::Invalid, "revision");
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_free_pieces_can_be_returned() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    let first = ask(&k, &owner, &order, &[(0, 1), (1, 1)]).await.unwrap();
    refused(form_of(&a, &order).await, Status::Conflict, "open return");
    let beside = a.invoke(send(&order, 1, &[("0", "1")], "")).await;
    refused(beside, Status::Conflict, "open return");

    put(&pool, &first.id, "refunded").await;
    let form = form_of(&a, &order).await.unwrap();
    let keys: Vec<&str> = form.fields.iter().map(|f| f.key.as_str()).collect();
    assert_eq!(keys, ["line-0", FIELD_REASON, FIELD_NOTE], "line 1 has no free piece");
    assert_eq!(
        form.fields[0].help.as_deref(),
        Some("1 of 2 bought can be returned. Paid 1.00 PLN each.")
    );
    for (pieces, line, words) in [
        (&[("0", "2")][..], "line-0", "Only 1 can be returned now"),
        (&[("0", "1"), ("1", "1")], "line-1", "Only 0 can be returned now"),
    ] {
        let more = a.invoke(send(&order, 1, pieces, "")).await.unwrap();
        assert_eq!(more, field_error(line, words));
    }
    assert_eq!(count(&pool, &order).await, 1);
    let second = opened(a.invoke(send(&order, 1, &[("0", "1")], "")).await.unwrap());
    put(&pool, &second, "refunded").await;
    refused(form_of(&a, &order).await, Status::Conflict, "every piece");
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_of_store_is_an_error_to_try_again() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    // An older store answers `NotFound` to a method it does not know.
    for status in [Status::Unavailable, Status::NotFound, Status::Internal] {
        store_has(&k, &order, Err(Error::new(status, "scripted")));
        refused(form_of(&a, &order).await, Status::Unavailable, "try again");
        let sent = a.invoke(send(&order, 0, &[("0", "1")], "")).await;
        refused(sent, Status::Unavailable, "try again");
    }
    let back = Order {
        state: OrderState::Refunded,
        ..bought(&order, &owner)
    };
    store_has(&k, &order, Ok(back));
    refused(form_of(&a, &order).await, Status::Conflict, "given back");
    let sent = a.invoke(send(&order, 0, &[("0", "1")], "")).await;
    refused(sent, Status::Conflict, "given back");
    assert_eq!(count(&pool, &order).await, 0);

    store_has(&k, &order, Ok(bought(&order, &owner)));
    opened(a.invoke(send(&order, 0, &[("0", "1")], "")).await.unwrap());
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_not_delivered_or_unknown_gets_no_return() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = shipment(&k, &owner).await;
    store_has(&k, &order, Ok(bought(&order, &owner)));
    record(&k, &order, ShipmentStatus::Shipped, "T-1", "k1").await.unwrap();
    refused(form_of(&a, &order).await, Status::Conflict, "not delivered");
    let sent = a.invoke(send(&order, 0, &[("0", "1")], "")).await;
    refused(sent, Status::Conflict, "not delivered");
    for unknown in [uuid(), "none".into()] {
        refused(form_of(&a, &unknown).await, Status::NotFound, "no such order");
        let sent = a.invoke(send(&unknown, 0, &[("0", "1")], "")).await;
        refused(sent, Status::NotFound, "no such order");
    }
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_customer_gets_no_return() {
    let Some(pool) = test_pool().await else { return };
    let _guard = crate::tests::DB_LOCK.lock().await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    // The form is under way when the deletion commits.
    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&owner)).await.unwrap();
    let (sent, ()) = tokio::join!(a.invoke(send(&order, 0, &[("0", "1")], "call Jan")), async {
        wait_parked(&pool, &owner, 1, || false).await;
        purge.commit().await.unwrap();
    });
    refused(sent, Status::Conflict, "account was deleted");
    refused(form_of(&a, &order).await, Status::Conflict, "account was deleted");
    assert_eq!(count(&pool, &order).await, 0);
    cleanup(&pool, &order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_field_is_shown_on_the_form() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let order = delivered(&k, &user()).await;
    let mut reasonless = send(&order, 0, &[("0", "1")], "");
    reasonless.input.insert(FIELD_REASON.into(), "lost".into());
    for (call, key) in [
        (send(&order, 0, &[("0", "0"), ("1", "0")], ""), "line-1"),
        (send(&order, 0, &[], ""), FIELD_REASON),
        (send(&order, 0, &[("0", "-1")], ""), "line-0"),
        (send(&order, 0, &[("0", "1")], "a\u{202e}b"), FIELD_NOTE),
        (reasonless, FIELD_REASON),
    ] {
        match a.invoke(call).await.unwrap() {
            InvokeOutcome::FieldErrors(errors) => {
                assert_eq!(errors.keys().map(String::as_str).collect::<Vec<_>>(), [key]);
            }
            other => panic!("{key}: {other:?}"),
        }
    }
    let unknown_line = a.invoke(send(&order, 0, &[("7", "1")], "")).await;
    refused(unknown_line, Status::Invalid, "no such line");
    assert_eq!(count(&pool, &order).await, 0);
    cleanup(&pool, &order).await;
}

/// The portal writes the item's entity as the target of the audit row, a form's own reason and the message of a
/// refusal into its detail.
#[tokio::test(flavor = "multi_thread")]
async fn the_audit_row_names_the_order_and_never_holds_the_note() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered(&k, &owner).await;
    let listed = a
        .panel(PanelQuery {
            module: MODULE.into(),
            contribution: SHIPMENTS.into(),
            entity: None,
            search: Some(order.clone()),
            cursor: None,
            before: None,
            queue_state: Some("delivered".into()),
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        })
        .await
        .unwrap();
    let Primitive::WorkQueue(q) = listed.primitive else {
        panic!("expected a work queue")
    };
    assert_eq!(q.items[0].actions, [OPEN_RETURN]);
    assert_eq!(q.items[0].entity, Some(order_ref(&order)));
    assert_eq!(form_of(&a, &order).await.unwrap().reason, ReasonReq::None);

    let mut mislabelled = send(&order, 0, &[("0", "1")], "secret");
    mislabelled.entity = Some(order_ref("another"));
    refused(a.invoke(mislabelled).await, Status::Invalid, "another order");
    let short = a.invoke(send(&order, 0, &[("0", "9")], "secret")).await.unwrap();
    assert!(!format!("{short:?}").contains("secret"), "{short:?}");
    let back = Order {
        state: OrderState::Refunded,
        ..bought(&order, &owner)
    };
    store_has(&k, &order, Ok(back));
    let e = a.invoke(send(&order, 0, &[("0", "1")], "secret")).await.unwrap_err();
    assert!(!e.msg.contains("secret"), "{}", e.msg);
    assert_eq!(count(&pool, &order).await, 0);
    cleanup(&pool, &order).await;
}
