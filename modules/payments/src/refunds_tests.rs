use std::sync::atomic::Ordering;

use paymentsapi::{DisputeState, RefundState as Refunded};
use sqlx::PgPool;
use testdb::test_pool;

use super::super::tests::support::{world, Fate, World};
use super::super::tests::{held, take};
use super::told as told_fact;
use super::*;
use crate::border::{DisputeState as HeldDisputeState, RefundState, WebhookEvent, WebhookFact};
use crate::pretended::Card;
use crate::secrets::Saved;
use crate::test_support::unique;

/// A world with the charge `k` of 12.99 that was paid.
async fn paid(pool: &PgPool) -> World {
    let w = world(pool, Card::Good).await;
    w.charge("k").await;
    w.run().await;
    w
}

impl World {
    async fn refund(&self, key: &str, amount: i64) -> RefundAnswer {
        let asked = self
            .charging
            .refund_charge(self.name.into(), "k".into(), key.into(), amount);
        asked.await.unwrap()
    }

    async fn back(&self) -> (i64, Vec<(Option<String>, i64, Refunded)>, Vec<(i64, DisputeState)>) {
        let charge = self.read("k").await;
        let refunds = charge.refunds.unwrap().into_iter();
        let disputes = charge.disputes.unwrap().into_iter();
        (
            charge.returned.unwrap(),
            refunds.map(|r| (r.key, r.amount, r.state)).collect(),
            disputes.map(|d| (d.amount, d.state)).collect(),
        )
    }

    async fn state_of(&self, key: &str) -> Refunded {
        let (_, refunds, _) = self.back().await;
        refunds.into_iter().find(|(k, ..)| k.as_deref() == Some(key)).unwrap().2
    }

    async fn run_returns(&self) {
        while self.charging.next_return().await.unwrap() {}
    }

    /// Everything that waits for the provider is that many hours older and due.
    async fn refunds_later(&self, hours: i32) {
        for older in [
            "UPDATE payments.refunds SET created_at = created_at - make_interval(hours => $2), \
                    last_sent_at = last_sent_at - make_interval(hours => $2) \
              WHERE charge_id IN (SELECT id FROM payments.charges WHERE caller = $1)",
            "UPDATE payments.charge_returns SET next_at = now(), leased_until = '-infinity', \
                    due_since = due_since - make_interval(hours => $2) \
              WHERE charge_id IN (SELECT id FROM payments.charges WHERE caller = $1)",
        ] {
            let older = sqlx::query(older).bind(self.name).bind(hours);
            older.execute(&self.pool).await.unwrap();
        }
        self.run_returns().await;
    }

    fn refunds_sent(&self) -> usize {
        self.provider.refunds_sent.lock().unwrap().len()
    }

    fn next_refund(&self, fate: Fate) {
        self.provider.refund_fates.lock().unwrap().push_back(fate);
    }

    /// What was told of the money that went back: the key or the kind, the state and the sum.
    async fn told_back(&self) -> Vec<(String, String, i64)> {
        let sql = "SELECT coalesce(payload->>'refund_key', payload->>'kind'), payload->>'state', \
                          (payload->>'returned')::bigint \
                     FROM asyncevents.events WHERE topic = 'payments.charge_reversed' AND payload->>'caller' = $1 \
                    ORDER BY generation, producer_xid, tie_breaker";
        let told = sqlx::query_as(sql).bind(self.name);
        told.fetch_all(&self.pool).await.unwrap()
    }

    async fn payment(&self) -> String {
        self.read("k").await.payment_ref.unwrap()
    }

    /// Gives the webhooks of a refund or a dispute, and has what they made due looked up.
    async fn tell(&self, fact: WebhookFact) {
        let event = WebhookEvent {
            event_id: unique(&self.pool).await,
            fact,
        };
        let account = ProviderAccount {
            id: "a".into(),
            mode: Mode::Test,
        };
        assert!(crate::facts::keep(&self.pool, self.name, &account, &event)
            .await
            .unwrap());
        assert_eq!(self.give_facts().await, 0);
        self.run_returns().await;
    }
}

fn told(list: &[(&str, &str, i64)]) -> Vec<(String, String, i64)> {
    list.iter()
        .map(|(a, b, c)| (a.to_string(), b.to_string(), *c))
        .collect()
}

fn is_refund(answer: &RefundAnswer, state: Refunded) -> bool {
    matches!(answer, RefundAnswer::Refund(r) if r.state == state)
}

#[tokio::test]
async fn parts_are_given_back_up_to_the_whole_and_not_over_it() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    assert_eq!(w.refund("a", 1).await, RefundAnswer::NoSuchCharge);
    w.charge("k").await;
    assert_eq!(w.refund("a", 1).await, RefundAnswer::NotPaid);
    w.run().await;
    assert_eq!(w.refund("a", 1300).await, RefundAnswer::TooMuch { left: 1299 });
    assert!(is_refund(&w.refund("a", 500).await, Refunded::Waiting));
    assert!(is_refund(&w.refund("a", 500).await, Refunded::Waiting));
    assert_eq!(w.refund("a", 501).await, RefundAnswer::OtherContents);
    assert_eq!(w.refund("b", 800).await, RefundAnswer::TooMuch { left: 799 });
    assert!(is_refund(&w.refund("b", 799).await, Refunded::Waiting));
    assert_eq!(w.back().await.0, 0, "nothing went yet");
    w.run_returns().await;
    assert_eq!(w.refund("c", 1).await, RefundAnswer::TooMuch { left: 0 });
    let RefundAnswer::Refund(made) = w.refund("a", 500).await else {
        panic!()
    };
    assert_eq!((made.state, made.refund_ref.is_some()), (Refunded::Made, true));
    assert_eq!((w.back().await.0, w.refunds_sent()), (1299, 2));
    let back = w.told_back().await;
    assert_eq!(back, told(&[("a", "made", 500), ("b", "made", 1299)]));

    for (key, amount) in [("", 1), ("two words", 1), ("d", 0)] {
        let asked = w.charging.refund_charge(w.name.into(), "k".into(), key.into(), amount);
        assert_eq!(asked.await.unwrap_err().status, opsapi::Status::Invalid);
    }
}

#[tokio::test]
async fn two_refunds_at_once_never_go_over_the_payment() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let (a, b, again) = tokio::join!(w.refund("a", 1000), w.refund("b", 1000), w.refund("a", 1000));
    let made = [&a, &b].iter().filter(|r| is_refund(r, Refunded::Waiting)).count();
    assert_eq!(made, 1, "{a:?} {b:?}");
    assert!([&a, &b].contains(&&RefundAnswer::TooMuch { left: 299 }));
    assert_eq!(a, again);
    // Two workers and a restart in the middle: one request.
    let other = w.another();
    let (x, y) = tokio::join!(w.charging.next_return(), other.next_return());
    assert!(x.unwrap() | y.unwrap());
    w.refunds_later(2).await;
    assert_eq!((w.refunds_sent(), w.back().await.0), (1, 1000));
}

/// The refund was made and its answer lost: a lookup finds it. One that was lost on its way is sent again only when an hour
/// has passed and no lookup finds it, however the answer was lost.
#[tokio::test]
async fn a_refund_without_an_answer_is_looked_up_and_not_sent_blindly() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    w.charge("k").await;
    w.run().await;
    w.run_again().await;
    let _ = w.refund("a", 500).await;
    w.run_returns().await;
    assert_eq!(w.state_of("a").await, Refunded::Waiting);
    w.provider.away.store(true, Ordering::SeqCst);
    w.refunds_later(2).await;
    assert_eq!((w.state_of("a").await, w.refunds_sent()), (Refunded::Waiting, 1));
    w.provider.away.store(false, Ordering::SeqCst);
    w.refunds_later(0).await;
    assert_eq!((w.state_of("a").await, w.refunds_sent()), (Refunded::Made, 1));

    for fate in [Fate::RequestLost, Fate::Stuck] {
        let w = paid(&pool).await;
        let _ = w.refund("a", 500).await;
        w.next_refund(fate);
        w.run_returns().await;
        w.refunds_later(0).await;
        assert_eq!(
            (w.state_of("a").await, w.refunds_sent()),
            (Refunded::Waiting, 1),
            "{fate:?}"
        );
        w.refunds_later(1).await;
        assert_eq!(
            (w.state_of("a").await, w.refunds_sent()),
            (Refunded::Made, 2),
            "{fate:?}"
        );
        assert_eq!(w.told_back().await, told(&[("a", "made", 500)]));
        let sent = w.provider.refunds_sent.lock().unwrap().clone();
        assert_eq!(sent[0], sent[1], "one key for every try");
    }
}

/// What surely did nothing is sent again at once, or ends the refund, and then its money is free for another key. A refusal
/// that comes because an earlier request worked ends nothing.
#[tokio::test]
async fn only_a_request_that_did_nothing_is_ended_or_repeated_at_once() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let _ = w.refund("a", 1299).await;
    w.next_refund(Fate::NotSent);
    w.run_returns().await;
    assert_eq!(w.state_of("a").await, Refunded::Waiting);
    w.next_refund(Fate::Refused);
    w.refunds_later(0).await;
    assert_eq!((w.state_of("a").await, w.refunds_sent()), (Refunded::Failed, 2));
    assert!(is_refund(&w.refund("a", 1299).await, Refunded::Failed));
    assert!(is_refund(&w.refund("b", 1299).await, Refunded::Waiting));
    w.run_returns().await;
    assert_eq!(w.told_back().await, told(&[("a", "failed", 0), ("b", "made", 1299)]));

    let w = paid(&pool).await;
    let _ = w.refund("a", 1299).await;
    w.next_refund(Fate::MadeBefore);
    w.run_returns().await;
    assert_eq!((w.state_of("a").await, w.told_back().await.len()), (Refunded::Made, 1));
}

#[tokio::test]
async fn a_refund_that_fails_later_is_told_and_frees_its_money() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let _ = w.refund("a", 1299).await;
    w.run_returns().await;
    let refund = w.read("k").await.refunds.unwrap().remove(0).refund_ref.unwrap();
    let failed = w.provider.fake.move_refund(&refund, RefundState::Failed).await;
    w.tell(WebhookFact::Refund(failed.clone())).await;
    // The same again, and the older event after it: the lookup decides, and nothing is told twice.
    w.tell(WebhookFact::Refund(HeldRefund {
        state: RefundState::Made,
        ..failed
    }))
    .await;
    assert_eq!((w.state_of("a").await, w.back().await.0), (Refunded::Failed, 0));
    let _ = w.refund("b", 1299).await;
    w.run_returns().await;
    assert_eq!(
        w.told_back().await,
        told(&[("a", "made", 1299), ("a", "failed", 0), ("b", "made", 1299)])
    );
}

/// Somebody refunds on the provider's page while a refund here waits: what does not fit any more is never sent.
#[tokio::test]
async fn a_refund_made_at_the_provider_counts() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let payment = w.payment().await;
    let _ = w.refund("a", 1000).await;
    let _ = w.refund("b", 200).await;
    let outside = w.provider.fake.refund_outside(&payment, 200, "PLN").await;
    w.tell(WebhookFact::Refund(outside)).await;
    let (returned, refunds, _) = w.back().await;
    assert_eq!((returned, w.refunds_sent()), (1200, 1));
    assert_eq!(
        refunds,
        [
            (Some("a".into()), 1000, Refunded::Made),
            (Some("b".into()), 200, Refunded::Failed),
            (None, 200, Refunded::Made)
        ]
    );
    let back = w.told_back().await;
    assert_eq!(back.len(), 3);
    assert!(back.contains(&("refund".into(), "made".into(), 200)), "{back:?}");
    assert_eq!(w.refund("c", 100).await, RefundAnswer::TooMuch { left: 99 });
}

#[tokio::test]
async fn a_dispute_is_told_and_holds_refunds_until_it_is_decided() {
    let Some(pool) = test_pool().await else { return };
    for (end, sent) in [(HeldDisputeState::Won, 1), (HeldDisputeState::Lost, 0)] {
        let w = paid(&pool).await;
        let payment = w.payment().await;
        let _ = w.refund("a", 500).await;
        let opened = w.provider.fake.open_dispute(&payment, 1299).await;
        w.tell(WebhookFact::Dispute(opened.clone())).await;
        assert_eq!((w.state_of("a").await, w.refunds_sent()), (Refunded::Waiting, 0));
        assert_eq!(w.back().await.2, [(1299, DisputeState::Opened)]);
        assert_eq!(w.refund("b", 1).await, RefundAnswer::TooMuch { left: 0 });
        let ended = w.provider.fake.move_dispute(&opened.dispute_ref, end).await;
        w.tell(WebhookFact::Dispute(ended)).await;
        assert_eq!(w.refunds_sent(), sent, "{end:?}");
        let back = w.told_back().await;
        let expected = match end {
            HeldDisputeState::Won => told(&[("dispute", "opened", 1299), ("dispute", "won", 0), ("a", "made", 500)]),
            _ => {
                assert_eq!(w.state_of("a").await, Refunded::Failed);
                told(&[
                    ("dispute", "opened", 1299),
                    ("dispute", "lost", 1299),
                    ("a", "failed", 1299),
                ])
            }
        };
        let sorted = |mut list: Vec<(String, String, i64)>| {
            list.sort();
            list
        };
        assert_eq!(sorted(back), sorted(expected), "{end:?}");
    }
}

/// After the deletion of the account, with the customer gone at the provider too, for a payment that came late.
#[tokio::test]
async fn a_refund_works_after_the_deletion_of_the_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    let charge = w.charge("k").await;
    w.run().await;
    sqlx::query("UPDATE payments.charges SET state = 'not_made' WHERE id = $1")
        .bind(&charge.id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(w.refund("a", 1299).await, RefundAnswer::NotPaid);
    assert_eq!(take(&w, held(&w, &charge).await).await, Taken::Done);
    let customer: String = sqlx::query_scalar("SELECT customer_ref FROM payments.charges WHERE id = $1")
        .bind(&charge.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    w.delete_person().await;
    w.provider.fake.remove_customer(&customer).await.unwrap();
    assert!(is_refund(&w.refund("a", 1299).await, Refunded::Waiting));
    w.run_returns().await;
    w.refunds_later(0).await;
    let read = w.read("k").await;
    assert_eq!((read.paid_late, read.returned), (true, Some(1299)));
    assert_eq!(w.told_back().await, told(&[("a", "made", 1299)]));
}

/// A refund that waits keeps the account from being replaced; when the provider can never be asked, the operator ends it
/// after a day, and what a lookup finds later still counts.
#[tokio::test]
async fn the_operator_ends_a_refund_nobody_can_look_up() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    w.charge("k").await;
    w.run().await;
    w.run_again().await;
    let RefundAnswer::Refund(refund) = w.refund("a", 500).await else {
        panic!()
    };
    w.run_returns().await;
    assert_eq!(
        w.save_key("b", Some(1)).await,
        Saved::StillOpen("a refund that has not ended".into())
    );
    let end = async || {
        w.charging
            .end_refund_by_hand(&refund.id, "ann", "closed")
            .await
            .unwrap()
    };
    assert!(matches!(end().await, ByHand::NotNow(why) if why.contains("on its way")));
    w.provider.away.store(true, Ordering::SeqCst);
    w.refunds_later(2).await;
    assert!(matches!(end().await, ByHand::NotNow(why) if why.contains("does not tell")));
    w.provider.away.store(false, Ordering::SeqCst);
    assert!(matches!(end().await, ByHand::NotNow(why) if why.contains("The provider holds it")));
    w.provider.away.store(true, Ordering::SeqCst);
    w.refunds_later(23).await;
    assert_eq!((end().await, end().await), (ByHand::Done, ByHand::Changed));
    assert_eq!(w.told_back().await, told(&[("a", "failed", 0)]));
    w.provider.away.store(false, Ordering::SeqCst);
    assert!(w.charging.look_again(&w.read("k").await.id).await.unwrap());
    w.run_returns().await;
    assert_eq!(w.told_back().await, told(&[("a", "failed", 0), ("a", "made", 500)]));
}

/// A refund the provider holds is not ended by hand while it answers, whoever made it: one of its own page has no mark.
#[tokio::test]
async fn a_refund_pending_at_the_provider_is_not_ended_by_hand() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let payment = w.payment().await;
    let outside = w.provider.fake.refund_outside(&payment, 500, "PLN").await;
    let pending = w
        .provider
        .fake
        .move_refund(&outside.refund_ref, RefundState::Pending)
        .await;
    w.tell(WebhookFact::Refund(pending)).await;
    let _ = w.refund("a", 300).await;
    w.next_refund(Fate::Pending);
    w.run_returns().await;
    w.refunds_later(2).await;
    assert_eq!((w.refunds_sent(), w.back().await.0), (1, 0), "it is not sent again");
    for refund in w.read("k").await.refunds.unwrap() {
        assert_eq!(refund.state, Refunded::Waiting);
        let end = w.charging.end_refund_by_hand(&refund.id, "ann", "x").await.unwrap();
        assert!(matches!(end, ByHand::NotNow(why) if why.contains("The provider holds it")));
        let made = refund.refund_ref.unwrap();
        w.provider.fake.move_refund(&made, RefundState::Made).await;
    }
    assert_eq!(w.refund("b", 500).await, RefundAnswer::TooMuch { left: 499 });
    w.refunds_later(0).await;
    assert_eq!(w.back().await.0, 800);
    let back = w.told_back().await;
    assert!(
        back.len() == 2 && back.iter().all(|(_, state, _)| state == "made"),
        "{back:?}"
    );
}

/// The operator's lookup finds nothing, and before it is answered the worker sends the refund.
#[tokio::test]
async fn a_refund_sent_during_the_lookup_of_the_operator_is_not_ended() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let RefundAnswer::Refund(refund) = w.refund("a", 500).await else {
        panic!()
    };
    w.next_refund(Fate::Pending);
    w.provider.holds_find.store(true, Ordering::SeqCst);
    let sending = async {
        w.provider.made.notified().await;
        w.run_returns().await;
        w.provider.answer.notify_one();
    };
    let (ended, ()) = tokio::join!(w.charging.end_refund_by_hand(&refund.id, "ann", "x"), sending);
    assert_eq!((ended.unwrap(), w.refunds_sent()), (ByHand::Changed, 1));
    assert_eq!(
        (w.state_of("a").await, w.told_back().await),
        (Refunded::Waiting, vec![])
    );
}

/// The provider refuses because of a dispute the lookup before did not show: the refund waits for the decision.
#[tokio::test]
async fn a_dispute_opened_before_the_sending_holds_the_refund() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let RefundAnswer::Refund(refund) = w.refund("a", 500).await else {
        panic!()
    };
    w.next_refund(Fate::Disputed);
    w.run_returns().await;
    assert_eq!((w.state_of("a").await, w.refunds_sent()), (Refunded::Waiting, 1));
    assert_eq!(w.told_back().await, told(&[("dispute", "opened", 100)]));
    let dispute = w.read("k").await.disputes.unwrap().remove(0).dispute_ref;
    // The provider has forgotten the refusal when the bank decides.
    w.provider.fake.age_key(&refund.id, 25).await;
    w.provider.fake.move_dispute(&dispute, HeldDisputeState::Won).await;
    w.refunds_later(0).await;
    assert_eq!((w.state_of("a").await, w.refunds_sent()), (Refunded::Made, 2));
}

#[tokio::test]
async fn a_dispute_that_was_won_can_be_lost_again() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let opened = w.provider.fake.open_dispute(&w.payment().await, 1299).await;
    for state in [HeldDisputeState::Won, HeldDisputeState::Lost] {
        let moved = w.provider.fake.move_dispute(&opened.dispute_ref, state).await;
        w.tell(WebhookFact::Dispute(moved)).await;
    }
    assert_eq!(
        w.told_back().await,
        told(&[("dispute", "won", 0), ("dispute", "lost", 1299)])
    );
    assert_eq!(w.back().await.2, [(1299, DisputeState::Lost)]);
    assert_eq!(w.refund("a", 1).await, RefundAnswer::TooMuch { left: 0 });
}

/// Once the account is another one nobody is asked any more, and nothing is due for ever.
#[tokio::test]
async fn a_charge_of_a_replaced_account_is_not_asked_about() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let opened = w.provider.fake.open_dispute(&w.payment().await, 1299).await;
    w.tell(WebhookFact::Dispute(opened)).await;
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    assert!(w.charging.look_again(&w.read("k").await.id).await.unwrap());
    w.run_returns().await;
    let ends: bool = sqlx::query_scalar(
        "SELECT next_at = 'infinity' FROM payments.charge_returns \
          WHERE charge_id = (SELECT id FROM payments.charges WHERE caller = $1)",
    )
    .bind(w.name)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(ends);
    assert_eq!(w.told_back().await, told(&[("dispute", "opened", 1299)]));
}

/// A payment beside the end of its charge has no charge to give it back; its whole refund at the provider ends its trace.
#[tokio::test]
async fn a_payment_beside_its_charge_is_done_when_it_was_given_back() {
    let Some(pool) = test_pool().await else { return };
    let w = paid(&pool).await;
    let mut second = held(&w, &w.read("k").await).await;
    second.payment_ref = format!("second-{}", second.payment_ref);
    w.webhook(&second).await;
    assert_eq!(w.give_facts().await, 1);
    let back = |refund_ref: &str, amount| HeldRefund {
        refund_ref: refund_ref.into(),
        refund_id: None,
        payment_ref: second.payment_ref.clone(),
        amount,
        currency: "PLN".into(),
        state: RefundState::Made,
    };
    let give = async |held: HeldRefund| {
        let account = ProviderAccount {
            id: "a".into(),
            mode: Mode::Test,
        };
        let given = Some((held.amount, held.currency.as_str()));
        let mut conn = pool.acquire().await.unwrap();
        told_fact(&mut conn, w.name, &account, &held.payment_ref, given)
            .await
            .unwrap()
    };
    assert!(matches!(give(back("r1", 1)).await, Taken::NotYet(_)));
    assert_eq!(w.give_facts().await, 1);
    assert_eq!(give(back("r2", 1299)).await, Taken::Done);
    assert_eq!((w.give_facts().await, w.back().await.0), (0, 0));
}
