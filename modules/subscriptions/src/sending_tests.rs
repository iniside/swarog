use std::sync::Arc;

use mailevents::SendRequested;
use opsapi::{Identity, Status};
use sqlx::PgPool;
use storeapi::{ChargeDecline, RecurringCharge, RecurringPriceAnswer, RecurringRefusal};
use subscriptionsapi::*;

use super::*;
use crate::fake_person::contact;
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

#[path = "obstacles_tests.rs"]
mod obstacles;

const ALL_KINDS: &str = "(SELECT string_agg(kind, ', ' ORDER BY next_at, created_at, id) FROM subscriptions.mails \
                         WHERE sent_at IS NULL AND dropped_at IS NULL)";

fn ann() -> Identity {
    Identity::user(ANN)
}

/// A shop whose mails go to a log that somebody reads.
async fn shop_with_mail(pool: PgPool) -> Shop {
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
    plane.migrate().await.unwrap();
    let shop = Shop::new(pool, true).await;
    shop.run(
        "INSERT INTO asyncevents.subscriptions (subscription_id, topic, contract_version, state, cursor_generation, \
         cursor_xid, cursor_tie, spec_hash, start_kind, updated_at) \
         VALUES ('mail', 'mail.send_requested', 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
    )
    .await;
    let transport = asyncevents::testing::transport(shop.pool.clone());
    let _ = shop.svc.bus.set(Arc::new(bus::Bus::with_transport(transport.handle())));
    shop
}

impl Shop {
    /// Another process of the same shop.
    fn process(&self, address: Option<&str>, per_hour: i32) -> Service {
        let mut svc = Service::new(self.pool.clone());
        svc.shop = address.map(|a| a.parse().unwrap());
        svc.mails_per_hour = per_hour;
        let _ = svc.bus.set(self.svc.bus.get().unwrap().clone());
        let _ = svc.storefront.set(self.store.clone());
        let _ = svc.providers.set(self.store.clone());
        let _ = svc.contacts.set(self.person.clone());
        svc
    }

    async fn send(&self) {
        self.svc.send_due_mails().await.unwrap();
    }

    async fn mails(&self) -> Vec<SendRequested> {
        let rows: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' ORDER BY producer_xid, tie_breaker",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
    }

    /// The kinds of the mails that went, in order.
    async fn sent(&self) -> Vec<String> {
        let mails = self.mails().await.into_iter();
        mails.map(|m| m.kind.replace("subscription-", "")).collect()
    }

    /// As if the pause of every mail that waits were over.
    async fn mails_are_due(&self) {
        self.run("UPDATE subscriptions.mails SET next_at = now(), leased_until = NULL WHERE sent_at IS NULL")
            .await;
    }

    /// `tries last_error` of the mail of the kind.
    async fn waits(&self, kind: &str) -> String {
        self.read(&format!(
            "(SELECT concat_ws(' ', tries, last_error) FROM subscriptions.mails WHERE kind = '{kind}' AND sent_at IS NULL)"
        ))
        .await
    }

    /// Whether the last mail of the kind is still true, `t` or `f`, or empty when that is not known.
    async fn holds(&self, kind: &str) -> String {
        self.read(&format!(
            "(SELECT subscriptions.mail_is_true(m) FROM subscriptions.mails m WHERE kind = '{kind}' \
             ORDER BY created_at DESC, telling DESC LIMIT 1)"
        ))
        .await
    }

    async fn id(&self) -> String {
        self.list().await[0].subscription.id.clone()
    }
}

#[tokio::test]
async fn a_mail_goes_once_and_only_then_is_its_period_charged_three_days_later() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        assert_eq!(shop.read(ALL_KINDS).await, "started, coming");

        // The first worker is so slow that its lease ends; the mail is another's by then.
        let late = shop.svc.take_mail().await.unwrap().unwrap();
        shop.mails_are_due().await;
        let other = shop.process(Some("https://shop.example/kovan/"), 100);
        let (a, b) = tokio::join!(shop.svc.send_due_mails(), other.send_due_mails());
        a.unwrap();
        b.unwrap();
        let address = shop.svc.shop.clone().unwrap();
        assert_eq!(shop.svc.run_mail(&address, &late).await.unwrap(), Outcome::Lost);
        shop.mails_are_due().await;
        shop.send().await;

        let mut mails = shop.mails().await;
        mails.sort_by_key(|m| m.kind.clone());
        let kinds: Vec<_> = mails.iter().map(|m| (m.kind.as_str(), m.to.as_str())).collect();
        let to = "ann@example.com";
        assert_eq!(kinds, [("subscription-coming", to), ("subscription-started", to)]);
        assert_ne!(mails[0].idempotency_key, mails[1].idempotency_key);
        assert!(mails[0].idempotency_key.starts_with("subscriptions-mail-"));
        // The day it names is the one of the charge.
        let from =
            "(SELECT concat_ws(' ', (charge_from AT TIME ZONE zone)::date, charge_from - now() > interval '71 hours') \
                    FROM subscriptions.periods WHERE number = 2)";
        let day = shop.day(3).await;
        assert_eq!(shop.read(from).await, format!("{day} t"));
        let body = &mails[0].body;
        assert!(body.contains(&crate::mail_text::written_day(&day, true)), "{body}");
        assert!(
            body.contains("33,00") && body.contains("Kurier") && body.contains("Oil"),
            "{body}"
        );
    })
    .await;
}

/// The language is that of the account, and of the start for an account without one.
#[tokio::test]
async fn a_mail_is_in_the_language_of_the_person() {
    for (language, subject) in [("en", "Subscription started: Oil"), ("", "Subskrypcja rozpoczęta: Oil")] {
        on_own_database(async |pool| {
            let shop = shop_with_mail(pool).await;
            shop.delivered().await;
            *shop.person.contact.lock().unwrap() = Ok(accountsapi::UserContact::Address {
                email: "ann@example.com".into(),
                verified: true,
                language: language.into(),
                guest: Some(false),
            });
            shop.send().await;
            assert_eq!(shop.mails().await[0].subject, subject);
        })
        .await;
    }
}

#[tokio::test]
async fn a_mail_that_is_no_longer_true_is_dropped() {
    let declined = RecurringCharge::GivenUp {
        declined: Some(ChargeDecline::NoFunds),
    };
    for kind in [
        "started",
        "coming",
        "charge_failed",
        "customer_needed",
        "cannot_deliver",
        "paused",
        "ended",
    ] {
        on_own_database(async |pool| {
            let shop = shop_with_mail(pool).await;
            let seen = shop.second_period().await;
            let id = shop.id().await;
            if kind == "cannot_deliver" {
                let refusal = RecurringPriceAnswer::Refused(RecurringRefusal::NoDelivery);
                *shop.person.price.lock().unwrap() = Ok(refusal);
            }
            if kind != "started" {
                shop.work().await;
            }
            if ["charge_failed", "customer_needed"].contains(&kind) {
                shop.send().await;
                shop.charge_day().await;
                let failed = kind == "charge_failed";
                shop.charges_become(if failed { declined } else { RecurringCharge::ByHand });
                shop.work().await;
            }
            match kind {
                "paused" => drop(shop.svc.pause_subscription(ann(), id.clone()).await.unwrap()),
                "ended" => drop(shop.svc.end_subscription(ann(), id.clone()).await.unwrap()),
                _ => {}
            }
            assert_eq!(shop.holds(kind).await, "t", "{kind}");
            match kind {
                "coming" => {
                    let quantity = SubscriptionChange {
                        quantity: Some(3),
                        ..Default::default()
                    };
                    shop.change(&seen, quantity).await.unwrap();
                }
                "customer_needed" => {
                    shop.charges_become(RecurringCharge::Paid);
                    shop.time_passes().await;
                    shop.work().await;
                }
                "paused" | "ended" => drop(shop.svc.resume_subscription(ann(), id).await.unwrap()),
                _ => drop(shop.svc.pause_subscription(ann(), id).await.unwrap()),
            }
            assert_eq!(shop.holds(kind).await, "f", "{kind}");
            let before = shop.sent().await;
            shop.send().await;
            let went = shop.sent().await.split_off(before.len());
            assert!(!went.contains(&kind.to_owned()), "{kind}: {went:?}");
            let dropped =
                format!("(SELECT bool_and(dropped_at IS NOT NULL) FROM subscriptions.mails WHERE kind = '{kind}')");
            assert_eq!(shop.read(&dropped).await, "t", "{kind}");
        })
        .await;
    }
}

#[tokio::test]
async fn an_old_mail_is_dropped_and_one_of_a_newer_process_is_left_to_it() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        shop.run("INSERT INTO subscriptions.mails (subscription_id, kind, facts) SELECT id, 'later_kind', '{}' FROM subscriptions.subscriptions")
            .await;
        shop.run("UPDATE subscriptions.subscriptions SET state_since = now() - interval '8 days'").await;
        shop.run(
            "UPDATE subscriptions.mails SET created_at = (SELECT state_since FROM subscriptions.subscriptions), next_at = now()",
        )
        .await;
        shop.send().await;
        assert_eq!(shop.sent().await, ["coming"], "its period waits for it, however old it is");
        assert_eq!(shop.read(ALL_KINDS).await, "later_kind");
        assert_eq!(shop.waits("later_kind").await, "0");
    })
    .await;
}

#[tokio::test]
async fn an_unverified_address_gets_nothing_and_its_period_waits_with_the_obstacle() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        *shop.person.contact.lock().unwrap() = Ok(contact(false, Some(false)));
        for tries in 1..=2 {
            shop.mails_are_due().await;
            shop.send().await;
            let waits = format!("{tries} the person has no verified address");
            assert_eq!(shop.waits("coming").await, waits);
            shop.time_passes().await;
            shop.work().await;
            let kept = shop.list().await.remove(0);
            assert_eq!(kept.obstacle.as_deref(), Some(EMAIL_NOT_VERIFIED));
        }
        assert!(shop.mails().await.is_empty() && shop.orders.made.lock().unwrap().is_empty());
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 open 1 f");

        *shop.person.contact.lock().unwrap() = Ok(contact(true, Some(false)));
        shop.mails_are_due().await;
        shop.send().await;
        assert_eq!(shop.sent().await.len(), 2);
        assert_eq!(shop.list().await[0].obstacle, None);
        shop.time_passes().await;
        shop.work().await;
        assert!(shop.orders.made.lock().unwrap().is_empty(), "three days first");
        shop.charge_day().await;
        shop.work().await;
        assert_eq!(shop.periods().await, "1 paid 1 t, 2 paid 1 t");
    })
    .await;
}

#[tokio::test]
async fn without_the_shops_address_nobody_starts_and_no_mail_goes() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        let bare = shop.process(None, 100);
        bare.send_due_mails().await.unwrap();
        assert!(shop.mails().await.is_empty());
        assert_eq!(shop.waits("coming").await, "0", "it is not even taken");
        let refused = bare
            .start_subscription(ann(), "other".into(), shop.wish())
            .await
            .unwrap_err();
        assert_eq!(refused.status, Status::Unavailable);
        assert!(refused.msg.starts_with(NOT_OPEN), "{refused:?}");
        let asked = vec![shop.product.clone()];
        assert_eq!(bare.list_offers(asked.clone()).await.unwrap(), []);
        assert_eq!(shop.svc.list_offers(asked).await.unwrap().len(), 1);
        shop.send().await;
        assert_eq!(shop.sent().await, ["started", "coming"]);
    })
    .await;
}

#[tokio::test]
async fn over_the_hourly_limit_the_rest_keep_their_place_until_the_next_hour() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        let one = shop.process(Some("https://shop.example/"), 1);
        // Two take a mail before either is counted.
        let first = one.take_mail().await.unwrap().unwrap();
        let second = one.take_mail().await.unwrap().unwrap();
        let address = one.shop.clone().unwrap();
        assert_eq!(one.run_mail(&address, &first).await.unwrap(), Outcome::Sent);
        assert_eq!(one.run_mail(&address, &second).await.unwrap(), Outcome::Limited);
        assert_eq!(shop.waits("coming").await, "1");
        shop.mails_are_due().await;
        one.send_due_mails().await.unwrap();
        assert_eq!(shop.sent().await, ["started"]);
        let charged = "(SELECT charge_from IS NULL FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(charged).await, "t");
        shop.run("UPDATE subscriptions.mail_quota SET window_started_at = now() - interval '1 hour'")
            .await;
        one.send_due_mails().await.unwrap();
        assert_eq!(shop.sent().await, ["started", "coming"]);
        assert_eq!(shop.read("(SELECT mails FROM subscriptions.mail_quota)").await, "1");
    })
    .await;
}

#[tokio::test]
async fn while_something_is_away_the_mail_waits_and_nothing_is_marked() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        shop.work().await;
        shop.run("DELETE FROM subscriptions.mails WHERE kind = 'started'").await;
        let good = shop.person.contact.lock().unwrap().clone();
        for (tries, why) in [
            (1, "accounts did not answer"),
            (2, "store did not answer"),
            (3, "no module sends mails"),
        ] {
            let away = |at: i32| (tries == at).then_some(Status::Unavailable);
            *shop.person.contact.lock().unwrap() = away(1).map_or(good.clone(), Err);
            *shop.store.store_fails.lock().unwrap() = away(2);
            let state = if tries == 3 { "retired" } else { "active" };
            shop.run(format!("UPDATE asyncevents.subscriptions SET state = '{state}'")).await;
            shop.mails_are_due().await;
            shop.send().await;
            assert_eq!(shop.waits("coming").await, format!("{tries} {why}"));
        }
        let marks = "(SELECT concat_ws(' ', charge_from IS NULL, obstacle IS NULL, (SELECT count(*) FROM subscriptions.mail_quota)) \
                     FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(marks).await, "t t 0");
        assert!(shop.mails().await.is_empty());
        shop.run("UPDATE asyncevents.subscriptions SET state = 'active'").await;
        shop.mails_are_due().await;
        shop.send().await;
        assert_eq!(shop.sent().await, ["coming"]);
    })
    .await;
}

#[tokio::test]
async fn a_pause_and_an_end_are_mailed_once_a_day_and_a_deleted_account_gets_nothing() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.delivered().await;
        let id = shop.id().await;
        shop.send().await;
        for _ in 0..3 {
            shop.svc.pause_subscription(ann(), id.clone()).await.unwrap();
            shop.send().await;
            shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
        }
        assert_eq!(shop.sent().await, ["started", "paused"]);
        shop.run("UPDATE subscriptions.mails SET sent_at = sent_at - interval '1 day'")
            .await;
        shop.svc.pause_subscription(ann(), id.clone()).await.unwrap();
        shop.send().await;
        shop.svc.end_subscription(ann(), id.clone()).await.unwrap();
        shop.send().await;
        assert_eq!(shop.sent().await, ["started", "paused", "paused", "ended"]);
        let until = shop.day(TAKE_UP_DAYS).await;
        let mails = shop.mails().await;
        let said = crate::mail_text::written_day(&until, true);
        assert!(mails[3].body.contains(&said), "no {said} in {}", mails[3].body);

        shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
        shop.run("UPDATE subscriptions.mails SET sent_at = sent_at - interval '2 days'")
            .await;
        shop.svc.pause_subscription(ann(), id).await.unwrap();
        assert_eq!(shop.read(ALL_KINDS).await, "paused");
        let mut conn = shop.pool.acquire().await.unwrap();
        crate::purge::end_person(&mut conn, ANN).await.unwrap();
        shop.send().await;
        assert_eq!(
            (shop.sent().await.len(), shop.read(ALL_KINDS).await),
            (4, String::new())
        );
    })
    .await;
}

#[tokio::test]
async fn each_obstacle_of_a_period_is_told_once() {
    on_own_database(async |pool| {
        let shop = shop_with_mail(pool).await;
        shop.second_period().await;
        let told = "(SELECT string_agg(concat_ws(' ', telling, facts->>'obstacle'), ', ' ORDER BY telling) \
                    FROM subscriptions.mails WHERE kind = 'cannot_deliver')";
        for (refusal, all) in [
            (RecurringRefusal::NoDelivery, "1 no_delivery"),
            (RecurringRefusal::NoDelivery, "1 no_delivery"),
            (RecurringRefusal::NotOnSale, "1 no_delivery, 2 not_offered"),
            (RecurringRefusal::NoDelivery, "1 no_delivery, 2 not_offered"),
        ] {
            *shop.person.price.lock().unwrap() = Ok(RecurringPriceAnswer::Refused(refusal));
            shop.time_passes().await;
            shop.work().await;
            assert_eq!(shop.read(told).await, all);
            shop.send().await;
        }
        assert_eq!(shop.sent().await, ["started", "cannot-deliver", "cannot-deliver"]);
    })
    .await;
}

#[test]
fn the_hourly_limit_is_a_whole_number_from_one() {
    assert_eq!(parse_per_hour(" ").unwrap(), DEFAULT_PER_HOUR);
    assert_eq!(parse_per_hour(" 7 ").unwrap(), 7);
    for bad in ["0", "-1", "1.5", "1000001", "many"] {
        let refused = parse_per_hour(bad).unwrap_err().to_string();
        assert!(
            refused.starts_with("invalid SUBSCRIPTIONS_MAILS_PER_HOUR "),
            "{refused}"
        );
    }
}
