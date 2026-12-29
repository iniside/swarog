use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{LineExtra, Order, CHECKOUT_KEY_USED};
use storeevents::RefundReason;

use super::tests::no_text;
use crate::checkout_code_tests::{cart, conflict, pid, quote, refused, wait_blocked_by};
use crate::company_approval_purge::purge_user;
use crate::extra_offers::tests::put;
use crate::order_delivery::tests::paid_event;
use crate::order_tests::{line, order, payment, user};
use crate::orders::CheckoutRequest;
use crate::product_sets::tests as sets;
use crate::promo_codes::tests::{add, settings as code_settings};
use crate::quote::extras_tests::{extra, on, with};
use crate::vat::tests::Kit;
use crate::{PaidOutcome, ReversalOutcome, VerifiedReversal};

/// With the tables of the events, which a paid order writes.
pub(crate) async fn kit() -> Option<Kit> {
    let k = Kit::new().await?;
    let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    Some(k)
}

/// The stored payload of the order's one event of `topic`.
async fn payload(pool: &PgPool, topic: &str, order_id: &str) -> serde_json::Value {
    let payload: String = sqlx::query_scalar(
        "SELECT payload::text FROM asyncevents.events WHERE topic = $1 AND payload->>'order_id' = $2",
    )
    .bind(topic)
    .bind(order_id)
    .fetch_one(pool)
    .await
    .unwrap();
    serde_json::from_str(&payload).unwrap()
}

/// Key, price, text and whether the right to return is gone, of each extra of a line.
fn told(line: &storeapi::OrderLine) -> Vec<(&str, i64, Option<&str>, bool)> {
    let extras = line.extras.iter();
    extras
        .map(|e| (e.key.as_str(), e.unit_price, e.text.as_deref(), e.no_return))
        .collect()
}

/// The extras of every line as the event has to tell them.
fn announced(o: &Order) -> Vec<(u32, Vec<storeevents::LineExtra>)> {
    let of_line = |l: &storeapi::OrderLine| {
        let extras = l.extras.iter().map(|e| storeevents::LineExtra {
            key: e.key.clone(),
            unit_price: e.unit_price,
            erp_ref: (e.key == "engraving").then(|| "ENGRAVING".to_owned()),
            has_text: e.text.is_some(),
        });
        (l.index, extras.collect())
    };
    o.lines.iter().map(of_line).collect()
}

fn of_event(lines: Vec<storeevents::Line>) -> Vec<(u32, Vec<storeevents::LineExtra>)> {
    lines.into_iter().map(|l| (l.index, l.extras)).collect()
}

fn engraved(text: &str) -> LineExtra {
    extra("engraving", Some(text))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_with_a_set_and_a_code_tells_its_extras_in_the_answer_and_the_events() {
    let Some(k) = kit().await else { return };
    k.courier_rate(1, Some(2_300)).await;
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, Some(2_300)).await;
    let book = k.product("book", 1_000, Some(500)).await;
    sets::add(svc, &sets::settings(10, &[&[&knife], &[&book]])).await;
    add(svc, "TENTH", &code_settings(10)).await;
    put(svc, "engraving", None, &on(4_900)).await;
    put(svc, "wrap", None, &no_text(900)).await;
    put(svc, "card", None, &no_text(0)).await;
    let lines = [
        with(&knife, 3, &[engraved("Ala"), extra("wrap", None)]),
        with(&book, 1, &[extra("card", None)]),
    ];
    let method = Some(k.s.courier.as_str());
    let quoted = quote(&k.s, &lines, Some("TENTH"), method).await.unwrap();
    let request = cart(&lines, Some("TENTH"), method, quoted.total);
    let o = k.buy(&user(), &request).await.unwrap();

    assert_eq!((o.sets.len(), o.code.is_some(), o.lines.len()), (1, true, 3));
    assert_eq!(o.extras_total, Some(3 * (4_900 + 900)));
    let delivery = o.delivery.as_ref().unwrap().price;
    assert_eq!(
        o.total,
        o.lines_total.unwrap() + o.extras_total.unwrap() + delivery,
        "goods, extras and delivery"
    );
    assert_eq!(o.vat.as_ref().map(|vat| vat.gross), Some(o.total));
    assert_eq!(o.vat, quoted.vat);
    let of_knife = vec![("wrap", 900, None, false), ("engraving", 4_900, Some("Ala"), true)];
    for l in &o.lines {
        let card = vec![("card", 0, None, false)];
        assert_eq!(told(l), if l.product_id == knife { of_knife.clone() } else { card });
    }

    let fact = payment(&o);
    assert_eq!(svc.mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Paid);
    let paid = paid_event(&k.pool, &o.id).await;
    let sum: i64 = paid
        .lines
        .iter()
        .map(|l| l.quantity * (l.unit_price + l.extras.iter().map(|e| e.unit_price).sum::<i64>()))
        .sum();
    assert_eq!((paid.total, sum + paid.delivery.unwrap().price), (o.total, o.total));
    assert_eq!(of_event(paid.lines), announced(&o));
    let back = VerifiedReversal {
        order_id: o.id.clone(),
        provider: fact.provider,
        payment_ref: fact.payment_ref,
        reversal_ref: "back".into(),
        reason: RefundReason::Refund,
    };
    assert_eq!(svc.apply_reversal(&back).await.unwrap(), ReversalOutcome::Reversed);
    let refunded = payload(&k.pool, "store.order_refunded", &o.id).await;
    assert!(!refunded.to_string().contains("Ala"));
    let refunded: storeevents::OrderRefunded = serde_json::from_value(refunded).unwrap();
    assert_eq!(of_event(refunded.lines), announced(&o));
    let paid = payload(&k.pool, "store.order_paid", &o.id).await;
    assert!(!paid.to_string().contains("Ala"));

    let free = k.shown(&[with(&book, 1, &[extra("card", None)])]).await;
    let free = k.buy(&user(), &free).await.unwrap();
    assert_eq!(free.extras_total, Some(0), "it has an extra");
    let plain = k.buy(&user(), &k.shown(&[line(&book, 1)]).await).await.unwrap();
    assert_eq!((plain.extras_total, plain.vat), (None, free.vat));
    svc.mark_paid(payment(&order(svc, &plain.id).await)).await.unwrap();
    let paid = payload(&k.pool, "store.order_paid", &plain.id).await;
    assert_eq!(paid["lines"][0].get("extras"), None);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gift_card_pays_a_part_of_the_extras_too() {
    let Some(k) = kit().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, None).await;
    put(svc, "engraving", None, &on(4_900)).await;
    let request = k.shown(&[with(&knife, 1, &[engraved("Ala")])]).await;
    let o = k.buy(&user(), &request).await.unwrap();
    let whole = 4_000 + 4_900 + o.delivery.as_ref().unwrap().price;
    // More than the goods, so a part of it is for the engraving.
    let on_card = 6_000;
    sqlx::query(
        "INSERT INTO store.order_cards (order_id, user_id, card_id, currency, state, at_most, least_left, amount) \
         SELECT id, user_id, 'c', currency, 'held', total, 200, $2 FROM store.orders WHERE id = $1",
    )
    .bind(&o.id)
    .bind(on_card)
    .execute(&k.pool)
    .await
    .unwrap();

    let carded = order(svc, &o.id).await;
    let left = carded.card.as_ref().unwrap().left_to_pay;
    assert_eq!((carded.total, left), (whole, whole - on_card));
    assert_eq!((carded.lines_total, carded.extras_total), (Some(4_000), Some(4_900)));
    let mut fact = payment(&o);
    fact.amount = left;
    assert_eq!(svc.mark_paid(fact).await.unwrap(), PaidOutcome::Paid);
    let paid = paid_event(&k.pool, &o.id).await;
    assert_eq!(paid.total, whole, "with what the card pays");
    assert_eq!(of_event(paid.lines), announced(&o));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_texts_of_a_deleted_account_go_and_its_orders_stay() {
    let Some(k) = kit().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 4_000, None).await;
    put(svc, "engraving", None, &on(4_900)).await;
    put(svc, "wrap", None, &no_text(900)).await;
    let (who, other) = (user(), user());
    let mine = [
        with(&knife, 1, &[engraved("Ala"), extra("wrap", None)]),
        with(&knife, 1, &[engraved("Ola"), extra("wrap", None)]),
    ];
    let request = k.shown(&mine).await;
    let before = k.buy(&who, &request).await.unwrap();
    let theirs = [with(&knife, 1, &[engraved("Ela")])];
    let theirs = k.buy(&other, &k.shown(&theirs).await).await.unwrap();

    // A checkout that is not committed yet when the deletion comes.
    let beside = k.shown(&[with(&knife, 1, &[engraved("Iza")])]).await;
    let mut tx = k.pool.begin().await.unwrap();
    let holder = pid(&mut tx).await;
    let user_id = who.user_id().unwrap().to_owned();
    let beside = svc.create_pending_on(&mut tx, &user_id, &beside, None).await.unwrap();
    let beside = beside.expect("its key is new");
    let purge = tokio::spawn({
        let pool = k.pool.clone();
        async move { purge_user(&mut pool.acquire().await.unwrap(), &user_id).await }
    });
    wait_blocked_by(&k.pool, holder).await;
    tx.commit().await.unwrap();
    purge.await.unwrap().unwrap();

    let left: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT x.extra_key, x.text FROM store.order_line_extras x JOIN store.orders o ON o.id = x.order_id \
          WHERE o.user_id = $1 ORDER BY 1",
    )
    .bind(who.user_id())
    .fetch_all(&k.pool)
    .await
    .unwrap();
    let emptied = ("engraving".to_owned(), Some(String::new()));
    let wrap = ("wrap".to_owned(), None);
    assert_eq!(left, [emptied.clone(), emptied.clone(), emptied, wrap.clone(), wrap]);
    assert_eq!(
        told(&order(svc, &beside).await.lines[0]),
        [("engraving", 4_900, None, true)]
    );
    let mut wanted = before.clone();
    for e in wanted.lines.iter_mut().flat_map(|l| &mut l.extras) {
        e.text = None;
    }
    let after = order(svc, &before.id).await;
    assert_eq!(after, wanted, "nothing but the texts is gone");
    assert_eq!(order(svc, &theirs.id).await, theirs);

    // Whoever makes the pieces still learns that something was to be engraved.
    assert_eq!(svc.mark_paid(payment(&after)).await.unwrap(), PaidOutcome::Paid);
    let paid = paid_event(&k.pool, &before.id).await;
    assert_eq!(of_event(paid.lines), announced(&before));

    repeats_after_the_deletion(&k, &who, &request, &before).await;
    k.close().await;
}

async fn repeats_after_the_deletion(k: &Kit, who: &Identity, request: &CheckoutRequest, made: &Order) {
    assert_eq!(k.buy(who, request).await.unwrap().id, made.id);
    let mut bare = request.clone();
    bare.lines[1].extras.remove(0);
    assert_eq!(refused(k.buy(who, &bare).await), conflict(CHECKOUT_KEY_USED));
    let anew = CheckoutRequest {
        key: "another".into(),
        ..request.clone()
    };
    assert_eq!(k.buy(who, &anew).await.unwrap_err().status, Status::Forbidden);
}
