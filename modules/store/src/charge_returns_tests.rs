use std::sync::atomic::Ordering;

use paymentsapi::{ChargeState, DisputeState, RefundState};
use storeapi::{AttentionReason, Order, OrderState, RecurringCharge, RecurringGiveUp};

use super::*;
use crate::company_approval_purge::purge_user;
use crate::order_delivery::tests::PRICE;
use crate::order_tests::{order, payment, reasons};
use crate::partial_refund_tests::{ask, state_of};
use crate::payment_tests::job_state;
use crate::recurring_charges::tests::World;
use crate::refunds::MAX_JOB_ATTEMPTS;
use crate::returned_payments_tests::{refunded_events, returned};
use crate::PaidOutcome;

const TOTAL: i64 = 900 + PRICE;

async fn job(w: &World, o: &Order) -> Option<String> {
    job_state(&w.k.pool, "refund", &o.id).await
}

async fn events(w: &World, o: &Order) -> i64 {
    refunded_events(&w.k.pool, &o.id).await
}

async fn problems(w: &World, o: &Order) -> Vec<String> {
    let open = w.svc().open_refund_problems(&o.id).await.unwrap();
    open.problems.into_iter().map(|p| p.kind).collect()
}

async fn attention(w: &World, o: &Order) -> Vec<AttentionReason> {
    reasons(&order(w.svc(), &o.id).await)
}

async fn reversal_refs(w: &World, o: &Order) -> Vec<(String, String)> {
    sqlx::query_as("SELECT reason, reversal_ref FROM store.order_reversals WHERE order_id = $1 ORDER BY reason")
        .bind(&o.id)
        .fetch_all(&w.k.pool)
        .await
        .unwrap()
}

async fn delete_account(w: &World, o: &Order) {
    let mut conn = w.k.pool.acquire().await.unwrap();
    purge_user(&mut conn, &o.user_id).await.unwrap();
}

/// An order given up whose charge was paid all the same.
async fn paid_too_late(w: &World) -> Order {
    let o = w.charging().await;
    assert_eq!(w.give_up(&o).await, RecurringGiveUp::GivenUp);
    w.bank.put(&o.id, |c| c.paid_late = true);
    w.told(&o).await;
    assert_eq!(job(w, &o).await.as_deref(), Some("pending"));
    o
}

#[tokio::test(flavor = "multi_thread")]
async fn a_charged_order_is_given_back_whole_once() {
    let Some(w) = World::new().await else { return };
    let o = w.paid().await;
    w.svc().request_refund(&o.id).await.unwrap();
    for _ in 0..2 {
        w.give_back().await;
    }
    let asked = w.bank.refunds(&o.id);
    assert_eq!((asked.len(), asked[0].amount), (1, TOTAL));
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Paid, 0));

    w.bank.turn(&o.id, RefundState::Waiting, RefundState::Made);
    for _ in 0..2 {
        w.told(&o).await;
        w.give_back().await;
    }
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Refunded, 1));
    assert_eq!(job(&w, &o).await.as_deref(), Some("done"));
    let kept = ("refund".to_owned(), format!("re-{}-0", o.id));
    assert_eq!(reversal_refs(&w, &o).await, [kept]);
    assert!(attention(&w, &o).await.is_empty());
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_whole_refund_that_fails_after_it_was_made_is_the_operators_to_repeat() {
    let Some(w) = World::new().await else { return };
    let (own, late) = (w.paid().await, paid_too_late(&w).await);
    w.svc().request_refund(&own.id).await.unwrap();
    w.give_back().await;
    // The job of one of them has seen the refund made before it fails, that of the other has not.
    for (o, job_is_done) in [(&own, true), (&late, false)] {
        w.bank.turn(&o.id, RefundState::Waiting, RefundState::Made);
        w.told(o).await;
        if job_is_done {
            w.give_back().await;
            assert_eq!(job(&w, o).await.as_deref(), Some("done"));
        }
        assert!(attention(&w, o).await.is_empty());

        w.bank.turn(&o.id, RefundState::Made, RefundState::Failed);
        for _ in 0..2 {
            w.told(o).await;
        }
        if !job_is_done {
            w.give_back().await;
        }
        assert_eq!(job(&w, o).await.as_deref(), Some("parked"));
        assert!(attention(&w, o).await.contains(&AttentionReason::RefundFailed));
        assert_eq!(problems(&w, o).await.len(), 1);
        w.give_back().await;
        assert_eq!(w.bank.refunds(&o.id).len(), 1, "nothing is tried again by itself");

        w.svc().request_refund_payment(CHARGED, &o.id).await.unwrap();
        w.give_back().await;
        let tries = w.bank.refunds(&o.id);
        assert_eq!(tries.len(), 2);
        assert_ne!(tries[0].key, tries[1].key);
        // An event while the second one waits changes nothing.
        w.told(o).await;
        assert_eq!(job(&w, o).await.as_deref(), Some("pending"));
        w.bank.turn(&o.id, RefundState::Waiting, RefundState::Made);
        w.told(o).await;
        w.give_back().await;
        assert_eq!(job(&w, o).await.as_deref(), Some("done"));
        assert!(attention(&w, o).await.is_empty());
        assert!(problems(&w, o).await.is_empty());
    }
    assert_eq!((w.state(&own).await, events(&w, &own).await), (OrderState::Refunded, 1));
    assert_eq!(
        (w.state(&late).await, events(&w, &late).await),
        (OrderState::Cancelled, 0)
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM store.failed_returns")
        .fetch_one(&w.k.pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_goes_back_through_payments_and_can_fail_later() {
    let Some(w) = World::new().await else { return };
    let o = w.paid().await;
    let part = |amount| ask(&o, &[(0, 1)], amount, 0);
    let first = w.svc().request_partial_refund(&part(900)).await.unwrap();
    w.give_back().await;
    assert_eq!(state_of(&w.k.pool, &first).await, "sent");
    assert_eq!(w.bank.refunds(&o.id)[0].key.as_deref(), Some(first.id.as_str()));
    w.bank.turn(&o.id, RefundState::Waiting, RefundState::Made);
    w.told(&o).await;
    assert_eq!(state_of(&w.k.pool, &first).await, "done");
    let reference: Option<String> = sqlx::query_scalar("SELECT provider_ref FROM store.partial_refunds WHERE id = $1")
        .bind(&first.id)
        .fetch_one(&w.k.pool)
        .await
        .unwrap();
    assert_eq!(reference, Some(format!("re-{}-0", o.id)));
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Paid, 0));

    w.bank.turn(&o.id, RefundState::Made, RefundState::Failed);
    w.told(&o).await;
    assert_eq!(state_of(&w.k.pool, &first).await, "failed");
    assert_eq!(problems(&w, &o).await, ["part_failed"]);

    let second = w.svc().request_partial_refund(&part(900)).await.unwrap();
    w.give_back().await;
    w.bank.turn(&o.id, RefundState::Waiting, RefundState::Made);
    w.told(&o).await;
    assert_eq!(state_of(&w.k.pool, &second).await, "done");
    assert_eq!(state_of(&w.k.pool, &first).await, "failed");
    assert!(problems(&w, &o).await.is_empty());

    // The rest is returned at the provider. Nobody asked for the whole, so the order stays and the operator is told.
    for amount in [100, PRICE - 100] {
        w.bank.give_back(&o.id, None, amount, RefundState::Made);
        w.told(&o).await;
        w.give_back().await;
    }
    assert_eq!(returned(&w.k.pool, &o.id).await, Some(("settled".to_owned(), PRICE)));
    assert_eq!(problems(&w, &o).await, ["outside"]);
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Paid, 0));
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_returned_at_the_provider_is_shown_to_the_operator() {
    let Some(w) = World::new().await else { return };
    let o = w.paid().await;
    w.bank.give_back(&o.id, None, 100, RefundState::Made);
    for _ in 0..2 {
        w.told(&o).await;
    }
    assert_eq!(returned(&w.k.pool, &o.id).await, Some(("settled".to_owned(), 100)));
    assert_eq!(problems(&w, &o).await, ["outside"]);
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Paid, 0));
    w.bank.turn(&o.id, RefundState::Made, RefundState::Failed);
    w.told(&o).await;
    assert!(problems(&w, &o).await.is_empty());
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dispute_is_a_chargeback_unless_it_was_won_first() {
    let Some(w) = World::new().await else { return };
    let (won, lost, at_once) = (w.paid().await, w.paid().await, w.paid().await);
    w.bank.dispute(&at_once.id, DisputeState::Won);
    w.told(&at_once).await;
    assert_eq!(
        (w.state(&at_once).await, events(&w, &at_once).await),
        (OrderState::Paid, 0)
    );
    for (o, end) in [(&won, DisputeState::Won), (&lost, DisputeState::Lost)] {
        w.bank.dispute(&o.id, DisputeState::Opened);
        w.told(o).await;
        w.bank.dispute(&o.id, end);
        w.told(o).await;
        assert_eq!((w.state(o).await, events(&w, o).await), (OrderState::Chargeback, 1));
        let kept = ("chargeback".to_owned(), format!("dp-{}", o.id));
        assert_eq!(reversal_refs(&w, o).await, [kept]);
    }
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn money_to_give_back_waits_for_the_end_of_a_dispute() {
    let Some(w) = World::new().await else { return };
    let (won, lost) = (w.charging().await, w.charging().await);
    for o in [&won, &lost] {
        assert_eq!(w.give_up(o).await, RecurringGiveUp::GivenUp);
        w.bank.put(&o.id, |c| c.paid_late = true);
        w.bank.dispute(&o.id, DisputeState::Opened);
        w.told(o).await;
    }
    for _ in 0..=MAX_JOB_ATTEMPTS {
        w.give_back().await;
    }
    for o in [&won, &lost] {
        assert_eq!(job(&w, o).await.as_deref(), Some("pending"));
        assert!(w.bank.refunds(&o.id).is_empty());
    }
    w.bank.dispute(&won.id, DisputeState::Won);
    w.bank.dispute(&lost.id, DisputeState::Lost);
    w.give_back().await;
    w.bank.turn(&won.id, RefundState::Waiting, RefundState::Made);
    w.told(&won).await;
    w.give_back().await;
    assert_eq!(w.bank.refunds(&won.id).len(), 1);
    assert!(
        w.bank.refunds(&lost.id).is_empty(),
        "the bank has given that money back"
    );
    for o in [&won, &lost] {
        assert_eq!(job(&w, o).await.as_deref(), Some("done"));
        assert_eq!((w.state(o).await, events(&w, o).await), (OrderState::Cancelled, 0));
    }
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn money_that_comes_after_the_account_is_gone_goes_back_whole() {
    let Some(w) = World::new().await else { return };
    let before = w.paid().await;
    let (after, by_hand) = (w.charging().await, w.open().await);
    for o in [&before, &after, &by_hand] {
        delete_account(&w, o).await;
    }
    w.bank.ends(&after.id, ChargeState::Succeeded);
    for _ in 0..2 {
        w.told(&after).await;
    }
    let fact = payment(&by_hand);
    for _ in 0..2 {
        assert_eq!(w.svc().mark_paid(fact.clone()).await.unwrap(), PaidOutcome::Mismatch);
    }
    assert_eq!(w.charge(&after).await, RecurringCharge::GivenUp { declined: None });
    for (o, provider) in [(&after, CHARGED.to_owned()), (&by_hand, fact.provider)] {
        assert_eq!((w.sent(o).await, w.refunds(o).await), (0, vec![(provider, TOTAL)]));
    }
    w.give_back().await;
    w.bank.turn(&after.id, RefundState::Waiting, RefundState::Made);
    for _ in 0..2 {
        w.told(&after).await;
        w.give_back().await;
    }
    assert_eq!(w.bank.refunds(&after.id).len(), 1);
    assert_eq!(job(&w, &after).await.as_deref(), Some("done"));
    assert!(attention(&w, &after).await.is_empty());

    // Paid before the deletion: it is sent, and nothing goes back.
    w.told(&before).await;
    assert_eq!((w.state(&before).await, w.sent(&before).await), (OrderState::Paid, 1));
    assert!(w.refunds(&before).await.is_empty());
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_charge_nobody_can_give_back_ends_with_the_operator() {
    let Some(w) = World::new().await else { return };
    let (whole, part) = (w.paid().await, w.paid().await);
    w.bank.replaced.store(true, Ordering::SeqCst);
    w.svc().request_refund(&whole.id).await.unwrap();
    let asked = w
        .svc()
        .request_partial_refund(&ask(&part, &[(0, 1)], 900, 0))
        .await
        .unwrap();
    for _ in 0..=MAX_JOB_ATTEMPTS {
        w.give_back().await;
    }
    assert_eq!(job(&w, &whole).await.as_deref(), Some("parked"));
    assert_eq!(problems(&w, &whole).await, ["whole_parked"]);
    let state = state_of(&w.k.pool, &asked).await;
    assert!(["parked", "failed"].contains(&state.as_str()), "{state}");
    assert_eq!(problems(&w, &part).await.len(), 1);
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_older_payments_is_asked_until_it_tells_what_went_back() {
    let Some(w) = World::new().await else { return };
    let o = w.paid().await;
    w.svc().request_refund(&o.id).await.unwrap();
    w.bank.older.store(true, Ordering::SeqCst);
    w.bank.give_back(&o.id, None, TOTAL, RefundState::Made);
    w.told(&o).await;
    w.give_back().await;
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Paid, 0));
    assert_eq!(job(&w, &o).await.as_deref(), Some("pending"));
    assert_eq!(w.bank.refunds(&o.id).len(), 1, "no refund is asked for blindly");

    // No event comes for it again.
    w.bank.older.store(false, Ordering::SeqCst);
    w.work().await;
    assert_eq!((w.state(&o).await, events(&w, &o).await), (OrderState::Refunded, 1));
    w.k.close().await;
}
