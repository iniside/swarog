use storeapi::{ChargeDecline, RecurringCharge};
use subscriptionsapi::*;

use super::{ann, TODAY};
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

const BY_HAND_OVER: RecurringCharge = RecurringCharge::GivenUp { declined: None };

fn declined(reason: ChargeDecline) -> RecurringCharge {
    RecurringCharge::GivenUp { declined: Some(reason) }
}

impl Shop {
    /// The second period with its charge asked for once and answered so.
    async fn charged(&self, answer: RecurringCharge) {
        self.told_period().await;
        self.charge_day().await;
        self.charges_become(answer);
        self.work().await;
    }

    /// The next pass of whatever waits, with that answer about its charge.
    async fn then(&self, answer: RecurringCharge) {
        self.charges_become(answer);
        self.time_passes().await;
        self.work().await;
    }

    /// The outcomes of the orders of the second period, in order.
    async fn outcomes(&self) -> String {
        self.read(
            "(SELECT string_agg(coalesce(outcome, '?'), ', ' ORDER BY attempt) FROM subscriptions.orders WHERE number = 2)",
        )
        .await
    }

    /// `kind telling` of the mails of the second period but the one before its charge.
    async fn told(&self) -> String {
        self.read(
            "(SELECT string_agg(concat_ws(' ', kind, telling), ', ' ORDER BY telling, kind) FROM subscriptions.mails \
             WHERE period = 2 AND kind <> 'coming')",
        )
        .await
    }

    /// In how many hours the second period is looked at again.
    async fn due_in(&self) -> String {
        self.read(
            "(SELECT round(extract(epoch FROM next_at - now()) / 3600) FROM subscriptions.periods WHERE number = 2)",
        )
        .await
    }

    /// Another card is saved and chosen.
    async fn take_card(&self, card: &str) -> KeptSubscription {
        self.payments
            .method
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .id = card.into();
        let seen = self.list().await.remove(0);
        let change = SubscriptionChange {
            method_id: Some(card.into()),
            ..Default::default()
        };
        self.change(&seen, change).await.unwrap()
    }
}

/// What the cards of the pretended provider come to: always good, declined, the customer needed, the answer lost with the
/// payment made and without.
#[tokio::test]
async fn each_end_of_a_charge_brings_the_period_where_it_belongs() {
    use RecurringCharge::*;
    for (answers, period, outcomes, told, hours) in [
        (vec![Paid], "paid 1 t", "paid", "", None),
        (
            vec![declined(ChargeDecline::NoFunds)],
            "open 2 f",
            "declined_no_funds",
            "charge_failed 1",
            Some("72"),
        ),
        (
            vec![declined(ChargeDecline::Expired)],
            "open 2 f",
            "declined_expired",
            "charge_failed 1",
            Some("72"),
        ),
        (
            vec![declined(ChargeDecline::Refused)],
            "open 2 f",
            "declined_refused",
            "charge_failed 1",
            Some("72"),
        ),
        (
            vec![ByHand, ByHand],
            "charging 1 f",
            "?",
            "customer_needed 1",
            Some("0"),
        ),
        (vec![Charging, Charging, Paid], "paid 1 t", "paid", "", None),
        (
            vec![Charging, declined(ChargeDecline::NoFunds)],
            "open 2 f",
            "declined_no_funds",
            "charge_failed 1",
            Some("72"),
        ),
        // Ended as not made, which is no try the person has to know of.
        (vec![Charging, BY_HAND_OVER], "open 2 f", "unpaid", "", Some("1")),
    ] {
        on_own_database(async |pool| {
            let shop = Shop::new(pool, true).await;
            shop.charged(answers[0]).await;
            for answer in &answers[1..] {
                shop.then(*answer).await;
            }
            assert_eq!(shop.periods().await, format!("1 paid 1 t, 2 {period}"), "{answers:?}");
            assert_eq!(shop.outcomes().await, outcomes, "{answers:?}");
            assert_eq!(shop.told().await, told, "{answers:?}");
            assert_eq!(shop.orders().len(), 1, "{answers:?}");
            if let Some(hours) = hours {
                assert_eq!(shop.due_in().await, hours, "{answers:?}");
            }
        })
        .await;
    }
}

#[tokio::test]
async fn after_the_third_failed_try_the_subscription_pauses_and_goes_on_with_tries_of_its_own() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.charged(RecurringCharge::Charging).await;
        *shop.orders.closing.lock().unwrap() = 1;
        shop.then(declined(ChargeDecline::NoFunds)).await;
        // The fake cancels a declined order at once; the module still waits for the word that nothing can pay it.
        assert_eq!(
            shop.periods().await,
            "1 paid 1 t, 2 charging 1 f",
            "it can still be paid"
        );
        assert_eq!((shop.orders().len(), shop.told().await.as_str()), (1, ""));
        shop.then(declined(ChargeDecline::NoFunds)).await;
        assert_eq!(
            (shop.outcomes().await.as_str(), shop.due_in().await.as_str()),
            ("declined_no_funds", "72")
        );
        let seen = shop.list().await.remove(0);
        let open = seen.open.unwrap();
        assert_eq!(seen.obstacle.as_deref(), Some("charge_declined"));
        assert_eq!((open.charging, open.order_to_pay), (false, None));
        let promised = "(SELECT facts->>'next_try' FROM subscriptions.mails WHERE kind = 'charge_failed')";
        assert_eq!(open.next_try, Some(shop.read(promised).await));

        // Nothing is tried before its day.
        shop.work().await;
        assert_eq!(shop.orders().len(), 1);
        shop.then(declined(ChargeDecline::Refused)).await;
        assert_eq!(shop.due_in().await, "96");
        shop.then(declined(ChargeDecline::Refused)).await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paused 3 t");
        assert_eq!(
            shop.outcomes().await,
            "declined_no_funds, declined_refused, declined_refused"
        );
        assert_eq!(shop.told().await, "charge_failed 1, charge_failed 2, paused 3");
        let still_true = "(SELECT string_agg(kind, ', ') FROM subscriptions.mails m WHERE sent_at IS NULL \
                          AND subscriptions.mail_is_true(m))";
        assert_eq!(shop.read(still_true).await, "paused");
        assert_eq!(shop.orders(), ["3300 cancelled charged"; 3]);
        let paused = shop.list().await.remove(0);
        assert_eq!(paused.subscription.state, SubscriptionState::Paused);
        assert_eq!(
            (paused.state_reason.as_deref(), paused.open),
            (Some("charge_failed"), None)
        );
        shop.svc.tell_due_schedules().await.unwrap();
        assert_eq!(shop.payments.changes.lock().unwrap().last().unwrap(), "Paused");
        shop.then(RecurringCharge::Paid).await;
        assert_eq!(shop.orders().len(), 3);

        // Resumed, the next period has three tries again.
        shop.svc
            .resume_subscription(ann(), paused.subscription.id)
            .await
            .unwrap();
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 3"
        ))
        .await;
        shop.strike().await;
        shop.work().await;
        shop.hand_over_mails().await;
        shop.charge_day().await;
        shop.charges_become(declined(ChargeDecline::NoFunds));
        shop.work().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paused 3 t, 3 open 2 f");
    })
    .await;
}

#[tokio::test]
async fn another_card_is_tried_at_once_and_counts_as_a_try() {
    for (last, period) in [
        (RecurringCharge::Paid, "paid 3 t"),
        (declined(ChargeDecline::NoFunds), "paused 3 t"),
    ] {
        on_own_database(async |pool| {
            let shop = Shop::new(pool, true).await;
            shop.charged(declined(ChargeDecline::NoFunds)).await;
            shop.take_card("second").await;
            shop.work().await;
            assert_eq!(shop.due_in().await, "96", "declined at once too");
            shop.take_card("third").await;
            shop.charges_become(last);
            shop.work().await;
            assert_eq!(shop.periods().await, format!("1 paid 1 t, 2 {period}"));
            let made = shop.orders.made.lock().unwrap().clone();
            let cards: Vec<_> = made.iter().map(|o| o.charged.as_deref().unwrap()).collect();
            assert_eq!(cards, ["card", "second", "third"]);
        })
        .await;
    }
}

#[tokio::test]
async fn an_order_left_to_the_customer_is_paid_by_hand_or_counts_as_a_failed_try() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.charged(RecurringCharge::ByHand).await;
        let seen = shop.list().await.remove(0);
        assert_eq!(seen.obstacle.as_deref(), Some("customer_needed"));
        let open = seen.open.unwrap();
        let order = shop.orders.made.lock().unwrap()[0].id.clone();
        assert_eq!(
            (open.charging, open.order_to_pay, open.next_try),
            (true, Some(order.clone()), None)
        );
        let named = "(SELECT facts->>'order_id' FROM subscriptions.mails WHERE kind = 'customer_needed')";
        assert_eq!(shop.read(named).await, order);

        // The next one comes due meanwhile.
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 3"
        ))
        .await;
        shop.strike().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 charging 1 f, 3 skipped 1 t");
        let skipped = "(SELECT concat_ws(' ', (SELECT skipped FROM subscriptions.subscriptions), count(*)) \
                       FROM subscriptions.mails WHERE (kind, period) = ('skipped', 3))";
        assert_eq!(shop.read(skipped).await, "1 1");

        // Too late: its checkout is still open when the time is over, and is closed then.
        shop.then(RecurringCharge::CheckoutOpen).await;
        *shop.orders.closing.lock().unwrap() = 1;
        shop.then(BY_HAND_OVER).await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 charging 1 f, 3 skipped 1 t");
        shop.then(BY_HAND_OVER).await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 2 f, 3 skipped 1 t");
        assert_eq!(
            (shop.outcomes().await.as_str(), shop.due_in().await.as_str()),
            ("unpaid_by_hand", "72")
        );
        assert_eq!(shop.list().await[0].obstacle.as_deref(), Some("charge_declined"));

        // The second one runs out as well, the third is paid by hand.
        shop.then(RecurringCharge::ByHand).await;
        shop.then(BY_HAND_OVER).await;
        assert_eq!(shop.due_in().await, "96");
        shop.then(RecurringCharge::ByHand).await;
        shop.orders.made.lock().unwrap()[2].state = "paid";
        shop.then(RecurringCharge::ByHand).await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paid 3 t, 3 skipped 1 t");
        assert_eq!(shop.outcomes().await, "unpaid_by_hand, unpaid_by_hand, paid");
        assert_eq!(
            shop.told().await,
            "charge_failed 1, customer_needed 1, charge_failed 2, customer_needed 2, customer_needed 3"
        );
        let after = shop.list().await.remove(0);
        assert_eq!(
            (after.obstacle, after.subscription.state),
            (None, SubscriptionState::Active)
        );
    })
    .await;
}

/// While the order waits for the customer or has a checkout open; `paid` when the customer was faster.
#[tokio::test]
async fn a_pause_or_an_end_gives_up_an_order_that_waits_for_the_customer() {
    for waits in [RecurringCharge::ByHand, RecurringCharge::CheckoutOpen] {
        for wish in ["paused", "ended", "deleted"] {
            for paid in [false, true] {
                on_own_database(async |pool| {
                    let shop = Shop::new(pool, true).await;
                    shop.charged(waits).await;
                    let id = shop.list().await[0].subscription.id.clone();
                    match wish {
                        "paused" => drop(shop.svc.pause_subscription(ann(), id).await.unwrap()),
                        "ended" => drop(shop.svc.end_subscription(ann(), id).await.unwrap()),
                        _ => {
                            let mut conn = shop.pool.acquire().await.unwrap();
                            crate::purge::end_person(&mut conn, ANN).await.unwrap();
                        }
                    }
                    let case = format!("{waits:?} {wish} {paid}");
                    *shop.orders.closing.lock().unwrap() = 1;
                    shop.then(waits).await;
                    assert_eq!(shop.periods().await, "1 paid 1 t, 2 charging 1 f", "{case}");
                    if paid {
                        shop.orders.made.lock().unwrap()[0].state = "paid";
                    }
                    shop.then(waits).await;
                    let state = match (paid, wish) {
                        (true, _) => "paid",
                        (false, "paused") => "paused",
                        (false, _) => "ended",
                    };
                    assert_eq!(shop.periods().await, format!("1 paid 1 t, 2 {state} 1 t"), "{case}");
                    let outcome = if paid { "paid" } else { "stopped" };
                    assert_eq!(shop.outcomes().await, outcome, "{case}");
                    let charges = shop
                        .orders
                        .calls
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|c| **c == "charge")
                        .count();
                    assert_eq!((shop.orders().len(), charges), (1, 1), "{case}");
                    shop.then(RecurringCharge::Paid).await;
                    assert_eq!(shop.orders().len(), 1, "{case}");
                })
                .await;
            }
        }
    }
}

/// A pause while the bank is asked: its decline is no try to repeat, and the day is given back.
#[tokio::test]
async fn a_decline_after_a_pause_closes_the_period_without_another_try() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.charged(RecurringCharge::Charging).await;
        let id = shop.list().await[0].subscription.id.clone();
        shop.svc.pause_subscription(ann(), id).await.unwrap();
        shop.then(declined(ChargeDecline::NoFunds)).await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paused 1 t");
        assert_eq!(
            (shop.told().await.as_str(), shop.list().await[0].state_reason.as_deref()),
            ("", Some("customer"))
        );
    })
    .await;
}
