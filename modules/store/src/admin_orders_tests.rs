use std::sync::Arc;

use paymentsapi::ChargeState;
use storeapi::{OrderProblems, ProblemAnswer, ProblemChoice};
use testdb::test_pool;

use super::*;
use crate::admin::tests::{admin, mismatch, pending_order, query, table};
use crate::checkout_code_tests::cart;
use crate::company_approval_purge::purge_user;
use crate::extra_offers::tests::put;
use crate::extra_offers::ExtraSettings;
use crate::order_cards::tests::put_card;
use crate::order_company::tests::{bistro, keep};
use crate::order_extras::tests::no_text;
use crate::order_tests::{cleanup, fed_product, level, line, order, paid_order, payment, user, wired, Wired};
use crate::payment_methods::tests::Kit as Payments;
use crate::quote::extras_tests::{extra, on, with};
use crate::recurring::tests::{opened, wanted};
use crate::recurring_charges::tests::World;
use crate::tests::{unique, DB_LOCK};
use crate::vat::tests::Kit;

/// A paid order whose product ran out, and its owner.
async fn short_order(w: &Wired, pool: &sqlx::PgPool) -> (String, String) {
    let source = unique("f");
    let (product, sku) = fed_product(&w.svc, pool, &source, 5).await;
    let order = paid_order(&w.svc, vec![line(&product, 1)]).await;
    w.svc
        .set_stock(source, vec![level(&sku, 0, 2)], Vec::new())
        .await
        .unwrap();
    (order.id, order.user_id)
}

async fn choose(w: &Wired, order: &(String, String), choice: ProblemChoice) {
    let problems: Arc<dyn OrderProblems> = w.svc.clone();
    let answer = problems
        .choose_on_problem(order.1.clone(), order.0.clone(), choice)
        .await
        .unwrap();
    assert!(matches!(answer, ProblemAnswer::Accepted(_)), "{answer:?}");
}

/// The order's queue row under `tab`, narrowed to waiting customers when `waiting`.
async fn listed(a: &StoreAdmin, id: &str, tab: &str, waiting: bool) -> Option<QueueItem> {
    let mut q = query(ORDERS, Some(id), Some(tab));
    if waiting {
        q.params.insert(FILTER_CUSTOMER.into(), CUSTOMER_WAITS.into());
    }
    match a.panel(q).await.unwrap().primitive {
        Primitive::WorkQueue(queue) => queue.items.into_iter().find(|i| i.id == id),
        other => panic!("expected a work queue, got {other:?}"),
    }
}

fn shown(cell: &Cell) -> Vec<String> {
    let cells = std::iter::once(cell).chain(&cell.more);
    cells.map(|c| c.value.clone()).collect()
}

fn says(item: &QueueItem, label: &str) -> bool {
    let all: Vec<String> = item.cells.iter().flat_map(shown).collect();
    let at = all.iter().position(|v| v == label);
    at.is_some_and(|at| all[at + 1].starts_with("chosen 2"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_shows_the_choice_and_filters_the_waiting() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let waits = short_order(&w, &pool).await;
    let refunds = short_order(&w, &pool).await;
    let silent = short_order(&w, &pool).await;
    choose(&w, &waits, ProblemChoice::Wait).await;
    choose(&w, &refunds, ProblemChoice::Refund).await;

    let item = listed(&a, &waits.0, "attention", true).await.expect("it waits");
    assert!(says(&item, "customer waits"), "{item:?}");
    assert_eq!(item.actions, vec![REFUND.to_string()]);
    let item = listed(&a, &refunds.0, "attention", false).await.expect("still marked");
    assert!(says(&item, "customer asked for money back"), "{item:?}");
    assert!(listed(&a, &refunds.0, "attention", true).await.is_none());
    assert!(listed(&a, &silent.0, "attention", false).await.is_some());
    assert!(listed(&a, &silent.0, "attention", true).await.is_none());

    // The row of the choice stays after the refund.
    sqlx::query("UPDATE store.orders SET state = 'refunded' WHERE id = $1")
        .bind(&waits.0)
        .execute(&pool)
        .await
        .unwrap();
    let item = listed(&a, &waits.0, "closed", false).await.expect("refunded");
    assert!(says(&item, "customer chose to wait"), "{item:?}");
    assert!(listed(&a, &waits.0, "closed", true).await.is_none());

    for (id, _) in [waits, refunds, silent] {
        cleanup(&pool, &id).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatch_the_customer_asked_back_says_so() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let a = admin(&w.svc, &pool, None);
    let asked_order = pending_order(&w.svc, &pool).await;
    let asked = mismatch(&pool, &asked_order).await;
    let held_order = pending_order(&w.svc, &pool).await;
    let held = mismatch(&pool, &held_order).await;
    let user: String = sqlx::query_scalar("SELECT user_id FROM store.orders WHERE id = $1")
        .bind(&asked_order)
        .fetch_one(&pool)
        .await
        .unwrap();
    choose(&w, &(asked_order.clone(), user), ProblemChoice::ReturnMismatched).await;

    let rows = table(a.panel(query(MISMATCHES, None, None)).await.unwrap()).rows;
    let why = |payment_ref: &str| {
        let item = format!("fake:{payment_ref}");
        let row = rows.iter().find(|r| r.item.as_deref() == Some(item.as_str()));
        let row = row.expect("the mismatch is listed");
        assert_eq!(row.actions, vec![REFUND_PAYMENT.to_string()]);
        shown(&row.cells[3])
    };
    let said = why(&asked);
    assert_eq!(said[1], "customer asked for it back", "{said:?}");
    assert!(said[2].starts_with("asked 2"), "{said:?}");
    assert_eq!(why(&held).len(), 1);

    cleanup(&pool, &asked_order).await;
    cleanup(&pool, &held_order).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_shows_the_company_it_is_for_and_its_vat() {
    let Some(k) = Kit::new().await else { return };
    let a = admin(k.s.svc(), &k.pool, None);
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let book = k.product("book", 1_050, Some(550)).await;
    let lines = [line(&pan, 2), line(&book, 1)];
    let bought = || cart(&lines, None, Some(&k.s.courier), 5_410);
    let unrated = k.s.svc().checkout(user(), bought()).await.unwrap();
    k.courier_rate(1, Some(2_300)).await;
    let made = k.s.svc().checkout(user(), bought()).await.unwrap();
    keep(&k, &made.id, &bistro()).await;

    let cells = listed(&a, &made.id, "pending", false).await.expect("listed").cells;
    let who = [
        made.user_id.as_str(),
        "for Bistro",
        "NIP 5260250274",
        "ul. Prosta 1, lok. 2, 00-001 Warszawa, PL",
    ];
    assert_eq!(shown(&cells[1]), who);
    // 2460 and the courier's 1900 at 23 %, 1050 at 5.5 %.
    let total = [
        "54.10 XTS",
        "lines 35.10 XTS",
        "net 45.40 XTS",
        "VAT 23.00 %: 8.15 XTS",
        "VAT 5.50 %: 0.55 XTS",
    ];
    assert_eq!(shown(&cells[5]), total);

    let cells = listed(&a, &unrated.id, "pending", false).await.expect("listed").cells;
    assert_eq!(shown(&cells[1]), [unrated.user_id.as_str()], "a private order");
    assert_eq!(shown(&cells[5]), total[..2], "the courier had no rate");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_shows_its_extras_with_their_texts_and_counts_them() {
    let Some(k) = Kit::new().await else { return };
    k.courier_rate(1, Some(2_300)).await;
    let (svc, a) = (k.s.svc(), admin(k.s.svc(), &k.pool, None));
    let knife = k.product("knife", 4_000, Some(2_300)).await;
    let wrap = ExtraSettings {
        name_en: "Gift wrap".into(),
        ..no_text(900)
    };
    put(svc, "engraving", None, &on(4_900)).await;
    put(svc, "wrap", None, &wrap).await;
    let lines = [with(&knife, 2, &[extra("engraving", Some("Ala")), extra("wrap", None)])];
    let request = k.shown(&lines).await;
    let made = k.buy(&user(), &request).await.unwrap();

    // 98.00, the goods and the courier's 19.00 at 23 %, 18.00 at 8 %.
    let mut total = [
        "215.00 XTS",
        "lines 80.00 XTS",
        "extras 116.00 XTS",
        "2 × knife: Gift wrap 18.00 XTS",
        "2 × knife: Engraving 98.00 XTS, text: Ala",
        "net 176.83 XTS",
        "VAT 23.00 %: 36.84 XTS",
        "VAT 8.00 %: 1.33 XTS",
    ];
    let cells = listed(&a, &made.id, "pending", false).await.expect("listed").cells;
    assert_eq!(shown(&cells[5]), total);
    let vat = made.vat.expect("every rate is known");
    assert_eq!((vat.net, vat.vat), (17_683, 3_684 + 133));

    purge_user(&mut k.pool.acquire().await.unwrap(), &made.user_id)
        .await
        .unwrap();
    total[4] = "2 × knife: Engraving 98.00 XTS, its text went with the account";
    let cells = listed(&a, &made.id, "pending", false).await.expect("listed").cells;
    assert_eq!(shown(&cells[5]), total);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_of_a_subscription_says_so() {
    let Some(k) = Kit::new().await else { return };
    let a = admin(k.s.svc(), &k.pool, None);
    let pan = k.product("pan", 1_000, None).await;
    let made = opened(&k, &wanted(&k, &pan, 1, 10)).await;
    let cells = listed(&a, &made.id, "pending", false).await.expect("listed").cells;
    assert_eq!(shown(&cells[5]), ["28.00 XTS", "lines 9.00 XTS", "subscription -10%"]);
    k.close().await;
}

/// The search names no tab, as a link from another page: the order is found under the tab of its state.
#[tokio::test(flavor = "multi_thread")]
async fn the_charge_of_an_order_and_its_last_error_are_shown_until_it_ends() {
    let Some(w) = World::new().await else { return };
    let a = admin(w.k.s.svc(), &w.k.pool, None);
    let o = w.charging().await;
    let shows = async || {
        let body = a.panel(query(ORDERS, Some(&o.id), None)).await.unwrap();
        let Primitive::WorkQueue(mut queue) = body.primitive else {
            panic!("expected a work queue");
        };
        let mut cells = shown(&queue.items.remove(0).cells[6]);
        cells.retain(|c| !c.starts_with("asked 2"));
        (queue.selected, cells)
    };
    let charged = "the saved card is being charged".to_string();
    assert_eq!(shows().await, ("pending".to_string(), vec![charged.clone()]));

    w.bank.set_away(true);
    w.work().await;
    let (_, cells) = shows().await;
    assert_eq!((cells.len(), &cells[0]), (2, &charged));
    assert!(cells[1].starts_with("last error of the charge: "), "{cells:?}");

    w.bank.set_away(false);
    w.bank.ends(&o.id, ChargeState::Succeeded);
    w.told(&o).await;
    let paid = format!("payments:{}", o.id);
    let (tab, cells) = shows().await;
    assert_eq!((tab.as_str(), cells), ("paid", vec![paid, "paid by card".to_string()]));
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_operator_reads_what_was_due_beside_a_card() {
    let Some(k) = Payments::new().await else { return };
    let a = admin(k.svc(), &k.pool, None);
    let mut said = Vec::new();
    for carded in [false, true] {
        let p = k.placed().await;
        if carded {
            put_card(&k, &p, "held", Some(1_800)).await;
        }
        let wrong = mismatch(&k.pool, &p.id).await;
        let rows = table(a.panel(query(MISMATCHES, None, None)).await.unwrap()).rows;
        let item = format!("fake:{wrong}");
        let row = rows.iter().find(|r| r.item.as_deref() == Some(item.as_str())).unwrap();
        said.extend(shown(&row.cells[3]));

        let mut fact = payment(&order(k.svc(), &p.id).await);
        fact.amount -= if carded { 1_800 } else { 0 };
        let worth = fact.amount;
        assert_eq!(k.svc().mark_paid(fact).await.unwrap(), crate::PaidOutcome::Paid);
        assert_eq!(a.refund_target(&p.id).await.unwrap().amount, worth);
    }
    assert_eq!(
        said,
        [
            "amount 1.01 PLN paid, order total 50.00 PLN",
            "amount 1.01 PLN paid, 32.00 PLN due beside the gift card",
        ]
    );
    k.close().await;
}
