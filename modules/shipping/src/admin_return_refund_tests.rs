use sqlx::PgPool;
use storeapi::{PartialRefundAnswer, PartialRefundState, RefundRefusal};
use storeevents::PartialRefundOutcome;
use testdb::test_pool;

use super::returns::{FIELD_STATE, FIELD_TEXT, RETURN_KIND};
use super::*;
use crate::admin::return_page::tests::{page, rows};
use crate::projection;
use crate::return_extras_tests::delivered_engraved;
use crate::return_refunds_tests::{press, quiet, received, settle, state, work};
use crate::returns_operator::SeenReturn;
use crate::returns_tests::{put, request};
use crate::service::lock_user;
use crate::tests::{cleanup, drop_database, kit, own_database, uid, user, wait_parked, DB_LOCK};

fn money_of(amount: &str, currency: &str) -> String {
    let value = FieldValue::Money {
        amount: amount.into(),
        currency: currency.into(),
    };
    encode_field(&FieldKind::Money(vec![currency.into()]), &value)
}

fn call(id: &str, changes: u64, input: &[(&str, &str)]) -> InvokeCall {
    let mut input: BTreeMap<String, String> = input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    input.insert(FIELD_STATE.into(), REFUNDABLE.into());
    InvokeCall {
        module: MODULE.into(),
        action: REFUND_RETURN.into(),
        entity: Some(EntityRef {
            kind: RETURN_KIND.into(),
            id: id.into(),
        }),
        input,
        expected_revision: Some(changes),
        reason: None,
        operator: "ola".into(),
        item: Some(id.into()),
        items: Vec::new(),
        request_id: Some("r1".into()),
    }
}

async fn form_for(a: &ShippingAdmin, id: &str) -> Result<FormSpec, Error> {
    let call = PrepareCall {
        module: MODULE.into(),
        action: REFUND_RETURN.into(),
        entity: None,
        item: Some(id.into()),
        items: Vec::new(),
        operator: "ola".into(),
    };
    a.prepare(call).await.map(|then| match then {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    })
}

/// The actions and the refund cell of a return in the queue.
async fn listed(a: &ShippingAdmin, id: &str, tab: &str) -> (Vec<String>, String) {
    let query = PanelQuery {
        module: MODULE.into(),
        contribution: RETURNS.into(),
        entity: None,
        search: Some(id.into()),
        cursor: None,
        before: None,
        queue_state: Some(tab.into()),
        range: None,
        params: BTreeMap::new(),
        refs: Vec::new(),
    };
    let Primitive::WorkQueue(q) = a.panel(query).await.unwrap().primitive else {
        panic!("expected a work queue")
    };
    let at = q.columns.iter().position(|c| c.key == "refund").unwrap();
    assert_eq!(q.items.len(), 1, "{tab}");
    (q.items[0].actions.clone(), q.items[0].cells[at].value.clone())
}

/// The refunds on the page of a return, the newest first: the state, both amounts and what became of it.
async fn on_page(a: &ShippingAdmin, id: &str) -> Vec<[String; 4]> {
    let rows = rows(a, RETURN_REFUNDS, id).await.into_iter();
    rows.map(|r| std::array::from_fn(|i| r.cells[i].value.clone()))
        .collect()
}

fn error_on(outcome: InvokeOutcome) -> String {
    match outcome {
        InvokeOutcome::FieldErrors(errors) => errors.into_keys().collect::<Vec<_>>().join(","),
        other => panic!("expected field errors, got {other:?}"),
    }
}

async fn refund_rows(pool: &PgPool, id: &str) -> Vec<(i64, i64)> {
    sqlx::query_as("SELECT lines_amount, delivery_amount FROM shipping.return_refunds WHERE return_id = $1")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_form_offers_what_a_failed_refund_did_not_leave_on_the_card() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let r = received(&k, &user()).await;
    let key = press(&k, &r.id).await;
    settle(&k, &r.order_id, &key, PartialRefundOutcome::Failed).await;
    sqlx::query("INSERT INTO shipping.return_refund_card_shares VALUES ($1, 1, 40, 20)")
        .bind(&r.id)
        .execute(&pool)
        .await
        .unwrap();
    let form = form_for(&a, &r.id).await.unwrap();
    let default = |key: &str| form.fields.iter().find(|f| f.key == key).map(|f| f.default.clone());
    assert_eq!(default(FIELD_AMOUNT), Some(Some(money_of("1.10", "PLN"))));
    assert_eq!(default(FIELD_DELIVERY), None, "all of it is on the card");
    let page = on_page(&a, &r.id).await;
    assert!(page[0][3].contains("0.60 PLN of it stays on the gift card"), "{page:?}");
    let (_, changes) = state(&pool, &r.id).await;
    let whole = money_of("1.10", "PLN");
    let pressed = a
        .invoke(call(&r.id, changes as u64, &[(FIELD_AMOUNT, &whole)]))
        .await
        .unwrap();
    assert!(!matches!(pressed, InvokeOutcome::FieldErrors(_)), "it needs no reason");
    assert_eq!(refund_rows(&pool, &r.id).await, [(150, 20), (110, 0)]);
    sqlx::query("DELETE FROM shipping.return_refund_card_shares WHERE return_id = $1")
        .bind(&r.id)
        .execute(&pool)
        .await
        .unwrap();
    cleanup(&pool, &r.order_id).await;
}

/// The store parts the amount into goods and extras: the press names one sum with the pieces.
#[tokio::test(flavor = "multi_thread")]
async fn the_proposed_amount_and_its_limit_count_the_extras_of_the_pieces() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered_engraved(&k, &owner).await;
    let mut asked = request(&[(0, 1), (1, 1)]);
    asked.reason = shippingapi::ReturnReason::Damaged;
    let r = k.delivery.ask_return(owner, order.clone(), asked).await.unwrap();
    put(&pool, &r.id, REFUNDABLE).await;

    let form = form_for(&a, &r.id).await.unwrap();
    let amount = form.fields.iter().find(|f| f.key == FIELD_AMOUNT).unwrap();
    let whole = money_of("1.85", "PLN");
    assert_eq!(amount.default.as_deref(), Some(whole.as_str()));
    let above = money_of("1.86", "PLN");
    let above = a.invoke(call(&r.id, 1, &[(FIELD_AMOUNT, &above)])).await.unwrap();
    assert_eq!(error_on(above), FIELD_AMOUNT);
    let goods = money_of("1.50", "PLN");
    let goods = a.invoke(call(&r.id, 1, &[(FIELD_AMOUNT, &goods)])).await.unwrap();
    assert_eq!(error_on(goods), FIELD_TEXT, "the goods alone are less than was paid");
    let seen = SeenReturn {
        id: &r.id,
        state: REFUNDABLE,
        changes: 1,
    };
    let above = RefundAmounts {
        lines: 186,
        delivery: 0,
    };
    let refused = k.svc.press_refund(&seen, above, "ola", Some("x")).await.unwrap_err();
    assert_eq!(refused.status, opsapi::Status::Invalid);
    assert!(refund_rows(&pool, &r.id).await.is_empty());

    let pressed = a.invoke(call(&r.id, 1, &[(FIELD_AMOUNT, &whole)])).await.unwrap();
    assert!(matches!(pressed, InvokeOutcome::Ok { .. }), "{pressed:?}");
    // The store has given the extras of every piece back before, so 150 is left of the named ones.
    let refusal = PartialRefundAnswer::Refused(RefundRefusal::LinesAmount);
    k.refunds.answers.lock().unwrap().insert(order.clone(), refusal);
    work(&k, &format!("return:{}:1", r.id)).await;
    let asked = k.refunds.asked_for(&order);
    assert_eq!((asked[0].lines_amount, asked[0].lines.len()), (185, 2));
    let (actions, shown) = listed(&a, &r.id, "received").await;
    assert_eq!(actions[0], REFUND_RETURN, "a lower amount can be asked for");
    assert!(shown.contains("give back less"), "{shown}");
    cleanup(&pool, &order).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_refunds_a_received_return_from_the_queue() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let r = received(&k, &user()).await;
    let (actions, shown) = listed(&a, &r.id, "received").await;
    assert_eq!((actions[0].as_str(), shown.as_str()), (REFUND_RETURN, "—"));

    let form = form_for(&a, &r.id).await.unwrap();
    assert!(controlplane::form_spec_errors(&form).is_empty());
    assert_eq!(form.revision, Some(1));
    assert_eq!(form.reason, ReasonReq::None, "the reason would stay in the audit log");
    let full = form.fields.iter().find(|f| f.key == FIELD_AMOUNT).unwrap();
    assert_eq!(full.default.as_deref(), Some(money_of("1.50", "PLN").as_str()));
    let delivery = form.fields.iter().find(|f| f.key == FIELD_DELIVERY).unwrap();
    assert_eq!(delivery.default, None);
    assert!(delivery.help.as_deref().unwrap().contains("0.20 PLN"));

    let (all, less, more) = (
        money_of("1.50", "PLN"),
        money_of("1.00", "PLN"),
        money_of("1.51", "PLN"),
    );
    let (over, foreign) = (money_of("0.21", "PLN"), money_of("1.00", "EUR"));
    for (input, field) in [
        (vec![(FIELD_AMOUNT, less.as_str())], FIELD_TEXT),
        (vec![(FIELD_AMOUNT, &less), (FIELD_TEXT, " \r\n ")], FIELD_TEXT),
        (vec![(FIELD_AMOUNT, &less), (FIELD_TEXT, "a\u{200b}b")], FIELD_TEXT),
        (vec![(FIELD_AMOUNT, &more)], FIELD_AMOUNT),
        (vec![(FIELD_AMOUNT, &foreign), (FIELD_TEXT, "x")], FIELD_AMOUNT),
        (vec![(FIELD_TEXT, "x")], FIELD_AMOUNT),
        (vec![(FIELD_AMOUNT, &all), (FIELD_DELIVERY, &over)], FIELD_DELIVERY),
    ] {
        assert_eq!(
            error_on(a.invoke(call(&r.id, 1, &input)).await.unwrap()),
            field,
            "{input:?}"
        );
    }
    let mut mislabelled = call(&r.id, 1, &[(FIELD_AMOUNT, &all)]);
    mislabelled.entity.as_mut().unwrap().id = "another".into();
    assert!(a.invoke(mislabelled).await.is_err());
    assert!(refund_rows(&pool, &r.id).await.is_empty());

    let some = money_of("0.20", "PLN");
    let input = [
        (FIELD_AMOUNT, less.as_str()),
        (FIELD_DELIVERY, &some),
        (FIELD_TEXT, "worn"),
    ];
    match a.invoke(call(&r.id, 1, &input)).await.unwrap() {
        InvokeOutcome::Ok { message, .. } => assert!(message.contains("1.20 PLN"), "{message}"),
        other => panic!("expected the refund, got {other:?}"),
    }
    assert_eq!(refund_rows(&pool, &r.id).await, [(100, 20)]);
    let again = a.invoke(call(&r.id, 1, &input)).await.unwrap();
    assert_eq!(again, InvokeOutcome::Conflict { current_revision: 2 });
    assert_eq!(refund_rows(&pool, &r.id).await.len(), 1);
    let (actions, shown) = listed(&a, &r.id, "refund_asked").await;
    assert!(actions.is_empty(), "{actions:?}");
    assert!(shown.contains("1.20 PLN asked for"), "{shown}");
    assert!(form_for(&a, &r.id).await.is_err());
    cleanup(&pool, &r.order_id).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_says_how_far_the_refund_got() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let r = received(&k, &user()).await;
    let first = press(&k, &r.id).await;
    work(&k, &first).await;
    k.refunds.stands(&first, PartialRefundState::WaitingForOperator);
    work(&k, &first).await;
    let (_, shown) = listed(&a, &r.id, "refund_asked").await;
    assert!(shown.contains("waits for an operator"), "{shown}");
    assert!(
        shown.contains("Shop → Orders") && shown.contains(&r.order_id),
        "{shown}"
    );

    settle(&k, &r.order_id, &first, PartialRefundOutcome::Failed).await;
    let (actions, shown) = listed(&a, &r.id, "received").await;
    assert_eq!(actions[0], REFUND_RETURN);
    assert_eq!(shown, "The refund of 1.70 PLN failed, as store last reported.");

    let second = press(&k, &r.id).await;
    let refused = PartialRefundAnswer::Refused(RefundRefusal::ChargedBack);
    k.refunds.answers.lock().unwrap().insert(r.order_id.clone(), refused);
    work(&k, &second).await;
    let (_, shown) = listed(&a, &r.id, "received").await;
    assert_eq!(shown, "1.70 PLN was not refunded: the payment was charged back.");

    settle(&k, &r.order_id, &first, PartialRefundOutcome::Made).await;
    let (actions, shown) = listed(&a, &r.id, "ended").await;
    assert!(actions.is_empty());
    assert!(shown.starts_with("1.70 PLN refunded."), "{shown}");
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_refunds_the_return_and_shows_every_refund_of_it() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let r = received(&k, &owner).await;
    match page(&a, RETURN_REFUNDS, RETURN_KIND, &r.id).await.unwrap().primitive {
        Primitive::Empty { title, .. } => assert_eq!(title, "No refund asked for"),
        other => panic!("expected no refund, got {other:?}"),
    }

    // The same refund pressed on the page and in the queue at one moment.
    let (less, some) = (money_of("1.00", "PLN"), money_of("0.20", "PLN"));
    let input = [
        (FIELD_AMOUNT, less.as_str()),
        (FIELD_DELIVERY, some.as_str()),
        (FIELD_TEXT, "worn"),
    ];
    let mut from_page = call(&r.id, 1, &input);
    from_page.action = format!("page-{REFUND_RETURN}");
    let mut gate = pool.begin().await.unwrap();
    lock_user(&mut gate, &uid(&owner)).await.unwrap();
    let (x, y, ()) = tokio::join!(a.invoke(from_page), a.invoke(call(&r.id, 1, &input)), async {
        wait_parked(&pool, &owner, 2, || false).await;
        gate.commit().await.unwrap();
    });
    let both = [x.unwrap(), y.unwrap()];
    let done = both.iter().filter(|o| matches!(o, InvokeOutcome::Ok { .. })).count();
    assert_eq!(done, 1, "{both:?}");
    assert!(
        both.contains(&InvokeOutcome::Conflict { current_revision: 2 }),
        "{both:?}"
    );
    assert_eq!(refund_rows(&pool, &r.id).await, [(100, 20)]);
    let shown = on_page(&a, &r.id).await;
    assert_eq!(shown[0][..3], ["asking", "1.00 PLN", "0.20 PLN"]);
    assert!(shown[0][3].contains("store has not answered yet"), "{shown:?}");

    let first = format!("return:{}:1", r.id);
    work(&k, &first).await;
    k.refunds.stands(&first, PartialRefundState::WaitingForOperator);
    work(&k, &first).await;
    let parked = on_page(&a, &r.id).await.remove(0);
    assert_eq!(parked[0], "parked");
    assert!(
        parked[3].contains("Shop → Orders") && parked[3].contains(&r.order_id),
        "{parked:?}"
    );

    settle(&k, &r.order_id, &first, PartialRefundOutcome::Failed).await;
    let second = press(&k, &r.id).await;
    let refused = PartialRefundAnswer::Refused(RefundRefusal::ChargedBack);
    k.refunds.answers.lock().unwrap().insert(r.order_id.clone(), refused);
    work(&k, &second).await;
    let third = press(&k, &r.id).await;
    settle(&k, &r.order_id, &third, PartialRefundOutcome::Made).await;
    let all = |state: &str, what: &str| [state, "1.50 PLN", "0.20 PLN", what].map(String::from);
    assert_eq!(
        on_page(&a, &r.id).await,
        [
            all("made", "1.70 PLN refunded."),
            all("refused", "1.70 PLN was not refunded: the payment was charged back."),
            all("failed", "The refund of 1.70 PLN failed, as store last reported."),
        ]
    );
    assert!(rows(&a, RETURN_MOVES, &r.id).await[0].actions.is_empty());
    cleanup(&pool, &r.order_id).await;
    drop_database(&shared, database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_users_return_is_refunded_without_asking_for_a_text() {
    let Some(pool) = test_pool().await else { return };
    let _guard = DB_LOCK.lock().await;
    let k = kit(&pool).await;
    quiet(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let r = received(&k, &owner).await;
    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&owner)).await.unwrap();
    purge.commit().await.unwrap();
    let form = form_for(&a, &r.id).await.unwrap();
    assert!(form.fields.iter().all(|f| f.key != FIELD_TEXT));
    let less = money_of("1.00", "PLN");
    let outcome = a.invoke(call(&r.id, 1, &[(FIELD_AMOUNT, &less)])).await.unwrap();
    assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
    assert_eq!(state(&pool, &r.id).await, ("refund_asked".into(), 2));
    cleanup(&pool, &r.order_id).await;
}

#[test]
fn an_amount_is_read_in_the_units_of_its_currency() {
    for (raw, currency, minor) in [
        ("1.5", "PLN", Some(150)),
        ("1.05", "PLN", Some(105)),
        ("0", "PLN", Some(0)),
        ("7", "JPY", Some(7)),
        ("1.234", "KWD", Some(1234)),
        ("7.5", "JPY", None),
        ("1.005", "PLN", None),
        ("-1", "PLN", None),
        ("1,50", "PLN", None),
        ("", "PLN", None),
        ("92233720368547758.08", "PLN", None),
    ] {
        assert_eq!(typed_minor(raw, currency), minor, "{raw} {currency}");
    }
}
