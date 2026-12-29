use std::time::Duration;

use opsapi::Identity;
use paymentsevents::PeriodDue;
use shippingapi::BookAddressAnswer;
use storeapi::{ChargeDecline, ChargeRefusal, RecurringCharge, RecurringPriceAnswer, RecurringRefusal};
use subscriptionsapi::*;

use super::on_period_due;
use crate::fake_orders::Trouble;
use crate::fake_person::price;
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

const TODAY: &str = "(now() AT TIME ZONE 'Europe/Warsaw')::date";

const PERIODS: &str =
    "(SELECT string_agg(concat_ws(' ', number, state, attempt, closed_at IS NOT NULL), ', ' ORDER BY number) \
                       FROM subscriptions.periods)";

fn ann() -> Identity {
    Identity::user(ANN)
}

impl Shop {
    /// A pass of the worker.
    async fn work(&self) {
        self.svc.work_due_periods().await.unwrap();
    }

    /// As if the time of everything that waits had come, a lease that nobody ended too.
    async fn time_passes(&self) {
        self.run(
            "UPDATE subscriptions.periods SET next_at = now(), leased_until = now() \
             WHERE closed_at IS NULL AND next_at < 'infinity'",
        )
        .await;
    }

    /// As if the day the open period may be charged had come.
    async fn charge_day(&self) {
        self.run("UPDATE subscriptions.periods SET charge_from = now(), next_at = now() WHERE closed_at IS NULL")
            .await;
    }

    async fn periods(&self) -> String {
        self.read(PERIODS).await
    }

    /// `payments` tells a period of the only subscription.
    async fn strike(&self) {
        let due = PeriodDue {
            schedule_id: "schedule".into(),
            caller: "subscriptions".into(),
            reference: self.text("SELECT schedule_ref FROM subscriptions.subscriptions").await,
            user_id: ANN.into(),
            method_id: "card".into(),
            period: 2,
            day: self.day(0).await,
            skipped: 0,
            next_day: self.day(28).await,
            zone: "Europe/Warsaw".into(),
        };
        let mut conn = self.pool.acquire().await.unwrap();
        on_period_due(&mut conn, &due).await.unwrap();
    }

    /// An active subscription with its second period opened, three days before its delivery.
    async fn second_period(&self) -> KeptSubscription {
        self.delivered().await;
        self.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 3"
        ))
        .await;
        self.strike().await;
        self.list().await.remove(0)
    }

    async fn hand_over_mails(&self) {
        self.run("SELECT subscriptions.mail_handed_over(id, 3) FROM subscriptions.mails WHERE sent_at IS NULL")
            .await;
    }

    /// The second period told and its mail handed over.
    async fn told_period(&self) -> KeptSubscription {
        self.second_period().await;
        self.work().await;
        self.hand_over_mails().await;
        self.list().await.remove(0)
    }

    /// `total state` of each order made, with its charge.
    fn orders(&self) -> Vec<String> {
        let made = self.orders.made.lock().unwrap();
        let shown = made.iter().map(|o| {
            let charged = if o.charged.is_some() { " charged" } else { "" };
            format!("{} {}{charged}", o.total, o.state)
        });
        shown.collect()
    }

    fn charges_become(&self, answer: RecurringCharge) {
        *self.orders.charge.lock().unwrap() = answer;
    }

    fn costs(&self, total: i64) {
        *self.person.price.lock().unwrap() = Ok(price(total));
    }
}

/// The calls are to open the order, to give it the address and to charge it.
#[tokio::test]
async fn a_stop_at_any_call_ends_in_one_order_and_one_charge() {
    for (at, trouble) in [
        (0, Trouble::Hold),
        (1, Trouble::Hold),
        (1, Trouble::LoseAnswer),
        (2, Trouble::Hold),
        (2, Trouble::LoseAnswer),
        (3, Trouble::Hold),
        (3, Trouble::LoseAnswer),
    ] {
        on_own_database(async |pool| {
            let shop = Shop::new(pool, true).await;
            *shop.orders.trouble.lock().unwrap() = Some((at, trouble));
            shop.start("key", shop.wish()).await.unwrap();
            // The process stops while a call hangs.
            let stopped = tokio::time::timeout(Duration::from_millis(500), shop.work()).await;
            assert_eq!(stopped.is_err(), at > 0 && trouble == Trouble::Hold, "{at} {trouble:?}");
            if at > 0 {
                assert_eq!(shop.periods().await, "1 charging 1 f", "{at} {trouble:?}");
                shop.work().await;
                assert_eq!(
                    shop.periods().await,
                    "1 charging 1 f",
                    "{at} {trouble:?}: nobody else has it meanwhile"
                );
                shop.time_passes().await;
                shop.work().await;
            }
            assert_eq!(shop.periods().await, "1 paid 1 t", "{at} {trouble:?}");
            assert_eq!(shop.orders(), ["3300 paid charged"], "{at} {trouble:?}");
            let made = shop.orders.made.lock().unwrap()[0].clone();
            assert_eq!(made.address.as_deref(), Some("home ann@example.com pl"));
            assert_eq!((made.cart.quantity, made.cart.discount_percent), (2, 10));
            shop.time_passes().await;
            shop.work().await;
            assert_eq!(shop.orders().len(), 1);
            let kept = "(SELECT concat_ws(' ', attempt, total, outcome, order_id) FROM subscriptions.orders)";
            assert_eq!(shop.read(kept).await, format!("1 3300 paid {}", made.id));
        })
        .await;
    }
}

#[tokio::test]
async fn of_two_workers_one_has_the_period_and_a_late_one_changes_nothing() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.start("key", shop.wish()).await.unwrap();
        tokio::join!(shop.work(), shop.work());
        assert_eq!(
            shop.orders.calls.lock().unwrap().as_slice(),
            ["open", "address", "charge"]
        );

        // The first one waits so long that its lease ends; the other one opens the order. What the first one hears then,
        // that the order would cost too much, is of a moment before.
        shop.run("DELETE FROM subscriptions.orders").await;
        shop.run(
            "UPDATE subscriptions.periods SET state = 'open', closed_at = NULL, next_at = now(), charge_from = now()",
        )
        .await;
        shop.orders.made.lock().unwrap().clear();
        shop.orders.calls.lock().unwrap().clear();
        *shop.orders.trouble.lock().unwrap() = Some((1, Trouble::Hold));
        shop.charges_become(RecurringCharge::Charging);
        let other = async {
            while shop.orders.calls.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            shop.time_passes().await;
            shop.work().await;
            assert_eq!(shop.orders(), ["3300 pending charged"]);
            shop.orders.made.lock().unwrap()[0].key = "not found by the late one".into();
            shop.costs(9_900);
            shop.orders.release.add_permits(1);
        };
        tokio::join!(shop.work(), other);
        assert_eq!(shop.periods().await, "1 charging 1 f");
        shop.charges_become(RecurringCharge::Paid);
        shop.time_passes().await;
        shop.work().await;
        assert_eq!(
            (shop.periods().await.as_str(), shop.orders()),
            ("1 paid 1 t", vec!["3300 paid charged".to_owned()])
        );
    })
    .await;
}

#[tokio::test]
async fn a_period_told_twice_is_opened_once_and_the_clock_is_set_to_the_next_day() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let first = shop.second_period().await;
        let stands = "(SELECT concat_ws(' ', next_delivery, schedule_ask_at IS NOT NULL, skipped) FROM subscriptions.subscriptions)";
        let next = shop
            .read(&format!(
                "(SELECT subscriptions.day_following({TODAY} + 3, 1, subscriptions.wished_day(id), 3) FROM subscriptions.subscriptions)"
            ))
            .await;
        let open = first.open.clone().unwrap();
        assert_eq!((open.number, open.day, open.told), (2, shop.day(3).await, false));
        assert_eq!(shop.read(stands).await, format!("{next} t 0"));
        shop.svc.tell_due_schedules().await.unwrap();
        let clock = shop.payments.stands.lock().unwrap()[0].1.next_day.clone();
        assert_eq!(clock, Some(shop.read(&format!("'{next}'::date - 3")).await));
        assert_eq!(shop.read(stands).await, format!("{next} f 0"));

        shop.strike().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 1 f");
        assert_eq!(shop.read(stands).await, format!("{next} t 0"), "the clock is set again");
        assert_eq!(shop.list().await[0].version, first.version + 1);

        // A paused one opens nothing, neither does a schedule it no longer has.
        shop.svc.pause_subscription(ann(), first.subscription.id.clone()).await.unwrap();
        shop.strike().await;
        shop.run("UPDATE subscriptions.subscriptions SET state = 'active', schedule_ref = 'new'").await;
        let mut conn = shop.pool.acquire().await.unwrap();
        sqlx::query("SELECT subscriptions.open_period('old', 'Europe/Warsaw', 3)")
            .execute(&mut *conn)
            .await
            .unwrap();
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paused 1 t");
    })
    .await;
}

#[tokio::test]
async fn nothing_is_charged_before_the_mail_and_three_days_and_never_more_than_it_said() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.second_period().await;
        for _ in 0..3 {
            shop.work().await;
            shop.time_passes().await;
        }
        let mails = "(SELECT string_agg(concat_ws(' ', kind, period, telling, facts->>'total', facts->>'day'), ', ' \
                     ORDER BY telling) FROM subscriptions.mails)";
        let day = shop.day(3).await;
        assert_eq!(shop.read(mails).await, format!("coming 2 1 3300 {day}"));
        assert!(shop.orders().is_empty() && !shop.list().await[0].open.as_ref().unwrap().told);

        shop.hand_over_mails().await;
        let from = "(SELECT concat_ws(' ', charge_from - now() BETWEEN interval '71 hours' AND interval '72 hours', \
                    next_at = charge_from) FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(from).await, "t t");
        shop.time_passes().await;
        shop.work().await;
        assert_eq!(shop.read(from).await, "t f");
        assert!(shop.orders().is_empty() && shop.list().await[0].open.as_ref().unwrap().told);

        // It costs more on the day: nothing is made, and it is told and waited for anew.
        shop.costs(3_500);
        shop.charge_day().await;
        shop.work().await;
        assert!(shop.orders().is_empty());
        shop.work().await;
        assert_eq!(
            shop.read(mails).await,
            format!("coming 2 1 3300 {day}, coming 2 2 3500 {day}")
        );
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 2 f");
        shop.time_passes().await;
        shop.work().await;
        assert!(shop.orders().is_empty());

        // A lower total is simply charged.
        shop.hand_over_mails().await;
        shop.costs(3_100);
        shop.charge_day().await;
        shop.work().await;
        assert_eq!(
            (shop.periods().await.as_str(), shop.orders()),
            ("1 paid 1 t, 2 paid 2 t", vec!["3100 paid charged".into()])
        );
    })
    .await;
}

#[tokio::test]
async fn after_a_stop_over_the_day_the_mail_still_comes_three_days_before_the_charge() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.second_period().await;
        shop.work().await;
        shop.run(format!(
            "UPDATE subscriptions.periods SET day = {TODAY} - 5 WHERE number = 2"
        ))
        .await;
        shop.hand_over_mails().await;
        shop.time_passes().await;
        shop.work().await;
        assert!(shop.orders().is_empty());
        let from = "(SELECT charge_from - now() > interval '71 hours' FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(from).await, "t");

        // Nothing ran for months: the last day that passed is opened, the others are counted.
        shop.run("UPDATE subscriptions.periods SET state = 'paid', closed_at = now()")
            .await;
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET skip_period = 3, \
             next_delivery = subscriptions.day_after({TODAY}, -3, subscriptions.wished_day(id))"
        ))
        .await;
        shop.strike().await;
        let stands = shop.list().await.remove(0);
        let open = stands.open.unwrap();
        assert_eq!((open.number, open.day, open.skipped), (3, shop.day(3).await, false));
        assert_eq!(stands.skipped, 3);
        assert!(stands.subscription.next_delivery.unwrap() > shop.day(3).await);
    })
    .await;
}

/// A change while the price is asked, and one while the mail is on its way.
#[tokio::test]
async fn a_total_told_for_other_contents_makes_nothing_chargeable() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.second_period().await;
        let quantity = |quantity| SubscriptionChange {
            quantity: Some(quantity),
            ..Default::default()
        };
        let lease: String =
            sqlx::query_scalar("SELECT t->>'lease' FROM subscriptions.take_periods(1, interval '1 minute') t")
                .fetch_one(&shop.pool)
                .await
                .unwrap();
        let seen = shop.change(&seen, quantity(3)).await.unwrap();
        shop.run(format!(
            "SELECT subscriptions.tell_period(subscription_id, 2, '{lease}', 2, 'courier', 3300, 'PLN', interval '1 hour') \
             FROM subscriptions.periods WHERE number = 2"
        ))
        .await;
        assert_eq!(shop.read("(SELECT count(*) FROM subscriptions.mails)").await, "0");

        shop.costs(4_200);
        shop.work().await;
        shop.change(&seen, quantity(4)).await.unwrap();
        shop.hand_over_mails().await;
        let chargeable = "(SELECT concat_ws(' ', told_total, charge_from IS NOT NULL) FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(chargeable).await, "4200 f");
        shop.costs(5_100);
        shop.work().await;
        shop.hand_over_mails().await;
        assert_eq!(shop.read(chargeable).await, "5100 t");
    })
    .await;
}

#[tokio::test]
async fn a_skip_a_pause_or_an_end_before_the_charge_leaves_nothing_to_pay() {
    for step in ["opened", "told", "handed over"] {
        for wish in ["skip", "pause", "end"] {
            on_own_database(async |pool| {
                let shop = Shop::new(pool, true).await;
                shop.second_period().await;
                if step != "opened" {
                    shop.work().await;
                }
                if step == "handed over" {
                    shop.hand_over_mails().await;
                }
                let id = shop.list().await[0].subscription.id.clone();
                let state = match wish {
                    "skip" => {
                        let skipped = shop.svc.skip_delivery(ann(), id, 2, true).await.unwrap();
                        assert!(skipped.open.unwrap().skipped);
                        shop.run(format!("UPDATE subscriptions.periods SET day = {TODAY}"))
                            .await;
                        "skipped"
                    }
                    "pause" => {
                        shop.svc.pause_subscription(ann(), id).await.unwrap();
                        "paused"
                    }
                    _ => {
                        shop.svc.end_subscription(ann(), id).await.unwrap();
                        "ended"
                    }
                };
                shop.run("UPDATE subscriptions.periods SET charge_from = now() WHERE charge_from IS NOT NULL")
                    .await;
                for _ in 0..2 {
                    shop.hand_over_mails().await;
                    shop.time_passes().await;
                    shop.work().await;
                }
                assert_eq!(
                    shop.periods().await,
                    format!("1 paid 1 t, 2 {state} 1 t"),
                    "{step} {wish}"
                );
                assert!(shop.orders.calls.lock().unwrap().is_empty(), "{step} {wish}");
                assert_eq!(shop.list().await[0].skipped, i64::from(wish == "skip"), "{step} {wish}");
            })
            .await;
        }
    }
}

/// Up to the moment the charge is decided a pause stops it, after that the charge ends as it ends.
#[tokio::test]
async fn a_pause_during_the_charging_stops_what_was_not_asked_for() {
    for (at, ended) in [(1, "paused"), (2, "paused"), (3, "paid")] {
        for wish in ["pause", "end", "delete"] {
            on_own_database(async |pool| {
                let shop = Shop::new(pool, true).await;
                let seen = shop.told_period().await;
                let id = seen.subscription.id.clone();
                shop.charge_day().await;
                *shop.orders.trouble.lock().unwrap() = Some((at, Trouble::Hold));
                let other = async {
                    while shop.orders.calls.lock().unwrap().len() < at {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    let skip = shop.svc.skip_delivery(ann(), id.clone(), 2, true).await;
                    assert!(skip.unwrap_err().msg.starts_with(CHARGE_ON_ITS_WAY));
                    match wish {
                        "pause" => drop(shop.svc.pause_subscription(ann(), id.clone()).await.unwrap()),
                        "end" => drop(shop.svc.end_subscription(ann(), id.clone()).await.unwrap()),
                        _ => {
                            let mut conn = shop.pool.acquire().await.unwrap();
                            crate::purge::end_person(&mut conn, ANN).await.unwrap();
                        }
                    }
                    shop.orders.release.add_permits(1);
                };
                tokio::join!(shop.work(), other);
                let ended = if wish == "pause" || ended == "paid" {
                    ended
                } else {
                    "ended"
                };
                assert_eq!(
                    shop.periods().await,
                    format!("1 paid 1 t, 2 {ended} 1 t"),
                    "{at} {wish}"
                );
                let order = if ended == "paid" {
                    "3300 paid charged"
                } else {
                    "3300 cancelled"
                };
                assert_eq!(shop.orders(), [order], "{at} {wish}");
                if wish == "pause" && ended == "paused" {
                    let resumed = shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
                    assert_eq!(
                        resumed.subscription.next_delivery,
                        Some(shop.day(3).await),
                        "the day is given back"
                    );
                }
            })
            .await;
        }
    }
}

#[tokio::test]
async fn a_declined_charge_is_not_tried_again_until_the_person_changes_the_card() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.told_period().await;
        shop.charge_day().await;
        shop.charges_become(RecurringCharge::Charging);
        shop.work().await;
        shop.charges_become(RecurringCharge::GivenUp {
            declined: Some(ChargeDecline::NoFunds),
        });
        *shop.orders.closing.lock().unwrap() = 1;
        shop.time_passes().await;
        shop.work().await;
        assert_eq!(
            shop.periods().await,
            "1 paid 1 t, 2 charging 1 f",
            "the order can still be paid"
        );
        shop.charges_become(RecurringCharge::Paid);
        for _ in 0..3 {
            shop.time_passes().await;
            shop.work().await;
        }
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 2 f");
        assert_eq!(shop.orders(), ["3300 cancelled charged"]);

        // The next one that comes due meanwhile is passed over and told.
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 3"
        ))
        .await;
        shop.strike().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 2 f, 3 skipped 1 t");
        let told = "(SELECT count(*) FROM subscriptions.mails WHERE (kind, period) = ('skipped', 3))";
        assert_eq!(shop.read(told).await, "1");

        shop.payments
            .method
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .id = "new".into();
        let seen = shop.list().await.remove(0);
        assert_eq!((seen.obstacle.as_deref(), seen.skipped), (Some("charge_declined"), 1));
        let card = SubscriptionChange {
            method_id: Some("new".into()),
            ..Default::default()
        };
        shop.change(&seen, card).await.unwrap();
        shop.work().await;
        assert_eq!(shop.orders(), ["3300 cancelled charged", "3300 paid charged"]);
        assert_eq!(shop.orders.made.lock().unwrap()[1].charged.as_deref(), Some("new"));
        let kept =
            "(SELECT string_agg(concat_ws(' ', attempt, outcome), ', ' ORDER BY attempt) FROM subscriptions.orders)";
        assert_eq!(shop.read(kept).await, "1 declined_no_funds, 2 paid");
        assert_eq!(shop.list().await[0].obstacle, None);
    })
    .await;
}

#[tokio::test]
async fn months_are_counted_from_the_wished_day_also_after_a_day_that_was_put_off() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        for (day, months, wished, next) in [
            ("2027-01-31", 1, 31, "2027-02-28"),
            ("2027-02-28", 1, 31, "2027-03-31"),
            ("2027-02-02", 1, 31, "2027-02-28"),
            ("2027-02-02", 3, 31, "2027-04-30"),
            ("2027-02-01", 1, 1, "2027-03-01"),
            ("2027-02-01", 1, 30, "2027-02-28"),
        ] {
            let following = format!("subscriptions.day_following('{day}', {months}, {wished}, 3)");
            assert_eq!(shop.read(&following).await, next, "{day} {months} {wished}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_card_changed_while_the_old_one_is_checked_is_the_one_that_is_charged() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.told_period().await;
        shop.charge_day().await;
        *shop.person.hold_contact.lock().unwrap() = true;
        let other = async {
            while *shop.person.hold_contact.lock().unwrap() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let card = SubscriptionChange {
                method_id: Some("new".into()),
                ..Default::default()
            };
            shop.payments
                .method
                .lock()
                .unwrap()
                .as_mut()
                .unwrap()
                .as_mut()
                .unwrap()
                .id = "new".into();
            shop.change(&seen, card).await.unwrap();
            shop.person.release.add_permits(1);
        };
        tokio::join!(shop.work(), other);
        assert_eq!(
            (shop.periods().await.as_str(), shop.orders()),
            ("1 paid 1 t, 2 open 1 f", vec![])
        );
        shop.work().await;
        assert_eq!(shop.orders(), ["3300 paid charged"], "due again at once");
        assert_eq!(shop.orders.made.lock().unwrap()[0].charged.as_deref(), Some("new"));
    })
    .await;
}

/// The process stops with the order kept and the charge not asked for, or asked for with a lost answer; or `store` had said
/// that the charge stands.
#[tokio::test]
async fn a_pause_or_an_end_after_a_stop_gives_up_an_order_without_a_known_charge() {
    for (before, orders, period) in [
        ("not asked", "3300 cancelled", "stopped"),
        ("answer lost", "3300 paid charged", "paid"),
        ("stands", "3300 paid charged", "paid"),
    ] {
        for wish in ["paused", "ended"] {
            on_own_database(async |pool| {
                let shop = Shop::new(pool, true).await;
                let id = shop.told_period().await.subscription.id;
                shop.charge_day().await;
                match before {
                    "not asked" => *shop.orders.trouble.lock().unwrap() = Some((3, Trouble::Hold)),
                    "answer lost" => *shop.orders.trouble.lock().unwrap() = Some((3, Trouble::LoseAnswer)),
                    _ => shop.charges_become(RecurringCharge::Charging),
                }
                let _ = tokio::time::timeout(Duration::from_millis(500), shop.work()).await;
                shop.charges_become(RecurringCharge::Paid);
                if wish == "paused" {
                    shop.svc.pause_subscription(ann(), id).await.unwrap();
                } else {
                    shop.svc.end_subscription(ann(), id).await.unwrap();
                }
                shop.time_passes().await;
                shop.work().await;
                let state = if period == "paid" { period } else { wish };
                assert_eq!(
                    shop.periods().await,
                    format!("1 paid 1 t, 2 {state} 1 t"),
                    "{before} {wish}"
                );
                assert_eq!(shop.orders(), [orders], "{before} {wish}");
                let last = *shop.orders.calls.lock().unwrap().last().unwrap();
                assert_eq!(
                    last,
                    if before == "stands" { "charge" } else { "give up" },
                    "{before} {wish}"
                );
            })
            .await;
        }
    }
}

#[tokio::test]
async fn an_obstacle_keeps_its_day_through_the_daily_tries_and_ends_with_a_paid_order() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.told_period().await;
        shop.charge_day().await;
        let refusal = |refusal| RecurringCharge::Refused(refusal);
        for (word, charge, address, price_answer) in [
            ("out_of_stock", None, None, Some(RecurringRefusal::OutOfStock)),
            ("no_address", None, Some(BookAddressAnswer::AddressGone), None),
            ("no_delivery", None, Some(BookAddressAnswer::NotToAnAddress), None),
            (
                "method_unusable",
                Some(refusal(ChargeRefusal::MethodExpired)),
                None,
                None,
            ),
            (
                "not_chargeable",
                Some(refusal(ChargeRefusal::NotChargeable)),
                None,
                None,
            ),
        ] {
            shop.charges_become(charge.unwrap_or(RecurringCharge::Paid));
            *shop.orders.address.lock().unwrap() = address.unwrap_or(BookAddressAnswer::Set);
            *shop.person.price.lock().unwrap() = Ok(price_answer.map_or(price(3_300), RecurringPriceAnswer::Refused));
            shop.time_passes().await;
            shop.work().await;
            let stands = "(SELECT concat_ws(' ', state, obstacle, obstacle_since > now() - interval '1 hour', \
                          next_at > now() + interval '23 hours') FROM subscriptions.periods WHERE number = 2)";
            assert_eq!(shop.read(stands).await, format!("open {word} t t"));
            shop.run("UPDATE subscriptions.periods SET obstacle_since = now() - interval '2 days' WHERE number = 2")
                .await;
            shop.time_passes().await;
            shop.work().await;
            assert_eq!(shop.read(stands).await, format!("open {word} f t"));
            assert_eq!(shop.list().await[0].obstacle.as_deref(), Some(word));
        }
        let made = shop.orders();
        assert!(
            !made.is_empty() && made.iter().all(|o| o == "3300 cancelled"),
            "{made:?}"
        );
        shop.charges_become(RecurringCharge::Paid);
        shop.time_passes().await;
        shop.work().await;
        assert_eq!(shop.orders().last().unwrap(), "3300 paid charged");
        let left =
            "(SELECT concat_ws(' ', state, obstacle, obstacle_since) FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(left).await, "paid");
    })
    .await;
}

#[tokio::test]
async fn an_order_that_waits_for_the_customer_or_is_not_known_is_only_asked_about() {
    on_own_database(async |pool| {
        for (answer, obstacle, error) in [
            (RecurringCharge::ByHand, Some("customer_needed"), "f"),
            (RecurringCharge::CheckoutOpen, None, "f"),
            (RecurringCharge::UnknownOrder, None, "t"),
        ] {
            let shop = Shop::new(pool.clone(), true).await;
            shop.run("TRUNCATE subscriptions.subscriptions CASCADE").await;
            shop.told_period().await;
            shop.charge_day().await;
            shop.charges_become(answer);
            for _ in 0..2 {
                shop.time_passes().await;
                shop.work().await;
            }
            assert_eq!(shop.periods().await, "1 paid 1 t, 2 charging 1 f", "{answer:?}");
            assert_eq!(shop.orders().len(), 1, "{answer:?}");
            assert_eq!(shop.list().await[0].obstacle.as_deref(), obstacle, "{answer:?}");
            let failed = "(SELECT last_error IS NOT NULL FROM subscriptions.periods WHERE number = 2)";
            assert_eq!(shop.read(failed).await, error, "{answer:?}");
            shop.orders.made.lock().unwrap()[0].state = "paid";
            shop.charges_become(RecurringCharge::Paid);
            shop.time_passes().await;
            shop.work().await;
            assert_eq!(shop.periods().await, "1 paid 1 t, 2 paid 1 t", "{answer:?}");
        }
    })
    .await;
}

/// A period opened weeks late, and one opened in time that is paid weeks late.
#[tokio::test]
async fn the_delivery_after_a_late_one_is_not_a_few_days_away_unless_the_person_chose_it() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.delivered().await;
        // The wished day of the month is that of the first period.
        let plan = async |first: i64| {
            shop.run(format!("UPDATE subscriptions.periods SET day = {TODAY} - {first} WHERE number = 1")).await;
            shop.run(format!("UPDATE subscriptions.subscriptions SET skipped = 0, next_delivery = {TODAY} - {first}"))
                .await;
        };
        let apart = "(SELECT concat_ws(' ', next_delivery - (now() AT TIME ZONE 'Europe/Warsaw')::date > 15, skipped, \
                     (SELECT count(*) FROM subscriptions.mails WHERE kind = 'skipped')) FROM subscriptions.subscriptions)";
        plan(23).await;
        shop.strike().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 1 f");
        assert_eq!(shop.read(apart).await, "t 1 1", "opened late");

        shop.work().await;
        shop.hand_over_mails().await;
        shop.charge_day().await;
        shop.run(format!("UPDATE subscriptions.periods SET day = {TODAY} - 25 WHERE number = 2")).await;
        shop.run(format!("UPDATE subscriptions.subscriptions SET skipped = 0, next_delivery = {TODAY} + 5")).await;
        shop.work().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paid 1 t");
        assert_eq!(shop.read(apart).await, "t 1 2", "paid late");

        // Paid in time, with the next one moved near by the person.
        shop.run(format!(
            "UPDATE subscriptions.periods SET state = 'open', closed_at = NULL, day = {TODAY} WHERE number = 2"
        ))
        .await;
        shop.run("DELETE FROM subscriptions.orders").await;
        shop.run(format!("UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 5")).await;
        shop.time_passes().await;
        shop.work().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paid 1 t");
        assert_eq!(shop.read(apart).await, "f 1 2", "chosen");
    })
    .await;
}
