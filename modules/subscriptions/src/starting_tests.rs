use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use opsapi::{Error, Identity, Status};
use paymentsapi::{HeldMethodState, IntervalUnit, SavedMethods, ScheduleAnswer, Schedules};
use shippingapi::{Delivery, Shipments};
use sqlx::PgPool;
use storeapi::{RecurringOrders, RecurringPriceAnswer, RecurringRefusal};
use subscriptionsapi::*;

use crate::fake_orders::FakeOrders;
use crate::fake_payments::{FakePayments, Script};
use crate::fake_person::{contact, price, FakePerson};
use crate::fake_shop::FakeShop;
use crate::offers::{save_offer, Terms};
use crate::service::Service;
use crate::tests::{on_own_database, product, service};

pub(crate) const ANN: &str = "ann";
const HOME: &str = "home";
const CARD: &str = "card";

/// A module that is open, with one product offered every month and every third at 10 % off, and ANN who can subscribe.
pub(crate) struct Shop {
    pub(crate) pool: PgPool,
    pub(crate) svc: Arc<Service>,
    pub(crate) store: Arc<FakeShop>,
    pub(crate) payments: Arc<FakePayments>,
    pub(crate) person: Arc<FakePerson>,
    pub(crate) orders: Arc<FakeOrders>,
    pub(crate) product: String,
}

impl Shop {
    pub(crate) async fn new(pool: PgPool, open: bool) -> Shop {
        let (svc, store) = service(&pool, open).await;
        let payments = Arc::new(FakePayments::new(ANN, CARD));
        let person = Arc::new(FakePerson::new(HOME));
        let orders = Arc::new(FakeOrders::new(person.clone()));
        let _ = svc.recurring.set(orders.clone() as Arc<dyn RecurringOrders>);
        let _ = svc.shipments.set(orders.clone() as Arc<dyn Shipments>);
        let _ = svc.contacts.set(person.clone() as Arc<dyn Contacts>);
        let _ = svc.delivery.set(person.clone() as Arc<dyn Delivery>);
        let _ = svc.saved_methods.set(payments.clone() as Arc<dyn SavedMethods>);
        let _ = svc.schedules.set(payments.clone() as Arc<dyn Schedules>);
        let product = product(&pool, &store, "Oil").await;
        let terms = Terms {
            active: true,
            discount_percent: 10,
            rhythms: vec![1, 3],
        };
        assert!(save_offer(&pool, &product, &terms, None, "operator").await.unwrap());
        Shop {
            pool,
            svc,
            store,
            payments,
            person,
            orders,
            product,
        }
    }

    pub(crate) fn wish(&self) -> NewSubscription {
        NewSubscription {
            product_id: self.product.clone(),
            quantity: 2,
            rhythm_months: 1,
            delivery_method: "courier".into(),
            address_id: HOME.into(),
            method_id: CARD.into(),
            shown_total: 3_300,
            currency: "PLN".into(),
            consent_version: crate::consent::current("pl").unwrap().version,
            language: "pl".into(),
        }
    }

    pub(crate) async fn start(&self, key: &str, wish: NewSubscription) -> Result<Subscription, Error> {
        self.svc.start_subscription(Identity::user(ANN), key.into(), wish).await
    }

    /// The start is refused with the word, and nothing is kept or asked of the schedules.
    async fn refuses(&self, wish: NewSubscription, status: Status, word: &str) {
        let refused = self.start("refused", wish).await.unwrap_err();
        assert_eq!(refused.status, status, "{word}: {refused:?}");
        assert!(refused.msg.starts_with(&format!("{word}: ")), "{word}: {refused:?}");
        assert_eq!(self.count("subscriptions").await, 0, "{word}");
        assert_eq!(*self.payments.asked.lock().unwrap(), 0, "{word}");
    }

    async fn count(&self, table: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM subscriptions.{table}");
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub(crate) async fn text(&self, sql: &'static str) -> String {
        sqlx::query_scalar(sql).fetch_one(&self.pool).await.unwrap()
    }

    pub(crate) fn script(&self, script: Script) {
        *self.payments.script.lock().unwrap() = script;
    }

    fn kept(&self) -> usize {
        self.payments.kept.lock().unwrap().len()
    }
}

#[tokio::test]
async fn a_start_keeps_the_agreement_opens_the_first_period_and_begins_the_schedule_with_the_second() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let started = shop.start("key", shop.wish()).await.unwrap();
        assert_eq!(started.state, SubscriptionState::Active);
        assert_eq!((started.told_total, started.currency.as_str()), (3_300, "PLN"));
        assert_eq!(
            (started.quantity, started.rhythm_months, started.discount_percent),
            (2, 1, 10)
        );

        let today = shop
            .text("SELECT (now() AT TIME ZONE 'Europe/Warsaw')::date::text")
            .await;
        let next = "SELECT ((now() AT TIME ZONE 'Europe/Warsaw')::date + interval '1 month')::date::text";
        assert_eq!(started.next_delivery, Some(shop.text(next).await));
        let kept = shop.payments.kept.lock().unwrap().clone();
        let [schedule] = &kept[..] else { panic!("{kept:?}") };
        assert_eq!((schedule.user_id.as_str(), schedule.method_id.as_str()), (ANN, CARD));
        assert_eq!((schedule.every.unit, schedule.every.count), (IntervalUnit::Month, 1));
        assert_eq!(schedule.first_period, 2);
        let told = "SELECT (next_delivery - 3)::text FROM subscriptions.subscriptions";
        assert_eq!(schedule.first_day, shop.text(told).await);

        let period =
            "SELECT concat_ws(' ', number, day, state, quantity, delivery_method, address_id, told_total, tellings, \
                      attempt, charge_from <= now() AND closed_at IS NULL) FROM subscriptions.periods";
        assert_eq!(
            shop.text(period).await,
            format!("1 {today} open 2 courier home 3300 1 1 t")
        );
        let agreed =
            "SELECT language || ' ' || consent_version || ' ' || consent_text FROM subscriptions.subscriptions";
        let consent = shop.svc.start_consent("pl".into()).await.unwrap();
        let expected = format!("pl {} {}", consent.version, consent.text);
        assert_eq!(shop.text(agreed).await, expected);
        let cart = shop.person.carts.lock().unwrap()[0].clone();
        assert_eq!((cart.quantity, cart.discount_percent), (2, 10));
    })
    .await;
}

#[tokio::test]
async fn each_refusal_has_its_word_and_keeps_nothing() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let with = |change: &dyn Fn(&mut NewSubscription)| {
            let mut wish = shop.wish();
            change(&mut wish);
            wish
        };
        let refuses = async |wish, word| shop.refuses(wish, Status::Conflict, word).await;
        refuses(with(&|w| w.consent_version = "old".into()), CONSENT_CHANGED).await;
        refuses(with(&|w| w.product_id = "another".into()), NOT_OFFERED).await;
        refuses(with(&|w| w.rhythm_months = 2), NOT_OFFERED).await;
        refuses(with(&|w| w.delivery_method = "No Such".into()), NO_DELIVERY).await;
        refuses(with(&|w| w.address_id = "another".into()), NO_ADDRESS).await;
        refuses(with(&|w| w.method_id = "another".into()), METHOD_UNUSABLE).await;
        refuses(with(&|w| w.shown_total = 3_299), PRICE_CHANGED).await;
        refuses(with(&|w| w.currency = "EUR".into()), PRICE_CHANGED).await;

        for (refusal, word) in [
            (RecurringRefusal::NotOnSale, NOT_OFFERED),
            (RecurringRefusal::NoDelivery, NO_DELIVERY),
            (RecurringRefusal::TotalTooSmall { least: 200 }, TOTAL_TOO_SMALL),
        ] {
            *shop.person.price.lock().unwrap() = Ok(RecurringPriceAnswer::Refused(refusal));
            refuses(shop.wish(), word).await;
            let asked = shop
                .svc
                .delivery_price(Identity::user(ANN), shop.product.clone(), 2, "courier".into());
            assert!(asked.await.unwrap_err().msg.starts_with(word));
        }
        *shop.person.price.lock().unwrap() = Ok(price(3_300));

        let held = shop.payments.method.lock().unwrap().clone().unwrap().unwrap();
        for (user, state) in [
            ("bob", HeldMethodState::Active),
            (ANN, HeldMethodState::Expired),
            (ANN, HeldMethodState::Removed),
        ] {
            let mut other = held.clone();
            (other.user_id, other.state) = (user.into(), state);
            *shop.payments.method.lock().unwrap() = Ok(Some(other));
            refuses(shop.wish(), METHOD_UNUSABLE).await;
        }
        *shop.payments.method.lock().unwrap() = Ok(Some(held));

        for (contact, word) in [
            (contact(true, Some(true)), GUEST_ACCOUNT),
            (contact(false, Some(true)), GUEST_ACCOUNT),
            (contact(false, Some(false)), EMAIL_NOT_VERIFIED),
            (UserContact::NoAddress, EMAIL_NOT_VERIFIED),
        ] {
            *shop.person.contact.lock().unwrap() = Ok(contact);
            shop.refuses(shop.wish(), Status::Forbidden, word).await;
        }
        *shop.person.contact.lock().unwrap() = Ok(contact(true, Some(false)));
        *shop.store.armed.lock().unwrap() = Ok(false);
        shop.refuses(shop.wish(), Status::Unavailable, NO_PROVIDER).await;
        *shop.store.armed.lock().unwrap() = Ok(true);

        for wish in [
            with(&|w| w.quantity = 0),
            with(&|w| w.quantity = MAX_QUANTITY + 1),
            with(&|w| w.language = "de".into()),
        ] {
            assert_eq!(shop.start("key", wish).await.unwrap_err().status, Status::Invalid);
        }
        for key in ["", "with space", &"k".repeat(MAX_START_KEY_BYTES + 1)] {
            assert_eq!(shop.start(key, shop.wish()).await.unwrap_err().status, Status::Invalid);
        }
        assert_eq!(
            shop.start("refused", shop.wish()).await.unwrap().state,
            SubscriptionState::Active
        );
    })
    .await;
}

/// `NotFound` is what an older process answers, as is a contact without a word about guests.
#[tokio::test]
async fn a_module_that_does_not_answer_is_no_refusal() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let fails = async |who| {
            let failed = shop.start("key", shop.wish()).await.unwrap_err();
            assert_eq!(failed.status, Status::Unavailable, "{who}");
            assert!(
                !failed.msg.starts_with(NO_PROVIDER) && !failed.msg.starts_with(NOT_OPEN),
                "{who}: {failed:?}"
            );
            assert_eq!(shop.count("subscriptions").await, 0, "{who}");
        };
        for status in [Status::NotFound, Status::Unavailable] {
            let held = std::mem::replace(&mut *shop.payments.method.lock().unwrap(), Err(status));
            fails("the method").await;
            *shop.payments.method.lock().unwrap() = held;
            let book = std::mem::replace(&mut *shop.person.book.lock().unwrap(), Err(status));
            fails("the address book").await;
            *shop.person.book.lock().unwrap() = book;
            *shop.person.price.lock().unwrap() = Err(status);
            fails("the price").await;
            *shop.person.price.lock().unwrap() = Ok(price(3_300));
            *shop.person.contact.lock().unwrap() = Err(status);
            fails("the contact").await;
            *shop.person.contact.lock().unwrap() = Ok(contact(true, None));
            fails("an older accounts").await;
            *shop.person.contact.lock().unwrap() = Ok(contact(true, Some(false)));
        }
        shop.start("key", shop.wish()).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn a_lower_price_is_the_one_that_counts_as_told() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        *shop.person.price.lock().unwrap() = Ok(price(3_000));
        let started = shop.start("key", shop.wish()).await.unwrap();
        assert_eq!(started.told_total, 3_000);
    })
    .await;
}

#[tokio::test]
async fn one_key_makes_one_subscription() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let (one, two) = tokio::join!(shop.start("key", shop.wish()), shop.start("key", shop.wish()));
        assert_eq!(one.unwrap().id, two.unwrap().id);
        assert_eq!(
            (
                shop.count("subscriptions").await,
                shop.count("periods").await,
                shop.kept()
            ),
            (1, 1, 1)
        );

        // What was needed for the start is gone, and the repeated one asks for none of it.
        *shop.person.contact.lock().unwrap() = Err(Status::Unavailable);
        *shop.person.price.lock().unwrap() = Ok(price(9_900));
        *shop.payments.method.lock().unwrap() = Ok(None);
        let mut repeated = shop.wish();
        (repeated.language, repeated.shown_total) = ("en".into(), 1);
        repeated.consent_version = "another".into();
        let again = shop.start("key", repeated).await.unwrap();
        assert_eq!((again.state, again.told_total), (SubscriptionState::Active, 3_300));
        assert_eq!(*shop.payments.asked.lock().unwrap(), 1);

        let mut other = shop.wish();
        other.quantity = 3;
        let refused = shop.start("key", other).await.unwrap_err();
        assert!(refused.msg.starts_with(KEY_USED), "{refused:?}");
        assert_eq!(shop.count("subscriptions").await, 1);
    })
    .await;
}

#[tokio::test]
async fn a_lost_answer_of_payments_ends_in_one_schedule_by_a_repeated_start() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.script(Script::LoseAnswer);
        let started = shop.start("key", shop.wish()).await.unwrap();
        assert_eq!(started.state, SubscriptionState::Starting);
        shop.script(Script::Answer);
        let again = shop.start("key", shop.wish()).await.unwrap();
        assert_eq!((&again.id, again.state), (&started.id, SubscriptionState::Active));
        assert_eq!(
            (
                shop.count("subscriptions").await,
                shop.count("periods").await,
                shop.kept()
            ),
            (1, 1, 1)
        );
    })
    .await;
}

#[tokio::test]
async fn the_job_ends_a_start_without_an_answer_and_leaves_one_somebody_asks_for() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.script(Script::Fail(Status::NotFound));
        shop.start("key", shop.wish()).await.unwrap();
        let state = "SELECT state || ' ' || (schedule_ask_at > now()) || ' ' || (last_error IS NOT NULL) \
                     FROM subscriptions.subscriptions";
        assert_eq!(shop.text(state).await, "starting true true");
        shop.script(Script::Answer);
        let asked = || *shop.payments.asked.lock().unwrap();
        shop.svc.start_due_schedules().await.unwrap();
        assert_eq!(asked(), 1, "not due yet");

        for lease in ["now() + interval '1 minute'", "now()"] {
            let sql = format!(
                "UPDATE subscriptions.subscriptions SET schedule_ask_at = now(), schedule_asking_until = {lease}"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&shop.pool).await.unwrap();
            if lease != "now()" {
                shop.svc.start_due_schedules().await.unwrap();
                let repeated = shop.start("key", shop.wish()).await.unwrap();
                assert_eq!(
                    (repeated.state, asked()),
                    (SubscriptionState::Starting, 1),
                    "somebody asks"
                );
            }
        }
        let (one, two) = tokio::join!(shop.svc.start_due_schedules(), shop.svc.start_due_schedules());
        one.and(two).unwrap();
        assert_eq!((asked(), shop.kept()), (2, 1));
        let state =
            "SELECT state || ' ' || (schedule_ask_at <= now() AND last_error IS NULL) FROM subscriptions.subscriptions";
        assert_eq!(
            shop.text(state).await,
            "active true",
            "it asks once how the schedule stands"
        );
    })
    .await;
}

#[tokio::test]
async fn a_start_payments_keeps_no_schedule_for_ends_without_a_delivery() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        for (key, answer, status, word) in [
            (
                "expired",
                ScheduleAnswer::MethodExpired,
                Status::Conflict,
                METHOD_UNUSABLE,
            ),
            (
                "removed",
                ScheduleAnswer::NoSuchMethod,
                Status::Conflict,
                METHOD_UNUSABLE,
            ),
            ("passed", ScheduleAnswer::DayPassed, Status::Conflict, START_FAILED),
            (
                "deleted",
                ScheduleAnswer::AccountDeleted,
                Status::Forbidden,
                "the account was deleted",
            ),
        ] {
            shop.script(Script::Refuse(answer));
            let first = shop.start(key, shop.wish()).await.unwrap_err();
            shop.script(Script::Answer);
            let again = shop.start(key, shop.wish()).await.unwrap_err();
            for refused in [first, again] {
                assert!(
                    refused.status == status && refused.msg.starts_with(word),
                    "{key}: {refused:?}"
                );
            }
        }
        let ended = "SELECT count(*) || ' ' || count(*) FILTER (WHERE s.state = 'ended' AND p.closed_at IS NOT NULL) \
                     FROM subscriptions.subscriptions s JOIN subscriptions.periods p ON p.subscription_id = s.id";
        assert_eq!(shop.text(ended).await, "4 4");
        assert_eq!(shop.kept(), 0);
    })
    .await;
}

#[tokio::test]
async fn a_person_has_at_most_twenty_that_have_not_ended() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        for n in 1..MAX_SUBSCRIPTIONS_PER_PERSON {
            shop.start(&format!("key-{n}"), shop.wish()).await.unwrap();
        }
        let (one, two) = tokio::join!(shop.start("a", shop.wish()), shop.start("b", shop.wish()));
        let (taken, refused) = if one.is_ok() { (one, two) } else { (two, one) };
        let refused = refused.unwrap_err();
        assert!(refused.msg.starts_with(TOO_MANY_SUBSCRIPTIONS), "{refused:?}");
        sqlx::query("UPDATE subscriptions.subscriptions SET state = 'ended' WHERE id = $1")
            .bind(taken.unwrap().id)
            .execute(&shop.pool)
            .await
            .unwrap();
        shop.start("c", shop.wish()).await.unwrap();
    })
    .await;
}

#[tokio::test]
async fn an_id_with_a_nul_is_refused_as_any_other_that_nobody_has() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let nul = || "nul\0".to_owned();
        let ann = || Identity::user(ANN);
        let price = shop.svc.delivery_price(ann(), nul(), 1, "courier".into()).await;
        assert!(price.unwrap_err().msg.starts_with(NOT_OFFERED));
        type Put = fn(&mut NewSubscription, String);
        let fields: [Put; 4] = [
            |w, id| w.product_id = id,
            |w, id| w.delivery_method = id,
            |w, id| w.address_id = id,
            |w, id| w.method_id = id,
        ];
        for put in fields {
            let mut wish = shop.wish();
            put(&mut wish, nul());
            assert_eq!(shop.start("key", wish).await.unwrap_err().status, Status::Invalid);
        }

        let seen = shop.delivered().await;
        for field in ["delivery_method", "address_id", "method_id"] {
            let change = serde_json::from_value(serde_json::json!({field: nul()})).unwrap();
            assert_eq!(
                shop.change(&seen, change).await.unwrap_err().status,
                Status::Invalid,
                "{field}"
            );
        }
        let change = SubscriptionChange {
            quantity: Some(3),
            ..Default::default()
        };
        for refused in [
            shop.svc.change_subscription(ann(), nul(), 1, change).await,
            shop.svc.skip_delivery(ann(), nul(), 2, true).await,
            shop.svc.pause_subscription(ann(), nul()).await,
        ] {
            assert!(refused.unwrap_err().msg.starts_with(NO_SUCH_SUBSCRIPTION));
        }
    })
    .await;
}

/// The deletion is heard of while `accounts` still knew the person.
#[tokio::test]
async fn nothing_is_kept_for_a_deleted_account() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let mut conn = shop.pool.acquire().await.unwrap();
        crate::purge::purge_user(&mut conn, ANN).await.unwrap();
        drop(conn);
        assert_eq!(
            shop.start("key", shop.wish()).await.unwrap_err().status,
            Status::Forbidden
        );
        assert_eq!((shop.count("subscriptions").await, shop.kept()), (0, 0));
    })
    .await;
}

#[tokio::test]
async fn without_the_shops_address_every_start_is_refused_and_nobody_is_asked() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, false).await;
        shop.refuses(shop.wish(), Status::Unavailable, NOT_OPEN).await;
        let price = shop
            .svc
            .delivery_price(Identity::user(ANN), shop.product.clone(), 1, "courier".into());
        assert!(price.await.unwrap_err().msg.starts_with(NOT_OPEN));
        assert!(shop.person.carts.lock().unwrap().is_empty());
    })
    .await;
}
