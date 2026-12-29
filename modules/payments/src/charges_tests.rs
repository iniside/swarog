#[path = "charges_support.rs"]
pub(crate) mod support;

use std::sync::atomic::Ordering;

use opsapi::Status;
use testdb::test_pool;

use self::support::{world, Fate, World};
use super::*;
use crate::border::WebhookFact;
use crate::facts::{KeptFact, TakeFact, Taking};
use crate::pretended::Card;
use crate::secrets::Saved;
use crate::test_support::someone_waits;

impl World {
    /// What was told of the charge under the key.
    pub(crate) async fn told(&self, key: &str) -> Vec<String> {
        let sql = "SELECT payload->>'change' FROM asyncevents.events WHERE topic = 'payments.charge_changed' \
                      AND payload->>'caller' = $1 AND payload->>'key' = $2 \
                     ORDER BY generation, producer_xid, tie_breaker";
        let told = sqlx::query_scalar(sql).bind(self.name).bind(key);
        told.fetch_all(&self.pool).await.unwrap()
    }
}

/// What becomes of a webhook that tells of the payment.
pub(crate) async fn take(w: &World, held: HeldCharge) -> Taken {
    let kept = KeptFact {
        provider: w.name.to_owned(),
        account: ProviderAccount {
            id: "a".into(),
            mode: Mode::Test,
        },
        event_id: "e".into(),
        fact: WebhookFact::Charge(held),
        attempts: 1,
    };
    let mut conn = w.pool.acquire().await.unwrap();
    let bus = w.charging.bus.clone();
    Taking { bus }.take_on(&mut conn, &kept).await.unwrap()
}

/// The payment the provider holds with the mark of the charge.
pub(crate) async fn held(w: &World, charge: &Charge) -> HeldCharge {
    let customer_ref = sqlx::query_scalar("SELECT customer_ref FROM payments.charges WHERE id = $1")
        .bind(&charge.id)
        .fetch_one(&w.pool)
        .await
        .unwrap();
    let query = ChargeQuery::Mark {
        charge_id: charge.id.clone(),
        customer_ref,
    };
    w.provider.fake.find_charge(&query).await.unwrap().expect("a payment")
}

#[tokio::test]
async fn one_key_makes_one_charge_and_names_everything() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let ask = || w.ask(w.new_charge("k"));
    let (a, b, c) = tokio::join!(ask(), ask(), ask());
    let ChargeAnswer::Charge(first) = a.unwrap() else {
        panic!()
    };
    for again in [b.unwrap(), c.unwrap()] {
        assert_eq!(again, ChargeAnswer::Charge(first.clone()));
    }
    let changes: [fn(&mut NewCharge); 5] = [
        |c| c.amount += 1,
        |c| c.currency = "EUR".into(),
        |c| c.statement = "SHOP 2".into(),
        |c| c.user_id = "somebody".into(),
        |c| c.method_id = "another".into(),
    ];
    for change in changes {
        let mut other = w.new_charge("k");
        change(&mut other);
        assert_eq!(w.ask(other).await.unwrap(), ChargeAnswer::OtherContents);
    }
    w.run().await;
    assert_eq!(w.sent(), [first.id.as_str()]);
    assert_eq!(w.payments(&first).await, ["succeeded"]);
    let ended = w.read("k").await;
    assert!(ended.state == Stands::Succeeded && ended.payment_ref.is_some() && !ended.paid_late);

    // The key answers when nothing new could be made any more, and another caller's key is another one.
    w.delete_person().await;
    let again = Charge {
        returned: None,
        refunds: None,
        disputes: None,
        ..ended
    };
    assert_eq!(ask().await.unwrap(), ChargeAnswer::Charge(again));
    assert_eq!(w.told("k").await, ["succeeded"]);
    assert_eq!(
        w.charging.charge_by_key("other".into(), "k".into()).await.unwrap(),
        None
    );
}

/// Two persons ask with one key at once: the second waits for the first and is refused.
#[tokio::test]
async fn a_key_taken_at_the_same_moment_is_refused_to_other_contents() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let mut first = pool.begin().await.unwrap();
    sqlx::query(MAKE_SQL)
        .bind(w.name)
        .bind("k")
        .bind(&w.user)
        .bind(&w.method)
        .bind(500_i64)
        .bind("PLN")
        .bind("SHOP 1")
        .bind(1_i64)
        .execute(&mut *first)
        .await
        .unwrap();
    // Another person, so nothing but the key makes one wait for the other.
    let mut second = w.new_charge("k");
    second.user_id = format!("{}-2", w.user);
    second.method_id = sqlx::query_scalar(
        "INSERT INTO payments.methods (user_id, customer_id, saving_id, provider, account, mode, customer_ref, \
                                       method_ref, state) \
         SELECT $2, customer_id, saving_id, provider, account, mode, customer_ref, method_ref || '-2', state \
           FROM payments.methods WHERE id = $1 RETURNING id",
    )
    .bind(&w.method)
    .bind(&second.user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let committing = async {
        someone_waits(&mut first).await;
        first.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(w.ask(second), committing);
    assert_eq!(answer.unwrap(), ChargeAnswer::OtherContents);
    assert_eq!(w.read("k").await.amount, 500);
}

/// The payment was made and the answer lost: a lookup finds it, and it is never sent again.
#[tokio::test]
async fn a_lost_answer_of_a_payment_that_was_made_is_found() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    let charge = w.charge("k").await;
    w.run().await;
    assert_eq!(w.state("k").await, Stands::Waiting);
    w.provider.away.store(true, Ordering::SeqCst);
    // Without a lookup nothing is sent again, however old it is.
    w.later(30).await;
    w.run().await;
    assert_eq!((w.state("k").await, w.attention("k").await), (Stands::Waiting, None));
    w.provider.away.store(false, Ordering::SeqCst);
    w.run_again().await;
    assert_eq!(w.state("k").await, Stands::Succeeded);
    assert_eq!((w.sent().len(), w.payments(&charge).await.len()), (1, 1));
    assert_eq!(w.told("k").await, ["succeeded"]);
}

/// Nothing arrives: the same request goes out for 23 hours, then never again, and the operator has it. A refusal says
/// nothing of the requests before it.
#[tokio::test]
async fn a_charge_without_an_answer_is_sent_again_for_23_hours_only() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostUnmade).await;
    let charge = w.charge("k").await;
    w.run().await;
    w.later(22).await;
    w.run().await;
    w.provider.fates.lock().unwrap().push_back(Fate::Refused);
    w.run_again().await;
    assert_eq!((w.state("k").await, w.attention("k").await), (Stands::Waiting, None));
    {
        let sent = w.provider.sent.lock().unwrap();
        assert!(sent.len() == 3 && sent.iter().all(|s| *s == sent[0]), "{sent:?}");
    }
    let next = w.charge("next").await;
    w.run().await;
    assert_eq!(w.sent().len(), 3, "the first holds the turn");

    w.later(1).await;
    w.run().await;
    assert_eq!(w.attention("k").await.as_deref(), Some("unanswered"));
    assert_eq!(w.sent()[3..], [next.id], "the turn is free");
    // It is still looked up, and never sent.
    let card = "UPDATE payments.fake_methods m SET card = 'good' FROM payments.methods k \
                 WHERE k.id = $1 AND m.ref = k.method_ref";
    sqlx::query(card).bind(&w.method).execute(&pool).await.unwrap();
    w.run_again().await;
    assert_eq!(
        (
            w.sent().iter().filter(|id| **id == charge.id).count(),
            w.state("k").await
        ),
        (3, Stands::Waiting)
    );
    assert_eq!(w.told("k").await, Vec::<String>::new());
}

#[tokio::test]
async fn a_charge_that_surely_did_nothing_ends_as_not_made_or_is_sent_later() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.provider.fates.lock().unwrap().extend([Fate::Refused, Fate::NotSent]);
    let refused = w.charge("refused").await;
    w.run().await;
    assert_eq!(w.state("refused").await, Stands::NotMade);
    assert_eq!(w.told("refused").await, ["not_made"]);
    assert_eq!(w.payments(&refused).await, Vec::<String>::new());
    w.charge("later").await;
    w.run().await;
    assert_eq!(w.state("later").await, Stands::Waiting);
    w.run_again().await;
    assert_eq!(w.state("later").await, Stands::Succeeded);
}

/// An answered outage may have made the payment, so a later refusal does not end the charge as not made.
#[tokio::test]
async fn a_charge_answered_with_a_final_failure_is_looked_up_and_not_told_as_not_made() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.provider.fates.lock().unwrap().extend([Fate::Stuck, Fate::Refused]);
    w.charge("k").await;
    w.run().await;
    w.run_again().await;
    assert_eq!((w.sent().len(), w.state("k").await), (2, Stands::Waiting));
    assert_eq!(w.told("k").await, Vec::<String>::new());
}

/// Turned away for 23 hours, and nobody could send it for three days: nobody expects them any more.
#[tokio::test]
async fn a_charge_nobody_could_send_is_given_up() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.provider.fates.lock().unwrap().push_back(Fate::NotSent);
    w.charge("turned-away").await;
    w.run().await;
    w.later(23).await;
    w.run().await;
    w.charge("old").await;
    w.later(72).await;
    w.run().await;
    for key in ["turned-away", "old"] {
        assert_eq!(w.state(key).await, Stands::NotMade, "{key}");
        assert_eq!(w.told(key).await, ["not_made"]);
    }
    assert_eq!(w.sent().len(), 1);
}

/// The process ends after each step: before the sending, between its record and the request, and between the payment
/// and its answer. Another one takes the charge to one payment.
#[tokio::test]
async fn a_restart_at_any_moment_leaves_one_payment() {
    let Some(pool) = test_pool().await else { return };
    for stopped in ["made", "recorded", "paid"] {
        let w = world(&pool, Card::Good).await;
        let charge = w.charge("k").await;
        match stopped {
            "recorded" => {
                let claimed = w.charging.claim().await.unwrap().expect("it is due");
                let go: String = sqlx::query_scalar(SEND_SQL)
                    .bind(&claimed.charge.id)
                    .bind(claimed.charge.tries)
                    .bind(REPEAT_HOURS)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                assert_eq!(go, "go");
            }
            "paid" => {
                w.provider.holds.store(true, Ordering::SeqCst);
                tokio::select! {
                    _ = w.charging.next() => panic!("the answer is held"),
                    () = w.provider.made.notified() => {}
                }
                w.provider.holds.store(false, Ordering::SeqCst);
            }
            _ => {}
        }
        let after = w.another();
        if stopped != "made" {
            assert!(
                !after.next().await.unwrap(),
                "{stopped}: it is left to the one who claimed it"
            );
            w.later(0).await;
        }
        assert!(after.next().await.unwrap());
        assert_eq!(w.state("k").await, Stands::Succeeded, "{stopped}");
        assert_eq!((w.sent().len(), w.payments(&charge).await.len()), (1, 1), "{stopped}");
        assert_eq!(w.told("k").await, ["succeeded"]);
    }
}

#[tokio::test]
async fn two_workers_send_a_charge_once_and_the_charges_of_a_method_one_after_another() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let other = w.another();
    w.charge("k").await;
    let both = tokio::join!(w.charging.next(), other.next());
    assert_eq!(both.0.unwrap() as u8 + both.1.unwrap() as u8, 1);
    assert_eq!((w.sent().len(), w.state("k").await), (1, Stands::Succeeded));

    // Both claim one before either is sent.
    let (first, second) = (w.charge("1").await, w.charge("2").await);
    let claimed = [
        w.charging.claim().await.unwrap().unwrap(),
        other.claim().await.unwrap().unwrap(),
    ];
    assert_eq!([&claimed[0].charge.id, &claimed[1].charge.id], [&first.id, &second.id]);
    w.provider.holds.store(true, Ordering::SeqCst);
    let one = w.charging.follow(&claimed[0]);
    let two = async {
        w.provider.made.notified().await;
        other.follow(&claimed[1]).await.unwrap();
        w.later(0).await;
        assert_eq!(w.sent().len(), 2, "the second waits its turn");
        w.provider.holds.store(false, Ordering::SeqCst);
        w.provider.answer.notify_one();
    };
    tokio::join!(one, two).0.unwrap();
    w.run().await;
    assert_eq!(
        (w.state("1").await, w.state("2").await),
        (Stands::Succeeded, Stands::Succeeded)
    );
    assert_eq!(w.sent()[1..], [first.id, second.id]);
}

/// The second of two calls with one key waited for the person, and the method went meanwhile: the key still answers.
#[tokio::test]
async fn a_repeat_that_waited_finds_the_charge_and_not_the_removed_method() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let mut first = pool.begin().await.unwrap();
    let made: String = sqlx::query_scalar(MAKE_SQL)
        .bind(w.name)
        .bind("k")
        .bind(&w.user)
        .bind(&w.method)
        .bind(1299_i64)
        .bind("PLN")
        .bind("SHOP 1")
        .bind(1_i64)
        .fetch_one(&mut *first)
        .await
        .unwrap();
    assert!(matches!(read(&made).unwrap(), Made::Charge(_)));
    sqlx::query("SELECT payments.take_out($1, $2)")
        .bind(&w.user)
        .bind(&w.method)
        .execute(&mut *first)
        .await
        .unwrap();
    let committing = async {
        someone_waits(&mut first).await;
        first.commit().await.unwrap();
    };
    let (answer, ()) = tokio::join!(w.ask(w.new_charge("k")), committing);
    assert!(matches!(answer.unwrap(), ChargeAnswer::Charge(_)));
}

/// A charge of another method does not wait, and one that waits for the person or the operator holds nobody up.
#[tokio::test]
async fn a_second_charge_of_a_method_waits_until_the_first_ends_or_is_handed_over() {
    let Some(pool) = test_pool().await else { return };
    let mut w = world(&pool, Card::PendingFirst).await;
    let first = w.charge("1").await;
    w.run().await;
    w.charge("2").await;
    w.method = w.save_card(Card::NeedsCustomer).await;
    w.charge("other-1").await;
    w.charge("other-2").await;
    w.run().await;
    assert_eq!(
        (w.state("1").await, w.state("2").await),
        (Stands::Waiting, Stands::Waiting)
    );
    assert_eq!(w.sent().len(), 3, "the second of the first card is not sent");
    for key in ["other-1", "other-2"] {
        assert_eq!(
            (w.state(key).await, w.attention(key).await),
            (Stands::NeedsCustomer, None)
        );
        assert_eq!(w.told(key).await, ["needs_customer"]);
    }
    let payment = held(&w, &first).await;
    w.provider.fake.age_payment(&payment.payment_ref).await;
    w.run_again().await;
    assert_eq!(w.state("1").await, Stands::Succeeded);
    assert!(w.read("2").await.payment_ref.is_some(), "its turn has come");
    assert_eq!(
        w.told("other-1").await,
        ["needs_customer"],
        "once, however often it is looked up"
    );

    // The older version left the state and wrote the word into `attention`.
    let older = "UPDATE payments.charges SET state = 'waiting', attention = 'needs_customer' WHERE caller = $1 AND key = 'other-2'";
    sqlx::query(older).bind(w.name).execute(&pool).await.unwrap();
    w.run_again().await;
    assert_eq!(
        (w.state("other-2").await, w.attention("other-2").await),
        (Stands::NeedsCustomer, None)
    );

    // The customer went on at the bank.
    let charge = w.read("other-1").await;
    w.provider
        .fake
        .move_payment(&charge.payment_ref.unwrap(), ChargeState::Succeeded)
        .await;
    w.run_again().await;
    assert_eq!(w.told("other-1").await, ["needs_customer", "succeeded"]);
}

/// It is told as declined only when the payment is cancelled, also when the answer to that is lost or the process ends
/// before it.
#[tokio::test]
async fn a_declined_charge_ends_when_the_provider_has_cancelled_the_payment() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Declined).await;
    let charge = w.charge("k").await;
    w.provider
        .cancel_fates
        .lock()
        .unwrap()
        .extend([Fate::RequestLost, Fate::Refused]);
    for _ in 0..2 {
        w.run_again().await;
        let read = w.read("k").await;
        assert_eq!((read.state, read.decline_reason), (Stands::Waiting, None));
        assert_eq!(w.told("k").await, Vec::<String>::new());
    }
    // Cancelled, and the answer was lost: the lookup tells only of a cancelled payment.
    let payment_ref = held(&w, &charge).await.payment_ref;
    w.provider.fake.cancel_charge(&payment_ref).await.unwrap();
    w.run_again().await;
    let read = w.read("k").await;
    assert_eq!(
        (read.state, read.decline_reason),
        (Stands::Declined, Some(Reason::NoFunds))
    );
    assert_eq!((w.told("k").await, w.sent().len()), (vec!["declined".to_owned()], 1));

    let at_once = w.charge("at-once").await;
    w.run().await;
    assert_eq!(w.state("at-once").await, Stands::Declined);
    assert_eq!(w.payments(&at_once).await, ["cancelled"]);

    // The bank paid it after all before it was cancelled.
    let paid = w.charge("paid").await;
    w.provider.cancel_fates.lock().unwrap().push_back(Fate::NotSent);
    w.run().await;
    let payment_ref = held(&w, &paid).await.payment_ref;
    w.provider.fake.move_payment(&payment_ref, ChargeState::Succeeded).await;
    w.run_again().await;
    let read = w.read("paid").await;
    assert_eq!((read.state, read.decline_reason), (Stands::Succeeded, None));
}

#[tokio::test]
async fn a_method_that_is_gone_run_out_or_somebody_elses_is_not_charged() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let stranger = NewCharge {
        user_id: "somebody".into(),
        ..w.new_charge("k")
    };
    assert_eq!(w.ask(stranger).await.unwrap(), ChargeAnswer::NoSuchMethod);
    let expiry = async |months: i32| {
        let sql =
            "UPDATE payments.methods SET expiry_month = extract(month FROM t), expiry_year = extract(year FROM t) \
                     FROM (SELECT now() AT TIME ZONE 'UTC' + make_interval(months => $2) AS t) at WHERE id = $1";
        sqlx::query(sql)
            .bind(&w.method)
            .bind(months)
            .execute(&pool)
            .await
            .unwrap();
    };
    expiry(-1).await;
    assert_eq!(w.ask(w.new_charge("k")).await.unwrap(), ChargeAnswer::MethodExpired);
    expiry(0).await;
    let state = async |state: &str| {
        let sql = "UPDATE payments.methods SET state = $2 WHERE id = $1";
        sqlx::query(sql)
            .bind(&w.method)
            .bind(state)
            .execute(&pool)
            .await
            .unwrap();
    };
    state("expired").await;
    assert_eq!(w.ask(w.new_charge("k")).await.unwrap(), ChargeAnswer::MethodExpired);
    state("active").await;
    w.charge("before").await;
    w.remove_method().await;
    assert_eq!(w.ask(w.new_charge("k")).await.unwrap(), ChargeAnswer::NoSuchMethod);
    w.run().await;
    assert_eq!(w.state("before").await, Stands::Cancelled, "it was never sent");
    assert_eq!(w.told("before").await, ["cancelled"]);
    assert_eq!(w.charging.charge_by_key(w.name.into(), "k".into()).await.unwrap(), None);
    assert_eq!(w.sent(), Vec::<String>::new());
}

/// A lost request is not sent again with a method that was removed since: whether it arrived is for the operator.
#[tokio::test]
async fn a_lost_charge_of_a_removed_method_is_not_sent_again() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostUnmade).await;
    w.charge("k").await;
    w.run().await;
    w.remove_method().await;
    w.run_again().await;
    assert_eq!((w.sent().len(), w.state("k").await), (1, Stands::Waiting));
    assert_eq!(w.attention("k").await.as_deref(), Some("unanswered"));
}

/// The removal holds the method while the charge is about to be sent, and the other way round.
#[tokio::test]
async fn a_removal_and_a_sending_wait_for_each_other() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.charge("k").await;
    let removal = "SELECT payments.take_out($1, $2)";
    let mut removing = pool.begin().await.unwrap();
    sqlx::query(removal)
        .bind(&w.user)
        .bind(&w.method)
        .execute(&mut *removing)
        .await
        .unwrap();
    let committing = async {
        someone_waits(&mut removing).await;
        removing.commit().await.unwrap();
    };
    tokio::join!(w.run(), committing);
    assert_eq!((w.state("k").await, w.sent().len()), (Stands::Cancelled, 0));

    let w = world(&pool, Card::Good).await;
    w.charge("k").await;
    let claimed = w.charging.claim().await.unwrap().unwrap();
    let mut sending = pool.begin().await.unwrap();
    let send = sqlx::query(SEND_SQL)
        .bind(&claimed.charge.id)
        .bind(claimed.charge.tries)
        .bind(REPEAT_HOURS);
    send.execute(&mut *sending).await.unwrap();
    let committing = async {
        someone_waits(&mut sending).await;
        sending.commit().await.unwrap();
    };
    tokio::join!(w.remove_method(), committing);
    let sent: bool = sqlx::query_scalar("SELECT first_sent_at IS NOT NULL FROM payments.charges WHERE id = $1")
        .bind(&claimed.charge.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(sent, "the removal sees that it was sent");
}

#[tokio::test]
async fn nothing_new_is_charged_for_a_deleted_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    w.charge("before").await;
    w.delete_person().await;
    assert_eq!(w.ask(w.new_charge("k")).await.unwrap(), ChargeAnswer::AccountDeleted);
    w.run().await;
    assert_eq!((w.state("before").await, w.sent().len()), (Stands::Cancelled, 0));
}

/// The webhook comes while the answer to the charge is on its way: it ends once, and what was told meanwhile is not
/// forgotten when the answer decides nothing.
#[tokio::test]
async fn a_webhook_before_the_answer_has_the_charge_looked_up_once_more() {
    let Some(pool) = test_pool().await else { return };
    for card in [Card::Good, Card::PendingFirst] {
        let w = world(&pool, card).await;
        let charge = w.charge("k").await;
        w.provider.holds.store(true, Ordering::SeqCst);
        let telling = async {
            w.provider.made.notified().await;
            let mut told = held(&w, &charge).await;
            if card == Card::PendingFirst {
                w.provider.fake.age_payment(&told.payment_ref).await;
                told = held(&w, &charge).await;
            }
            assert_eq!(told.state, ChargeState::Succeeded);
            assert!(matches!(take(&w, told).await, Taken::Until(_)));
            assert!(!w.another().next().await.unwrap(), "nobody else takes it meanwhile");
            w.provider.answer.notify_one();
        };
        assert!(tokio::join!(w.charging.next(), telling).0.unwrap());
        w.run().await;
        assert_eq!(w.state("k").await, Stands::Succeeded, "{card:?}");
        assert_eq!((w.told("k").await.len(), w.sent().len()), (1, 1), "{card:?}");
        assert_eq!(take(&w, held(&w, &charge).await).await, Taken::Done, "a late webhook");
    }
}

/// Money that came after another end is told once and the end stays; a second payment beside it waits.
#[tokio::test]
async fn a_payment_after_another_end_is_told_once_as_late() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Declined).await;
    let charge = w.charge("k").await;
    w.run().await;
    let cancelled = held(&w, &charge).await;
    assert_eq!(take(&w, cancelled.clone()).await, Taken::Done);
    let paid = w
        .provider
        .fake
        .move_payment(&cancelled.payment_ref, ChargeState::Succeeded)
        .await;
    let other_amount = HeldCharge {
        amount: 1,
        ..paid.clone()
    };
    assert!(matches!(take(&w, other_amount).await, Taken::NotYet(_)));
    for _ in 0..2 {
        assert_eq!(take(&w, paid.clone()).await, Taken::Done);
    }
    let read = w.read("k").await;
    assert_eq!((read.state, read.paid_late), (Stands::Declined, true));
    assert_eq!(w.told("k").await, ["declined", "succeeded_late"]);
    let second = HeldCharge {
        payment_ref: "second".into(),
        ..paid.clone()
    };
    assert!(matches!(take(&w, second).await, Taken::NotYet(_)));
    assert_eq!(w.read("k").await.payment_ref, read.payment_ref);
    let elsewhere = HeldCharge {
        charge_id: Some("theirs".into()),
        payment_ref: "theirs".into(),
        ..paid
    };
    assert_eq!(take(&w, elsewhere).await, Taken::Done);
}

#[tokio::test]
async fn another_payment_under_the_mark_is_left_to_the_operator() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::LostMade).await;
    let charge = w.charge("k").await;
    w.run().await;
    sqlx::query("UPDATE payments.fake_payments SET amount = 1 WHERE charge_id = $1")
        .bind(&charge.id)
        .execute(&pool)
        .await
        .unwrap();
    w.run_again().await;
    assert_eq!(w.attention("k").await.as_deref(), Some("other_payment"));
    assert_eq!((w.state("k").await, w.sent().len()), (Stands::Waiting, 1));
}

/// A charge is held by its id before the provider was asked, and keeps the account from being changed until it ends.
#[tokio::test]
async fn an_open_charge_is_known_to_the_webhooks_and_keeps_its_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let charge = w.charge("k").await;
    let holds = async |account: &str, id: Option<&str>, payment_ref: &str| -> bool {
        sqlx::query_scalar(crate::webhooks::HELD_CHARGE_SQL)
            .bind(w.name)
            .bind(account)
            .bind("test")
            .bind(id)
            .bind(payment_ref)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    assert!(holds("a", Some(&charge.id), "unknown").await);
    assert!(!holds("b", Some(&charge.id), "unknown").await);
    assert!(matches!(w.save_key("b", Some(1)).await, Saved::StillOpen(_)));
    assert_eq!(w.save_key("a", Some(1)).await, Saved::Done, "the same account");
    w.run().await;
    let payment_ref = w.read("k").await.payment_ref.unwrap();
    assert!(holds("a", None, &payment_ref).await && !holds("a", None, "unknown").await);

    assert_eq!(w.save_key("b", Some(2)).await, Saved::Done);
    let away = w.ask(w.new_charge("new")).await.unwrap_err();
    assert_eq!(away.status, Status::Unavailable);
    assert_eq!(
        w.charging.charge_by_key(w.name.into(), "new".into()).await.unwrap(),
        None
    );
}

/// The operator changes the key between the reading of the account and the making.
#[tokio::test]
async fn a_charge_is_not_made_under_a_key_that_was_changed_meanwhile() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, Card::Good).await;
    let mut operator = pool.begin().await.unwrap();
    sqlx::query("UPDATE payments.secrets SET version = version + 1 WHERE provider = $1")
        .bind(w.name)
        .execute(&mut *operator)
        .await
        .unwrap();
    let new = w.new_charge("k");
    let committing = async {
        someone_waits(&mut operator).await;
        operator.commit().await.unwrap();
    };
    let (made, ()) = tokio::join!(w.charging.make(&new, Some(1)), committing);
    assert!(matches!(made.unwrap(), Made::Refused(NotMade::SecretsChanged)));
    w.charge("k").await;
}

#[test]
fn what_a_charge_may_be_made_of() {
    let good = NewCharge {
        caller: "store".into(),
        key: "order/1:2".into(),
        user_id: "u".into(),
        method_id: "m".into(),
        amount: 1,
        currency: "PLN".into(),
        statement: "SHOP order 1".into(),
    };
    assert!(check(&good).is_ok());
    let bad: [fn(&mut NewCharge); 10] = [
        |c| c.caller = String::new(),
        |c| c.key = "a b".into(),
        |c| c.key = "\0".into(),
        |c| c.amount = 0,
        |c| c.amount = MAX_CHARGE_AMOUNT + 1,
        |c| c.currency = "pln".into(),
        |c| c.statement = "123".into(),
        |c| c.statement = "a\"b".into(),
        |c| c.statement = "zażółć".into(),
        |c| c.statement = "a".repeat(23),
    ];
    for change in bad {
        let mut charge = good.clone();
        change(&mut charge);
        assert_eq!(check(&charge).unwrap_err().status, Status::Invalid, "{charge:?}");
    }
}
