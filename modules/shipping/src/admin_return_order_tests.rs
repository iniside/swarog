use std::sync::atomic::Ordering;

use controlplane::{decode_money, encode_field, FieldValue};
use opsapi::{Identity, Status};
use shippingapi::{OrderReturn, ReturnReason};
use sqlx::PgPool;
use testdb::test_pool;

use super::return_page::tests::{rows, shown};
use super::return_refund::{FIELD_AMOUNT, REFUND_RETURN};
use super::returns::{action_of, FIELD_STATE, FIELD_TEXT, RETURN_KIND};
use super::*;
use crate::projection;
use crate::return_extras_tests::{delivered_engraved, engraved};
use crate::returns_operator::ReturnMove;
use crate::returns_tests::{put, request, store_has};
use crate::tests::{drop_database, kit, own_database, uid, user, Kit};

async fn form_for(a: &ShippingAdmin, action: &str, id: &str) -> FormSpec {
    let call = PrepareCall {
        module: MODULE.into(),
        action: action.into(),
        entity: None,
        item: Some(id.into()),
        items: Vec::new(),
        operator: "ola".into(),
    };
    match a.prepare(call).await.unwrap() {
        Then::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    }
}

/// The products of a form and what is said about them.
fn products(form: &FormSpec) -> (&str, Option<&str>) {
    let field = form.fields.iter().find(|f| f.key == "products").unwrap();
    assert!(field.readonly);
    (field.default.as_deref().unwrap(), field.help.as_deref())
}

async fn extras_on_page(a: &ShippingAdmin, id: &str) -> Vec<String> {
    let rows = rows(a, RETURN_LINES, id).await.into_iter();
    rows.map(|r| r.cells[2].value.clone()).collect()
}

async fn returned(k: &Kit, owner: &Identity, order: &str, pieces: &[(u32, i64)], state: &str) -> OrderReturn {
    let mut asked = request(pieces);
    asked.reason = ReturnReason::Damaged;
    let made = k.delivery.ask_return(owner.clone(), order.into(), asked).await.unwrap();
    put(&k.pool, &made.id, state).await;
    made
}

/// Store has the engraved order with so much given back by partial refunds.
fn given_back(k: &Kit, order_id: &str, owner: &Identity, sum: i64) {
    let mut order = engraved(order_id, owner);
    order.refunded_in_parts = Some(sum);
    store_has(k, order_id, Ok(order));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_and_every_form_name_the_extras_with_their_texts() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();
    let order = delivered_engraved(&k, &owner).await;
    let r = returned(&k, &owner, &order, &[(0, 1), (1, 1)], "requested").await;
    let forms = [
        (action_of(ReturnMove::Accept), "requested"),
        (action_of(ReturnMove::Receive), "accepted"),
        (REFUND_RETURN, "received"),
    ];
    let check = async |lines: &str, help: Option<&str>| {
        for (action, state) in forms {
            put(&pool, &r.id, state).await;
            let form = form_for(&a, action, &r.id).await;
            assert_eq!(products(&form), (lines, help), "{action}");
            assert!(controlplane::form_spec_errors(&form).is_empty(), "{action}");
        }
    };

    check("1 × Pan 0, Gift wrap, Engraving \"Anna\"\n1 × Pan 1, Gift wrap", None).await;
    assert_eq!(
        extras_on_page(&a, &r.id).await,
        ["Gift wrap, Engraving \"Anna\"", "Gift wrap"]
    );

    // An older or absent store, and one that never answers: everything still opens and says what is missing.
    let away = Err(Error::new(Status::Unavailable, "scripted answer"));
    store_has(&k, &order, away);
    check("1 × Pan 0\n1 × Pan 1", Some(EXTRAS_UNREAD)).await;
    k.orders.silent.store(true, Ordering::Relaxed);
    assert_eq!(extras_on_page(&a, &r.id).await, ["not known now", "not known now"]);
    let foot = shown(&a, RETURN_LINES, &r.id).await.foot.unwrap();
    assert!(foot.contains(EXTRAS_UNREAD), "{foot}");
    k.orders.silent.store(false, Ordering::Relaxed);

    // Store still has the text: its own purge has not run yet.
    store_has(&k, &order, Ok(engraved(&order, &owner)));
    let mut purge = pool.begin().await.unwrap();
    projection::plant_purged_user(&mut purge, &uid(&owner)).await.unwrap();
    purge.commit().await.unwrap();
    check(
        "1 × Pan 0, Gift wrap, Engraving\n1 × Pan 1, Gift wrap",
        Some(EXTRA_TEXTS_GONE),
    )
    .await;
    assert_eq!(extras_on_page(&a, &r.id).await, ["Gift wrap, Engraving", "Gift wrap"]);
    let foot = shown(&a, RETURN_LINES, &r.id).await.foot.unwrap();
    assert!(foot.contains(EXTRA_TEXTS_GONE), "{foot}");
    drop_database(&shared, database, pool).await;
}

/// The amount proposed for the products, whether a reason must be written, and the note of the form.
async fn proposed(a: &ShippingAdmin, id: &str) -> (String, bool, String) {
    let form = form_for(a, REFUND_RETURN, id).await;
    let field = |key: &str| form.fields.iter().find(|f| f.key == key).unwrap();
    let (amount, currency) = decode_money(field(FIELD_AMOUNT).default.as_deref().unwrap()).unwrap();
    assert_eq!(currency, "PLN");
    (amount, field(FIELD_TEXT).required, form.note.unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_refund_form_says_what_was_given_back_outside_the_returns() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let k = kit(&pool).await;
    let a = ShippingAdmin::new(k.svc.clone());
    let owner = user();

    // One piece of line 0 stays with the customer: the money may have been for it.
    let order = delivered_engraved(&k, &owner).await;
    given_back(&k, &order, &owner, 30);
    let part = returned(&k, &owner, &order, &[(0, 1), (1, 1)], "received").await;
    let (amount, required, note) = proposed(&a, &part.id).await;
    assert_eq!((amount.as_str(), required), ("1.85", false));
    assert!(note.contains("0.30 PLN of this order was already given back"), "{note}");
    assert!(note.contains("give back that much less"), "{note}");

    // All that was paid is in the return, so what is left of the payment is what is left for it.
    let order = delivered_engraved(&k, &owner).await;
    given_back(&k, &order, &owner, 30);
    let whole = returned(&k, &owner, &order, &[(0, 2), (1, 1)], "received").await;
    let (amount, required, note) = proposed(&a, &whole.id).await;
    assert_eq!((amount.as_str(), required), ("2.85", true));
    assert!(note.contains("what is left of the payment"), "{note}");
    let press = |text: &[(&str, &str)]| {
        let money = FieldValue::Money {
            amount: "2.85".into(),
            currency: "PLN".into(),
        };
        let mut input = BTreeMap::from([
            (FIELD_STATE.to_string(), "received".to_string()),
            (
                FIELD_AMOUNT.to_string(),
                encode_field(&FieldKind::Money(vec!["PLN".into()]), &money),
            ),
        ]);
        input.extend(text.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        a.invoke(InvokeCall {
            module: MODULE.into(),
            action: REFUND_RETURN.into(),
            entity: Some(EntityRef {
                kind: RETURN_KIND.into(),
                id: whole.id.clone(),
            }),
            input,
            expected_revision: Some(1),
            reason: None,
            operator: "ola".into(),
            item: Some(whole.id.clone()),
            items: Vec::new(),
            request_id: Some("r1".into()),
        })
    };
    assert!(matches!(press(&[]).await.unwrap(), InvokeOutcome::FieldErrors(_)));
    let words = [(FIELD_TEXT, "The engraving was given back before")];
    assert!(matches!(press(&words).await.unwrap(), InvokeOutcome::Ok { .. }));

    // What a return of the order gave back is not money of somebody else's.
    let order = delivered_engraved(&k, &owner).await;
    let first = returned(&k, &owner, &order, &[(1, 1)], "refunded").await;
    made(&pool, &first.id, 55).await;
    given_back(&k, &order, &owner, 55);
    let second = returned(&k, &owner, &order, &[(0, 2)], "received").await;
    let (amount, required, note) = proposed(&a, &second.id).await;
    assert_eq!((amount.as_str(), required), ("2.60", false));
    assert!(!note.contains("already given back"), "{note}");

    store_has(&k, &order, Err(Error::new(Status::Unavailable, "scripted answer")));
    let (amount, _, note) = proposed(&a, &second.id).await;
    assert_eq!(amount, "2.60");
    assert!(note.contains("it is not known here"), "{note}");
    drop_database(&shared, database, pool).await;
}

/// The return has a made refund of so much.
async fn made(pool: &PgPool, return_id: &str, sum: i64) {
    sqlx::query(
        "INSERT INTO shipping.return_refunds (return_id, press, request_key, lines_amount, delivery_amount, state) \
         VALUES ($1, 1, 'key-' || $1, $2, 0, 'made')",
    )
    .bind(return_id)
    .bind(sum)
    .execute(pool)
    .await
    .unwrap();
}
