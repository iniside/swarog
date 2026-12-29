use std::sync::atomic::Ordering;

use testdb::test_pool;

use super::*;
use crate::charges::tests::support::{world, Fate, World};
use crate::charges::tests::{held, take};
use crate::pretended::Card;
use crate::secrets::Saved;

async fn seen(w: &World, key: &str) -> (String, String) {
    let sql = "SELECT id, payments.charge_seen(c) FROM payments.charges c WHERE caller = $1 AND key = $2";
    let seen = sqlx::query_as(sql).bind(w.name).bind(key);
    seen.fetch_one(&w.pool).await.unwrap()
}

async fn end(w: &World, key: &str) -> ByHand {
    let (id, seen) = seen(w, key).await;
    w.charging
        .end_by_hand(&id, &seen, "ann", "seen at the bank")
        .await
        .unwrap()
}

async fn delete(w: &World) {
    let mut tx = w.pool.begin().await.unwrap();
    forget_person(&mut tx, &w.user).await.unwrap();
    tx.commit().await.unwrap();
}

/// It is certain at once only when nothing was sent; else the provider's answer decides, and it can be paid.
#[tokio::test]
async fn a_charge_is_cancelled_at_every_state() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let unknown = w.charging.cancel_charge(w.name.into(), "none".into()).await.unwrap();
    assert_eq!(unknown, CancelAnswer::NoSuchCharge);
    w.charge("unsent").await;
    for _ in 0..2 {
        assert_eq!(w.cancel("unsent").await, (true, Stands::Cancelled));
    }
    w.run().await;
    assert_eq!(
        (w.told("unsent").await, w.sent().len()),
        (vec!["cancelled".to_owned()], 0)
    );
    w.charge("paid").await;
    w.run().await;
    assert_eq!(w.cancel("paid").await, (true, Stands::Succeeded));
    assert_eq!(w.told("paid").await, ["succeeded"]);

    let w = world(&pool, Card::NeedsCustomer).await;
    let charge = w.charge("k").await;
    w.run().await;
    assert_eq!(w.cancel("k").await, (false, Stands::NeedsCustomer));
    w.run().await;
    assert_eq!(w.cancel("k").await, (true, Stands::Cancelled));
    assert_eq!(w.told("k").await, ["needs_customer", "cancelled"]);
    assert_eq!(w.payments(&charge).await, ["cancelled"]);

    // The answer of the payment was lost: the cancellation was asked for, and it had been paid.
    let w = world(&pool, Card::LostMade).await;
    w.charge("k").await;
    w.run().await;
    assert_eq!(w.cancel("k").await, (false, Stands::Waiting));
    w.run().await;
    assert_eq!(w.cancel("k").await, (true, Stands::Succeeded));
}

/// The cancellation loses its answer, is refused, or comes while the bank decides: until it is confirmed nothing is told
/// as certain, and the charge can still be paid.
#[tokio::test]
async fn a_cancellation_the_provider_does_not_confirm_stays_open() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::NeedsCustomer).await;
    w.charge("k").await;
    w.run().await;
    w.provider
        .cancel_fates
        .lock()
        .unwrap()
        .extend([Fate::RequestLost, Fate::Refused]);
    assert!(!w.cancel("k").await.0);
    w.run().await;
    for _ in 0..2 {
        assert_eq!(w.cancel("k").await, (false, Stands::NeedsCustomer));
        assert_eq!(w.told("k").await, ["needs_customer"]);
        w.run_again().await;
    }
    assert_eq!(w.cancel("k").await, (true, Stands::Cancelled));

    let w = world(&pool, Card::PendingFirst).await;
    let charge = w.charge("k").await;
    w.run().await;
    assert!(!w.cancel("k").await.0);
    w.run().await;
    assert_eq!(w.cancel("k").await, (false, Stands::Waiting));
    w.provider.fake.age_payment(&held(&w, &charge).await.payment_ref).await;
    w.run_again().await;
    assert_eq!(w.cancel("k").await, (true, Stands::Succeeded));
    assert_eq!(w.told("k").await, ["succeeded"]);
}

/// Whatever error answers a lookup or a cancellation, it never says that no payment was made or can be made.
#[tokio::test]
async fn a_failed_lookup_or_cancellation_is_never_taken_as_an_end() {
    let Some(pool) = test_pool().await else { return };
    let lost = world(&pool, Card::LostUnmade).await;
    let asked = world(&pool, Card::NeedsCustomer).await;
    for w in [&lost, &asked] {
        w.charge("k").await;
        w.run().await;
        assert!(!w.cancel("k").await.0);
    }
    for fate in [Fate::Stuck, Fate::Refused, Fate::NotSent, Fate::RequestLost] {
        lost.provider.find_fates.lock().unwrap().push_back(fate);
        asked.provider.cancel_fates.lock().unwrap().push_back(fate);
        lost.run_again().await;
        asked.run_again().await;
        assert_eq!(lost.cancel("k").await, (false, Stands::Waiting), "{fate:?}");
        assert_eq!(asked.cancel("k").await, (false, Stands::NeedsCustomer), "{fate:?}");
    }
    assert!(lost.provider.find_fates.lock().unwrap().is_empty());
    assert!(asked.provider.cancel_fates.lock().unwrap().is_empty());
    assert_eq!((lost.sent().len(), lost.told("k").await.len()), (1, 0));
    lost.later(1).await;
    lost.provider.find_fates.lock().unwrap().push_back(Fate::Stuck);
    assert!(matches!(end(&lost, "k").await, ByHand::NotNow(_)));
}

/// The caller cancels while the worker has the charge: before the sending nothing goes out, after it the answer decides
/// and the wish is not forgotten.
#[tokio::test]
async fn a_cancellation_against_the_worker_leaves_one_end() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.charge("claimed").await;
    let claimed = w.charging.claim().await.unwrap().unwrap();
    assert_eq!(w.cancel("claimed").await, (true, Stands::Cancelled));
    w.charging.follow(&claimed).await.unwrap();
    assert_eq!(
        (w.sent().len(), w.told("claimed").await),
        (0, vec!["cancelled".to_owned()])
    );

    for (card, told) in [
        (Card::Good, vec!["succeeded"]),
        (Card::NeedsCustomer, vec!["needs_customer", "cancelled"]),
    ] {
        let w = world(&pool, card).await;
        w.charge("k").await;
        w.provider.holds.store(true, Ordering::SeqCst);
        let cancelling = async {
            w.provider.made.notified().await;
            assert_eq!(w.cancel("k").await, (false, Stands::Waiting));
            w.provider.holds.store(false, Ordering::SeqCst);
            w.provider.answer.notify_one();
        };
        tokio::join!(w.charging.next(), cancelling).0.unwrap();
        w.run().await;
        assert!(w.cancel("k").await.0);
        assert_eq!(
            (w.told("k").await, w.sent().len()),
            (told.iter().map(|t| t.to_string()).collect(), 1),
            "{card:?}"
        );
    }
}

/// No payment is found for a request without an answer: it is not sent again, and an hour later the operator can end it,
/// under what they saw. A payment that shows up afterwards is late.
#[tokio::test]
async fn an_unanswered_charge_that_is_to_be_cancelled_is_ended_by_the_operator() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostUnmade).await;
    let charge = w.charge("k").await;
    w.run().await;
    assert!(matches!(end(&w, "k").await, ByHand::NotNow(_)), "just sent");
    let (id, before) = seen(&w, "k").await;
    assert!(!w.cancel("k").await.0);
    w.run().await;
    assert_eq!(
        (w.sent().len(), w.attention("k").await.as_deref()),
        (1, Some("unanswered"))
    );
    assert!(matches!(end(&w, "k").await, ByHand::NotNow(_)), "just cancelled");
    w.later(1).await;
    w.provider.away.store(true, Ordering::SeqCst);
    assert!(matches!(end(&w, "k").await, ByHand::NotNow(_)), "nobody can tell");
    w.provider.away.store(false, Ordering::SeqCst);
    let stale = w.charging.end_by_hand(&id, &before, "ann", "x").await.unwrap();
    assert_eq!(stale, ByHand::Changed);
    assert_eq!(w.charging.cancel_seen(&id, &before, "ann").await.unwrap(), None);
    assert_eq!(end(&w, "k").await, ByHand::Done);
    let by: (String, String) = sqlx::query_as("SELECT ended_by, last_error FROM payments.charges WHERE id = $1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(by, ("ann".into(), "ended by hand: seen at the bank".into()));
    assert_eq!(w.told("k").await, ["not_made"]);

    let paid = HeldCharge {
        payment_ref: format!("late-{}", charge.id),
        charge_id: Some(charge.id),
        amount: charge.amount,
        currency: charge.currency,
        state: ChargeState::Succeeded,
    };
    assert_eq!(take(&w, paid).await, Taken::Done);
    let read = w.read("k").await;
    assert_eq!(
        (read.state, read.paid_late, read.payment_ref.is_some()),
        (Stands::NotMade, true, true)
    );
    assert_eq!(w.told("k").await, ["not_made", "succeeded_late"]);
}

/// A payment that is found is never ended by hand; a provider that cannot be asked stops nobody after a day.
#[tokio::test]
async fn a_charge_is_ended_by_hand_only_without_a_payment() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    w.charge("paid").await;
    w.run().await;
    w.later(24).await;
    assert!(matches!(end(&w, "paid").await, ByHand::NotNow(why) if why.contains("holds the payment")));
    w.run().await;
    assert_eq!(w.state("paid").await, Stands::Succeeded, "it was looked at");
    let charge = w.charge("away").await;
    w.run().await;
    w.provider.away.store(true, Ordering::SeqCst);
    w.later(24).await;
    assert_eq!(end(&w, "away").await, ByHand::Done);
    w.webhook(&held(&w, &charge).await).await;
    assert_eq!(w.give_facts().await, 0);
    assert_eq!(
        w.told("away").await,
        ["not_made", "succeeded_late"],
        "the money is told"
    );
    assert!(w.read("away").await.paid_late);
}

/// The key was revoked and webhooks still come: the operator is told of the payment, before and after the fact was given.
#[tokio::test]
async fn a_charge_a_webhook_told_to_be_paid_is_not_ended_by_hand() {
    let Some(pool) = test_pool().await else { return };
    for given in [false, true] {
        let w = world(&pool, Card::LostMade).await;
        let charge = w.charge("k").await;
        w.run().await;
        let paid = held(&w, &charge).await;
        w.provider.away.store(true, Ordering::SeqCst);
        w.webhook(&paid).await;
        if given {
            assert_eq!(w.give_facts().await, 1, "it waits for the end of the charge");
            assert_eq!(w.read("k").await.payment_ref.as_ref(), Some(&paid.payment_ref));
        }
        w.later(24).await;
        w.run().await;
        assert!(matches!(end(&w, "k").await, ByHand::NotNow(why) if why.contains(&paid.payment_ref)));
        assert_eq!((w.state("k").await, w.told("k").await.len()), (Stands::Waiting, 0));
        w.provider.away.store(false, Ordering::SeqCst);
        w.run_again().await;
        assert_eq!(w.give_facts().await, 0);
        assert_eq!(w.told("k").await, ["succeeded"]);
    }
}

/// The provider can never be asked again: the operator takes the word of a webhook, for the payment that was asked for only.
#[tokio::test]
async fn the_word_of_a_webhook_is_taken_only_while_no_lookup_is_answered() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    let charge = w.charge("k").await;
    w.run().await;
    w.provider.away.store(true, Ordering::SeqCst);
    let word = async |key: &str| {
        let (id, seen) = seen(&w, key).await;
        w.charging.take_word(&id, &seen, "ann", "account closed").await.unwrap()
    };
    assert_eq!(word("k").await, ByHand::Changed, "nobody told");
    let paid = held(&w, &charge).await;
    for other in [
        HeldCharge {
            amount: 1,
            ..paid.clone()
        },
        HeldCharge {
            currency: "EUR".into(),
            ..paid.clone()
        },
        HeldCharge {
            charge_id: None,
            ..paid.clone()
        },
    ] {
        w.webhook(&other).await;
        assert_eq!(word("k").await, ByHand::Changed, "{other:?}");
    }
    w.webhook(&paid).await;
    w.provider.away.store(false, Ordering::SeqCst);
    assert!(matches!(word("k").await, ByHand::NotNow(why) if why.contains("answers lookups")));
    w.provider.away.store(true, Ordering::SeqCst);
    assert_eq!(word("k").await, ByHand::Done);
    let read = w.read("k").await;
    assert_eq!(
        (read.state, read.payment_ref),
        (Stands::Succeeded, Some(paid.payment_ref))
    );
    assert_eq!(w.told("k").await, ["succeeded"]);
    let by: String = sqlx::query_scalar("SELECT ended_by FROM payments.charges WHERE id = $1")
        .bind(&charge.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(by, "ann");
    assert_eq!(
        w.save_key("b", Some(1)).await,
        Saved::Done,
        "nothing keeps the account any more"
    );
}

#[tokio::test]
async fn a_webhook_between_the_lookup_and_the_end_stops_the_end() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    let charge = w.charge("k").await;
    w.run().await;
    let paid = held(&w, &charge).await;
    w.later(24).await;
    w.provider.away.store(true, Ordering::SeqCst);
    w.provider.holds_find.store(true, Ordering::SeqCst);
    let telling = async {
        w.provider.made.notified().await;
        w.webhook(&paid).await;
        w.provider.answer.notify_one();
    };
    let (ended, ()) = tokio::join!(end(&w, "k"), telling);
    assert!(matches!(ended, ByHand::NotNow(why) if why.contains(&paid.payment_ref)));
    assert_eq!(w.state("k").await, Stands::Waiting);
}

/// Every end without a success, though as far as this module knows no request made a payment.
#[tokio::test]
async fn no_end_passes_over_a_payment_a_webhook_told() {
    let Some(pool) = test_pool().await else { return };
    for path in ["cancelled", "three days", "deleted", "refused", "declined"] {
        let w = world(&pool, Card::Good).await;
        let charge = w.charge("k").await;
        let paid = w.pay_there(&charge).await;
        w.webhook(&paid).await;
        match path {
            "cancelled" => assert_eq!(w.cancel("k").await, (false, Stands::Waiting)),
            "three days" => w.later(72).await,
            "deleted" => delete(&w).await,
            "refused" => w.provider.fates.lock().unwrap().push_back(Fate::Refused),
            _ => {
                let row = w.charging.claim().await.unwrap().unwrap().charge;
                let end = w.charging.end(&row, ChargeChange::Declined, Some("other"), false, None);
                assert!(end.await.unwrap() == Over::ToldPaid);
            }
        }
        for _ in 0..2 {
            w.run_again().await;
        }
        assert_eq!(w.told("k").await, ["succeeded"], "{path}");
        assert_eq!(w.read("k").await.payment_ref, Some(paid.payment_ref), "{path}");
        assert_eq!(w.give_facts().await, 0, "{path}");
    }
}

/// The answer comes when somebody has ended the charge: it is late too, and told once.
#[tokio::test]
async fn an_answer_after_the_end_is_a_late_success() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let charge = w.charge("k").await;
    w.provider.holds.store(true, Ordering::SeqCst);
    let ending = async {
        w.provider.made.notified().await;
        sqlx::query("UPDATE payments.charges SET state = 'not_made', ended_at = now() WHERE id = $1")
            .bind(&charge.id)
            .execute(&pool)
            .await
            .unwrap();
        w.provider.answer.notify_one();
    };
    tokio::join!(w.charging.next(), ending).0.unwrap();
    let read = w.read("k").await;
    assert_eq!((read.state, read.paid_late), (Stands::NotMade, true));
    assert_eq!(take(&w, held(&w, &charge).await).await, Taken::Done);
    assert_eq!(w.told("k").await, ["succeeded_late"]);
}

/// Never sent, waiting for its turn, needing the person before and after the deletion: all are cancelled. What is on its
/// way ends by the provider's answer.
#[tokio::test]
async fn the_open_charges_of_a_deleted_account_are_cancelled() {
    let Some(pool) = test_pool().await else { return };
    let mut w = world(&pool, Card::PendingFirst).await;
    let pending = w.charge("pending").await;
    w.run().await;
    w.charge("turn").await;
    w.method = w.save_card(Card::NeedsCustomer).await;
    let asked = w.charge("asked").await;
    w.run().await;
    for _ in 0..2 {
        delete(&w).await;
    }
    w.run().await;
    for (key, told) in [
        ("turn", vec!["cancelled"]),
        ("asked", vec!["needs_customer", "cancelled"]),
    ] {
        assert_eq!(
            (w.state(key).await, w.told(key).await),
            (Stands::Cancelled, told.iter().map(|t| t.to_string()).collect())
        );
    }
    assert_eq!(w.payments(&asked).await, ["cancelled"]);
    assert_eq!(w.state("pending").await, Stands::Waiting);
    w.provider.fake.age_payment(&held(&w, &pending).await.payment_ref).await;
    w.run_again().await;
    assert_eq!(w.state("pending").await, Stands::Succeeded);

    // The provider wants the person only after the account is gone.
    let w = world(&pool, Card::NeedsCustomer).await;
    let charge = w.charge("k").await;
    w.provider.holds.store(true, Ordering::SeqCst);
    let deleting = async {
        w.provider.made.notified().await;
        delete(&w).await;
        w.provider.answer.notify_one();
    };
    tokio::join!(w.charging.next(), deleting).0.unwrap();
    w.run().await;
    assert_eq!(
        (w.state("k").await, w.payments(&charge).await),
        (Stands::Cancelled, vec!["cancelled".to_owned()])
    );
}

/// The log has one line when a charge comes to the operator, not one per look.
#[tokio::test]
async fn attention_is_told_when_it_is_set_first() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.charge("k").await;
    let claimed = w.charging.claim().await.unwrap().unwrap().charge;
    for expected in [None, Some("too_long"), None] {
        if expected.is_some() {
            sqlx::query("UPDATE payments.charges SET first_sent_at = now() - interval '73 hours' WHERE id = $1")
                .bind(&claimed.id)
                .execute(&pool)
                .await
                .unwrap();
        }
        let first: Option<String> = sqlx::query_scalar(WAITS_SQL)
            .bind(&claimed.id)
            .bind(claimed.tries)
            .bind(false)
            .bind(None::<String>)
            .bind(None::<String>)
            .bind("why")
            .bind(TOO_LONG_HOURS)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(first.as_deref(), expected);
    }
}
