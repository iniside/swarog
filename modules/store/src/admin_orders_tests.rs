use std::sync::Arc;

use storeapi::{OrderProblems, ProblemAnswer, ProblemChoice};
use testdb::test_pool;

use super::*;
use crate::admin::tests::{admin, mismatch, pending_order, query, table};
use crate::order_tests::{cleanup, fed_product, level, line, paid_order, wired, Wired};
use crate::tests::{unique, DB_LOCK};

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
