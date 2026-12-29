use paymentsapi::HeldMethodState;
use paymentsevents::{MethodChange, MethodChanged};
use shippingapi::BookAddressAnswer;
use storeapi::ChargeRefusal;

use super::*;
use crate::fake_payments::Script;
use crate::fake_person::price;
use crate::periods::{NOT_CHARGEABLE, OUT_OF_STOCK};

const CARD: &str = "card";

impl Shop {
    /// `payments` tells of the card, and the schedule is asked about.
    async fn card_becomes(&self, state: HeldMethodState, change: MethodChange) {
        self.payments.method_becomes(CARD, state);
        let told = MethodChanged {
            method_id: CARD.into(),
            user_id: ANN.into(),
            change,
            provider: "fake".into(),
        };
        let mut conn = self.pool.acquire().await.unwrap();
        crate::telling::on_method_changed(&mut conn, &told).await.unwrap();
        self.svc.tell_due_schedules().await.unwrap();
    }

    fn store_answers(&self, refusal: Option<RecurringRefusal>) {
        *self.person.price.lock().unwrap() = Ok(refusal.map_or(price(3_300), RecurringPriceAnswer::Refused));
    }

    async fn obstacle(&self) -> Option<String> {
        self.list().await.remove(0).obstacle
    }

    /// The next daily look, as if the obstacle had stood for so many days.
    async fn stands_for(&self, days: i64) {
        self.run(format!(
            "UPDATE subscriptions.periods SET obstacle_since = now() - interval '{days} days' WHERE closed_at IS NULL"
        ))
        .await;
        self.time_passes().await;
        self.work().await;
    }

    async fn next_is_near(&self) {
        self.run(
            "UPDATE subscriptions.subscriptions SET next_delivery = (now() AT TIME ZONE 'Europe/Warsaw')::date + 3",
        )
        .await;
    }

    async fn last_period(&self) -> String {
        self.read(
            "(SELECT concat_ws(' ', number, state, state_reason) FROM subscriptions.periods ORDER BY number DESC LIMIT 1)",
        )
        .await
    }

    async fn in_a_row(&self) -> String {
        self.read("(SELECT skipped_in_row FROM subscriptions.subscriptions)")
            .await
    }

    async fn choose(&self, card: &str) -> Result<KeptSubscription, opsapi::Error> {
        let seen = self.list().await.remove(0);
        let change = SubscriptionChange {
            method_id: Some(card.into()),
            ..Default::default()
        };
        self.change(&seen, change).await
    }
}

#[tokio::test]
async fn whatever_is_in_the_way_for_a_week_skips_the_delivery_and_charges_nothing() {
    for word in [
        OUT_OF_STOCK,
        NOT_OFFERED,
        NO_DELIVERY,
        TOTAL_TOO_SMALL,
        NO_ADDRESS,
        METHOD_UNUSABLE,
        NOT_CHARGEABLE,
        EMAIL_NOT_VERIFIED,
    ] {
        on_own_database(async |pool| {
            let shop = shop_with_mail(pool).await;
            shop.second_period().await;
            shop.work().await;
            shop.send().await;
            match word {
                OUT_OF_STOCK => shop.store_answers(Some(RecurringRefusal::OutOfStock)),
                NOT_OFFERED => shop.store_answers(Some(RecurringRefusal::NotOnSale)),
                NO_DELIVERY => shop.store_answers(Some(RecurringRefusal::NoDelivery)),
                TOTAL_TOO_SMALL => shop.store_answers(Some(RecurringRefusal::TotalTooSmall { least: 5_000 })),
                NO_ADDRESS => *shop.orders.address.lock().unwrap() = BookAddressAnswer::AddressGone,
                METHOD_UNUSABLE => shop.payments.method_becomes(CARD, HeldMethodState::Removed),
                NOT_CHARGEABLE => shop.charges_become(RecurringCharge::Refused(ChargeRefusal::NotChargeable)),
                _ => *shop.person.contact.lock().unwrap() = Ok(contact(false, Some(false))),
            }
            shop.charge_day().await;
            shop.work().await;
            assert_eq!(shop.obstacle().await.as_deref(), Some(word));
            shop.send().await;
            shop.stands_for(6).await;
            assert_eq!(shop.last_period().await, "2 open", "{word}");
            shop.stands_for(7).await;
            assert_eq!(shop.last_period().await, format!("2 skipped {word}"));
            let kept = shop.list().await.remove(0);
            assert_eq!(
                (kept.subscription.state, kept.skipped, kept.open),
                (SubscriptionState::Active, 1, None),
                "{word}"
            );
            let made = shop.orders.made.lock().unwrap().clone();
            assert!(made.iter().all(|o| o.state == "cancelled"), "{word}: {made:?}");

            shop.send().await;
            let mut told = vec!["started", "coming"];
            if word != EMAIL_NOT_VERIFIED {
                told.push("cannot-deliver");
            } else {
                assert_eq!(shop.sent().await, told, "it has nowhere to go");
                *shop.person.contact.lock().unwrap() = Ok(contact(true, Some(false)));
                shop.mails_are_due().await;
                shop.send().await;
            }
            told.push("not-delivered");
            assert_eq!(shop.sent().await, told, "{word}");
            let next = crate::mail_text::written_day(&kept.subscription.next_delivery.unwrap(), true);
            let body = shop.mails().await.pop().unwrap().body;
            assert!(body.contains(&next), "no {next} in {body}");
        })
        .await;
    }
}

#[tokio::test]
async fn the_second_skipped_in_a_row_pauses_and_a_paid_one_or_a_resume_counts_anew() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        let id = shop.second_period().await.subscription.id;
        let next = async || {
            shop.next_is_near().await;
            shop.strike().await;
            shop.work().await;
        };
        shop.store_answers(Some(RecurringRefusal::OutOfStock));
        shop.work().await;
        shop.stands_for(7).await;
        assert_eq!(
            (shop.last_period().await.as_str(), shop.in_a_row().await.as_str()),
            ("2 skipped out_of_stock", "1")
        );

        shop.store_answers(None);
        next().await;
        shop.send().await;
        shop.charge_day().await;
        shop.work().await;
        assert_eq!(
            (shop.last_period().await.as_str(), shop.in_a_row().await.as_str()),
            ("3 paid", "0")
        );

        shop.store_answers(Some(RecurringRefusal::OutOfStock));
        for number in [4, 5] {
            next().await;
            shop.stands_for(7).await;
            assert_eq!(shop.last_period().await, format!("{number} skipped out_of_stock"));
        }
        let paused = shop.list().await.remove(0);
        assert_eq!(
            (
                paused.subscription.state,
                paused.state_reason.as_deref(),
                paused.skipped
            ),
            (SubscriptionState::Paused, Some("not_delivered"), 3)
        );
        shop.svc.tell_due_schedules().await.unwrap();
        assert_eq!(shop.payments.changes.lock().unwrap().last().unwrap(), "Paused");
        let before = shop.sent().await.len();
        shop.send().await;
        assert_eq!(
            shop.sent().await.split_off(before),
            ["paused"],
            "the others are no longer true"
        );
        let body = shop.mails().await.pop().unwrap().body;
        assert!(body.contains("Dwóch dostaw z rzędu"), "{body}");

        shop.svc.resume_subscription(ann(), id).await.unwrap();
        next().await;
        shop.stands_for(7).await;
        assert_eq!(shop.last_period().await, "6 skipped out_of_stock");
        assert_eq!(shop.list().await[0].subscription.state, SubscriptionState::Active);
    })
    .await;
}

#[tokio::test]
async fn a_removed_card_is_told_at_once_and_its_periods_wait_for_a_new_one() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.delivered().await;
        shop.send().await;
        for _ in 0..2 {
            shop.card_becomes(HeldMethodState::Removed, MethodChange::Removed).await;
            assert_eq!(shop.obstacle().await.as_deref(), Some(METHOD_UNUSABLE));
            shop.send().await;
        }
        assert_eq!(shop.sent().await, ["started", "card-unusable"]);

        // The clock without a card does not strike.
        shop.svc.open_periods_without_card().await.unwrap();
        assert_eq!(shop.periods().await, "1 paid 1 t", "not before it is near");
        shop.next_is_near().await;
        for _ in 0..2 {
            shop.svc.open_periods_without_card().await.unwrap();
            shop.work().await;
            shop.time_passes().await;
        }
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 1 f");
        shop.send().await;
        assert_eq!(shop.sent().await, ["started", "card-unusable"], "no charge is promised");

        shop.payments.method_becomes("new", HeldMethodState::Active);
        assert_eq!(shop.choose("new").await.unwrap().obstacle, None);
        shop.svc.tell_due_schedules().await.unwrap();
        assert_eq!(shop.payments.stands.lock().unwrap()[0].1.method_id, "new");
        shop.work().await;
        shop.send().await;
        shop.charge_day().await;
        shop.work().await;
        assert_eq!(shop.sent().await, ["started", "card-unusable", "coming"]);
        assert_eq!(shop.orders.made.lock().unwrap()[0].charged.as_deref(), Some("new"));
    })
    .await;
}

/// Told by `payments`, or by the person who chooses the same card again.
#[tokio::test]
async fn a_renewed_card_takes_the_obstacle_away_and_the_period_goes_on_at_once() {
    for by_event in [true, false] {
        on_own_database(async |pool| {
            let shop = shop_with_mail(pool).await;
            shop.second_period().await;
            shop.card_becomes(HeldMethodState::Expired, MethodChange::Expired).await;
            shop.work().await;
            assert_eq!(shop.obstacle().await.as_deref(), Some(METHOD_UNUSABLE));
            let refused = shop.choose(CARD).await.unwrap_err();
            assert!(refused.msg.starts_with(METHOD_UNUSABLE), "{refused:?}");
            if by_event {
                shop.card_becomes(HeldMethodState::Active, MethodChange::Renewed).await;
            } else {
                shop.payments.method_becomes(CARD, HeldMethodState::Active);
                shop.choose(CARD).await.unwrap();
                shop.svc.tell_due_schedules().await.unwrap();
            }
            shop.work().await;
            assert_eq!(shop.obstacle().await, None, "{by_event}");
            shop.send().await;
            assert_eq!(
                shop.sent().await,
                ["started", "coming"],
                "the card is there again: {by_event}"
            );
        })
        .await;
    }
}

#[tokio::test]
async fn a_card_removed_from_a_paused_subscription_is_told_when_it_goes_on() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        let id = shop.delivered().await.subscription.id;
        shop.svc.pause_subscription(ann(), id.clone()).await.unwrap();
        shop.card_becomes(HeldMethodState::Removed, MethodChange::Removed).await;
        assert_eq!(shop.obstacle().await.as_deref(), Some(METHOD_UNUSABLE));
        shop.send().await;
        shop.svc.resume_subscription(ann(), id).await.unwrap();
        shop.svc.tell_due_schedules().await.unwrap();
        shop.send().await;
        assert_eq!(shop.sent().await, ["paused", "card-unusable"]);
    })
    .await;
}

#[tokio::test]
async fn an_obstacle_whose_mail_was_dropped_unsent_is_told_again() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.store_answers(Some(RecurringRefusal::NoDelivery));
        shop.work().await;
        assert_eq!(shop.holds("cannot_deliver").await, "t");
        shop.run("UPDATE subscriptions.periods SET state = 'charging' WHERE number = 2")
            .await;
        assert_eq!(shop.holds("cannot_deliver").await, "f", "it is being ordered");
        shop.send().await;
        shop.run("UPDATE subscriptions.periods SET state = 'open' WHERE number = 2")
            .await;
        shop.time_passes().await;
        shop.work().await;
        shop.send().await;
        assert_eq!(shop.sent().await, ["started", "cannot-deliver"]);
    })
    .await;
}

/// The event of the card comes while the start still waits for its answer.
#[tokio::test]
async fn a_card_removed_while_a_subscription_is_starting_is_told_after_the_start() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.script(Script::LoseAnswer);
        shop.start("key", shop.wish()).await.unwrap();
        shop.card_becomes(HeldMethodState::Removed, MethodChange::Removed).await;
        assert_eq!(shop.obstacle().await, None, "it is not active yet");
        shop.script(Script::Answer);
        let started = shop.start("key", shop.wish()).await.unwrap();
        assert_eq!(started.state, SubscriptionState::Active);
        shop.svc.tell_due_schedules().await.unwrap();
        assert_eq!(shop.obstacle().await.as_deref(), Some(METHOD_UNUSABLE));
        shop.send().await;
        assert_eq!(shop.sent().await, ["started", "card-unusable"]);
    })
    .await;
}

/// Found by turns that charge nothing, and by one that had begun to.
#[tokio::test]
async fn obstacles_that_take_turns_share_one_week() {
    for charging in [false, true] {
        on_own_database(async |pool| {
            let shop = shop_with_mail(pool).await;
            shop.second_period().await;
            if charging {
                shop.work().await;
                shop.send().await;
                shop.charge_day().await;
            }
            shop.store_answers(Some(RecurringRefusal::OutOfStock));
            shop.work().await;
            shop.stands_for(6).await;
            assert_eq!(shop.last_period().await, "2 open", "{charging}");
            shop.store_answers(Some(RecurringRefusal::NoDelivery));
            shop.time_passes().await;
            shop.work().await;
            assert_eq!(shop.obstacle().await.as_deref(), Some(NO_DELIVERY));
            let stands =
                "(SELECT round(extract(epoch FROM now() - obstacle_since) / 86400) FROM subscriptions.periods \
                           WHERE number = 2)";
            assert_eq!(shop.read(stands).await, "6", "{charging}");
            shop.store_answers(Some(RecurringRefusal::OutOfStock));
            shop.stands_for(7).await;
            assert_eq!(shop.last_period().await, "2 skipped out_of_stock", "{charging}");
        })
        .await;
    }
}

/// The days of a failed charge are not those of the obstacle after it.
#[tokio::test]
async fn an_obstacle_after_a_failed_charge_has_a_week_of_its_own() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        shop.send().await;
        shop.charge_day().await;
        shop.charges_become(RecurringCharge::GivenUp {
            declined: Some(ChargeDecline::NoFunds),
        });
        shop.work().await;
        shop.store_answers(Some(RecurringRefusal::OutOfStock));
        shop.stands_for(8).await;
        assert_eq!(shop.last_period().await, "2 open");
        shop.stands_for(7).await;
        assert_eq!(shop.last_period().await, "2 skipped out_of_stock");
    })
    .await;
}
