use opsapi::{Error, Identity, Status};
use subscriptionsapi::*;

use crate::purge::{end_person, purge_user};
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

const TODAY: &str = "(now() AT TIME ZONE 'Europe/Warsaw')::date";

fn ann() -> Identity {
    Identity::user(ANN)
}

impl Shop {
    pub(crate) async fn run(&self, sql: impl Into<String>) {
        sqlx::query(sqlx::AssertSqlSafe(sql.into()))
            .execute(&self.pool)
            .await
            .unwrap();
    }

    pub(crate) async fn read(&self, expression: &str) -> String {
        let sql = format!("SELECT concat({expression})");
        sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// The day some days from today.
    pub(crate) async fn day(&self, from_today: i64) -> String {
        self.read(&format!("{TODAY} + {from_today}")).await
    }

    pub(crate) async fn list(&self) -> Vec<KeptSubscription> {
        self.svc.my_subscriptions(ann()).await.unwrap()
    }

    pub(crate) async fn change(
        &self,
        kept: &KeptSubscription,
        change: SubscriptionChange,
    ) -> Result<KeptSubscription, Error> {
        let id = kept.subscription.id.clone();
        self.svc.change_subscription(ann(), id, kept.version, change).await
    }

    /// An active subscription whose first period was delivered and closed.
    pub(crate) async fn delivered(&self) -> KeptSubscription {
        self.start("key", self.wish()).await.unwrap();
        self.run("UPDATE subscriptions.periods SET state = 'paid', closed_at = now()")
            .await;
        self.list().await.remove(0)
    }

    /// As a period is opened for its delivery `from_today` days ahead and told.
    async fn open(&self, number: i64, from_today: i64) {
        self.run(format!(
            "INSERT INTO subscriptions.periods (subscription_id, number, day, zone, quantity, delivery_method, address_id, \
             told_total, currency, told_at, tellings, charge_from) SELECT id, {number}, {TODAY} + {from_today}, \
             'Europe/Warsaw', quantity, delivery_method, address_id, 3300, 'PLN', now(), 1, now() \
             FROM subscriptions.subscriptions"
        ))
        .await;
    }

    async fn skip(&self, kept: &KeptSubscription, number: i64, skip: bool) -> Result<KeptSubscription, Error> {
        let id = kept.subscription.id.clone();
        self.svc.skip_delivery(ann(), id, number, skip).await
    }
}

fn refused<T: std::fmt::Debug>(answer: Result<T, Error>, word: &str) {
    let refused = answer.unwrap_err();
    let status = if word == NO_SUCH_SUBSCRIPTION {
        Status::NotFound
    } else {
        Status::Conflict
    };
    assert_eq!(refused.status, status, "{word}: {refused:?}");
    assert!(refused.msg.starts_with(&format!("{word}: ")), "{word}: {refused:?}");
}

fn quantity(quantity: i64) -> SubscriptionChange {
    SubscriptionChange {
        quantity: Some(quantity),
        ..Default::default()
    }
}

fn rhythm(rhythm_months: i64) -> SubscriptionChange {
    SubscriptionChange {
        rhythm_months: Some(rhythm_months),
        ..Default::default()
    }
}

fn day(next_day: &str) -> SubscriptionChange {
    SubscriptionChange {
        next_day: Some(next_day.into()),
        ..Default::default()
    }
}

#[tokio::test]
async fn of_two_changes_at_once_one_holds_and_the_other_is_told() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        let (three, four) = tokio::join!(shop.change(&seen, quantity(3)), shop.change(&seen, quantity(4)));
        let (won, lost, wish) = if three.is_ok() {
            (three, four, 3)
        } else {
            (four, three, 4)
        };
        refused(lost, CHANGED_MEANWHILE);
        let won = won.unwrap();
        assert_eq!((won.subscription.quantity, won.version), (wish, seen.version + 1));
        assert_eq!(shop.list().await.remove(0), won);

        // The answer was lost: the same change again is no refusal and no change.
        assert_eq!(shop.change(&seen, quantity(wish)).await.unwrap(), won);
        let asked = shop.person.carts.lock().unwrap().last().unwrap().clone();
        assert_eq!(asked.discount_percent, 10, "the discount of the start");

        let id = seen.subscription.id.clone();
        let (paused, ended) = tokio::join!(
            shop.svc.pause_subscription(ann(), id.clone()),
            shop.svc.end_subscription(ann(), id.clone())
        );
        ended.unwrap();
        if let Err(e) = paused {
            assert!(e.msg.starts_with(HAS_ENDED), "{e:?}");
        }
        assert_eq!(shop.list().await[0].subscription.state, SubscriptionState::Ended);
    })
    .await;
}

#[tokio::test]
async fn a_change_that_cannot_hold_has_its_word_and_changes_nothing() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        let wish = SubscriptionChange::default;
        for (change, word) in [
            (rhythm(2), NOT_OFFERED),
            (
                SubscriptionChange {
                    delivery_method: Some("No Such".into()),
                    ..wish()
                },
                NO_DELIVERY,
            ),
            (
                SubscriptionChange {
                    address_id: Some("another".into()),
                    ..wish()
                },
                NO_ADDRESS,
            ),
            (
                SubscriptionChange {
                    method_id: Some("another".into()),
                    ..wish()
                },
                METHOD_UNUSABLE,
            ),
            (day(&shop.day(2).await), DAY_NOT_POSSIBLE),
            (day(&shop.day(MAX_DAYS_TO_NEXT + 1).await), DAY_NOT_POSSIBLE),
            (day("2027-02-31"), DAY_NOT_POSSIBLE),
        ] {
            refused(shop.change(&seen, change).await, word);
        }
        for change in [wish(), quantity(0), rhythm(5), day("tomorrow"), day("infinity")] {
            let invalid = shop.change(&seen, change.clone()).await.unwrap_err();
            assert_eq!(invalid.status, Status::Invalid, "{change:?}");
        }
        *shop.person.price.lock().unwrap() = Err(Status::NotFound);
        let unanswered = shop.change(&seen, quantity(3)).await.unwrap_err();
        assert_eq!(unanswered.status, Status::Unavailable);
        assert_eq!(shop.list().await.remove(0), seen);

        let id = seen.subscription.id.clone();
        let bob = shop.svc.pause_subscription(Identity::user("bob"), id.clone()).await;
        refused(bob, NO_SUCH_SUBSCRIPTION);
        assert_eq!(shop.svc.my_subscriptions(Identity::user("bob")).await.unwrap(), []);

        shop.run("UPDATE subscriptions.subscriptions SET state = 'starting'")
            .await;
        refused(shop.change(&seen, rhythm(3)).await, STILL_STARTING);
        refused(shop.svc.end_subscription(ann(), id).await, STILL_STARTING);
    })
    .await;
}

#[tokio::test]
async fn a_price_is_told_at_the_discount_of_the_start_and_changes_nothing() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        let price = async |user: &str, quantity: i64, method: &str| {
            let id = seen.subscription.id.clone();
            let asked = shop.svc.kept_price(Identity::user(user), id, quantity, method.into());
            asked.await
        };
        shop.run("UPDATE subscriptions.offers SET discount_percent = 25, active = false")
            .await;
        *shop.person.price.lock().unwrap() = Ok(crate::fake_person::price(4500));
        let told = price(ANN, 3, "courier").await.unwrap();
        assert_eq!(
            (told.total, told.discount_percent),
            (4500, 10),
            "not the offer's of today"
        );
        let asked = shop.person.carts.lock().unwrap().last().unwrap().clone();
        assert_eq!((asked.discount_percent, asked.quantity), (10, 3));
        shop.svc
            .pause_subscription(ann(), seen.subscription.id.clone())
            .await
            .unwrap();
        assert_eq!(price(ANN, 3, "courier").await.unwrap(), told, "a paused one too");

        refused(price("bob", 3, "courier").await, NO_SUCH_SUBSCRIPTION);
        refused(price(ANN, 3, "No Such").await, NO_DELIVERY);
        assert_eq!(price(ANN, 0, "courier").await.unwrap_err().status, Status::Invalid);
        *shop.person.price.lock().unwrap() = Err(Status::Unavailable);
        assert_eq!(price(ANN, 3, "courier").await.unwrap_err().status, Status::Unavailable);
        assert_eq!(shop.list().await[0].subscription.quantity, seen.subscription.quantity);
    })
    .await;
}

#[tokio::test]
async fn the_told_total_holds_until_a_change_and_the_nearest_day_is_one_that_is_taken() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        assert_eq!(seen.nearest_day, Some(shop.day(3).await));
        shop.open(2, 5).await;
        let told = shop.list().await.remove(0);
        assert!(told.told_total_holds);
        assert_eq!(told.nearest_day, Some(shop.day(6).await), "after the open delivery");
        refused(shop.change(&told, day(&shop.day(5).await)).await, DAY_NOT_POSSIBLE);
        let moved = shop.change(&told, day(&shop.day(6).await)).await.unwrap();
        assert_eq!(moved.subscription.next_delivery, moved.nearest_day);
        assert!(moved.told_total_holds, "the open delivery costs what was told");

        let changed = shop.change(&moved, quantity(3)).await.unwrap();
        assert!(!changed.told_total_holds, "the answer of the change says so already");
        assert_eq!(shop.list().await.remove(0), changed);

        let id = || seen.subscription.id.clone();
        let paused = shop.svc.pause_subscription(ann(), id()).await.unwrap();
        assert_eq!(
            paused.nearest_day,
            Some(shop.day(3).await),
            "nothing of the open one was delivered"
        );
        let ended = shop.svc.end_subscription(ann(), id()).await.unwrap();
        assert_eq!(ended.nearest_day, paused.nearest_day);
        let resumed = shop.svc.resume_subscription(ann(), id()).await.unwrap();
        let soon = shop.change(&resumed, day(&shop.day(3).await)).await.unwrap();
        assert_eq!(soon.subscription.next_delivery, ended.nearest_day);
    })
    .await;
}

/// Just after midnight in Warsaw the date in UTC is still the one before.
#[tokio::test]
async fn the_days_of_the_next_try_and_of_taking_up_are_of_the_zone_of_the_deliveries() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.delivered().await.subscription.id;
        shop.open(2, 3).await;
        let midnight = |days: i64| format!("(({TODAY} + {days})::timestamp + interval '1 minute') AT TIME ZONE 'Europe/Warsaw'");
        shop.run(format!(
            "UPDATE subscriptions.periods SET obstacle = 'charge_declined', obstacle_since = now(), next_at = {} WHERE number = 2",
            midnight(2)
        ))
        .await;
        let declined = shop.list().await.remove(0);
        let next_try = declined.open.unwrap().next_try.unwrap();
        assert!(next_try.starts_with(&shop.day(1).await), "{next_try}");
        assert_eq!(declined.next_try_day, Some(shop.day(2).await));
        assert_eq!(declined.take_up_until_day, None);

        shop.svc.end_subscription(ann(), id).await.unwrap();
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET state_since = {} - interval '30 days'",
            midnight(5)
        ))
        .await;
        let ended = shop.list().await.remove(0);
        let until = ended.take_up_until.unwrap();
        assert!(until.starts_with(&shop.day(4).await), "{until}");
        assert_eq!(ended.take_up_until_day, Some(shop.day(5).await));
        assert_eq!(ended.next_try_day, None);
    })
    .await;
}

#[tokio::test]
async fn the_open_delivery_is_told_anew_and_one_being_charged_changes_no_more() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.delivered().await;
        shop.open(2, 3).await;
        let seen = shop.list().await.remove(0);
        assert!(seen.open.as_ref().unwrap().told);
        let changed = shop.change(&seen, quantity(3)).await.unwrap();
        let open = changed.open.clone().unwrap();
        assert!(!open.told && !open.charging, "{open:?}");
        let period = "(SELECT concat_ws(' ', quantity, told_at IS NULL, charge_from IS NULL) \
                      FROM subscriptions.periods WHERE number = 2)";
        assert_eq!(shop.read(period).await, "3 t t");

        shop.run("UPDATE subscriptions.periods SET state = 'charging' WHERE number = 2")
            .await;
        assert!(shop.list().await[0].open.as_ref().unwrap().charging);
        for change in [quantity(4), rhythm(3), day(&shop.day(60).await)] {
            refused(shop.change(&changed, change).await, CHARGE_ON_ITS_WAY);
        }
        refused(shop.skip(&seen, 2, true).await, CHARGE_ON_ITS_WAY);
        // It can still be stopped, and what is on its way goes on.
        let id = seen.subscription.id.clone();
        let paused = shop.svc.pause_subscription(ann(), id.clone()).await.unwrap();
        assert!(paused.open.unwrap().charging);
        assert!(
            shop.svc
                .end_subscription(ann(), id)
                .await
                .unwrap()
                .open
                .unwrap()
                .charging
        );
    })
    .await;
}

#[tokio::test]
async fn a_skip_can_be_taken_back_until_the_day_and_not_on_it() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        // The next one, not open yet.
        for _ in 0..2 {
            assert!(shop.skip(&seen, 2, true).await.unwrap().next_skipped);
        }
        assert!(!shop.skip(&seen, 2, false).await.unwrap().next_skipped);
        for number in [1, 3] {
            refused(shop.skip(&seen, number, true).await, DELIVERY_PASSED);
        }
        // The day came and the period was not opened yet.
        shop.skip(&seen, 2, true).await.unwrap();
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY}"
        ))
        .await;
        refused(shop.skip(&seen, 2, false).await, DELIVERY_PASSED);
        shop.run("UPDATE subscriptions.subscriptions SET skip_period = NULL")
            .await;

        // The open one, a day before and on its day.
        shop.open(2, 1).await;
        let skipped = shop.skip(&seen, 2, true).await.unwrap().open.unwrap();
        assert!(skipped.skipped && !skipped.charging);
        let closes = format!(
            "(SELECT next_at = ({TODAY} + 1)::timestamp AT TIME ZONE 'Europe/Warsaw' \
              FROM subscriptions.periods WHERE number = 2)"
        );
        assert_eq!(shop.read(&closes).await, "t", "it is looked at on its day");
        assert!(!shop.skip(&seen, 2, false).await.unwrap().open.unwrap().skipped);
        shop.run(format!(
            "UPDATE subscriptions.periods SET day = {TODAY} WHERE number = 2"
        ))
        .await;
        assert!(shop.skip(&seen, 2, true).await.unwrap().open.unwrap().skipped);
        refused(shop.skip(&seen, 2, false).await, DELIVERY_PASSED);

        // A pause does not bring the skipped day back.
        let id = seen.subscription.id.clone();
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 31"
        ))
        .await;
        let paused = shop.svc.pause_subscription(ann(), id).await.unwrap();
        assert_eq!(paused.subscription.next_delivery, Some(shop.day(31).await));
        assert_eq!((paused.open, paused.skipped), (None, 1));
        refused(shop.skip(&seen, 3, true).await, IS_PAUSED);
    })
    .await;
}

#[tokio::test]
async fn the_ends_of_months_do_not_drift() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        shop.delivered().await;
        shop.run("UPDATE subscriptions.periods SET day = '2027-01-31'").await;
        shop.run("UPDATE subscriptions.subscriptions SET next_delivery = '2027-02-28'")
            .await;
        let after = async |day: &str, months: i64| {
            let sql = format!(
                "(SELECT subscriptions.day_after('{day}', {months}, subscriptions.wished_day(id)) \
                  FROM subscriptions.subscriptions)"
            );
            shop.read(&sql).await
        };
        assert_eq!(after("2027-01-31", 1).await, "2027-02-28");
        assert_eq!(after("2027-02-28", 1).await, "2027-03-31");
        assert_eq!(after("2027-12-31", 2).await, "2028-02-29");

        // Another rhythm counts from the last delivery, leaves out what is past or too near, and changed back is as before.
        let at = async |today: &str, months: i64| {
            let sql = format!(
                "(SELECT subscriptions.rhythm_day(s, {months}, '{today}', 3) FROM subscriptions.subscriptions s)"
            );
            shop.read(&sql).await
        };
        assert_eq!(at("2027-02-10", 1).await, "2027-02-28");
        assert_eq!(at("2027-02-10", 3).await, "2027-04-30");
        assert_eq!(at("2027-04-28", 3).await, "2027-07-31");
        shop.run("UPDATE subscriptions.subscriptions SET rhythm_months = 3, next_delivery = '2027-04-30'")
            .await;
        assert_eq!(at("2027-02-10", 1).await, "2027-02-28");

        // Standing still over the end of a month.
        let going_on = "(SELECT subscriptions.going_on_day(s, '2027-05-05', 3) FROM subscriptions.subscriptions s)";
        assert_eq!(shop.read(going_on).await, "2027-07-31");

        // A day the person moves the delivery to is the wished one from then on; the day they were shown is not.
        shop.run(format!("UPDATE subscriptions.periods SET day = {TODAY}"))
            .await;
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 90"
        ))
        .await;
        let seen = shop.list().await.remove(0);
        let shown = seen.rhythm_days.iter().find(|r| r.rhythm_months == 1).unwrap();
        let promised = SubscriptionChange {
            next_day: Some(shown.next_delivery.clone()),
            ..rhythm(1)
        };
        let changed = shop.change(&seen, promised).await.unwrap();
        assert_eq!(changed.subscription.next_delivery.as_ref(), Some(&shown.next_delivery));
        assert_eq!(shop.read("(SELECT count(*) FROM subscriptions.wished_days)").await, "0");
        let tenth = shop
            .read(&format!(
                "(date_trunc('month', {TODAY}::timestamp) + interval '2 months 9 days')::date"
            ))
            .await;
        let moved = shop.change(&changed, day(&tenth)).await.unwrap();
        assert_eq!(moved.subscription.next_delivery, Some(tenth.clone()));
        assert!(after(&tenth, 1).await.ends_with("-10"));
    })
    .await;
}

#[tokio::test]
async fn a_stopped_one_goes_on_with_its_day_or_the_next_that_can_be_told() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        shop.open(2, 5).await;
        let id = || seen.subscription.id.clone();
        let paused = shop.svc.pause_subscription(ann(), id()).await.unwrap();
        assert_eq!(
            (&paused.open, paused.state_reason.as_deref()),
            (&None, Some("customer"))
        );
        assert_eq!(
            paused.subscription.next_delivery,
            Some(shop.day(5).await),
            "nothing of it was delivered"
        );
        assert_eq!(shop.svc.pause_subscription(ann(), id()).await.unwrap(), paused);
        let resumed = shop.svc.resume_subscription(ann(), id()).await.unwrap();
        assert_eq!(
            (resumed.next_number, resumed.subscription.next_delivery),
            (3, Some(shop.day(5).await))
        );

        shop.svc.pause_subscription(ann(), id()).await.unwrap();
        shop.run(format!(
            "UPDATE subscriptions.subscriptions SET next_delivery = {TODAY} + 1"
        ))
        .await;
        let resumed = shop.svc.resume_subscription(ann(), id()).await.unwrap();
        assert_eq!(
            resumed.subscription.next_delivery,
            Some(shop.day(3).await),
            "too near to be told"
        );

        let ended = shop.svc.end_subscription(ann(), id()).await.unwrap();
        assert!(ended.take_up_until.is_some() && ended.subscription.next_delivery.is_none());
        refused(shop.svc.pause_subscription(ann(), id()).await, HAS_ENDED);
        refused(shop.change(&ended, quantity(3)).await, HAS_ENDED);
        let again = shop.svc.resume_subscription(ann(), id()).await.unwrap();
        assert_eq!(again.subscription.state, SubscriptionState::Active);

        for sql in [
            "state_since = now() - interval '30 days'",
            "state_since = now(), state_reason = 'start_failed'",
        ] {
            shop.svc.end_subscription(ann(), id()).await.unwrap();
            shop.run(format!("UPDATE subscriptions.subscriptions SET {sql}")).await;
            assert_eq!(shop.list().await[0].take_up_until, None, "{sql}");
            refused(shop.svc.resume_subscription(ann(), id()).await, HAS_ENDED);
            shop.run("UPDATE subscriptions.subscriptions SET state = 'active'")
                .await;
        }

        shop.svc.end_subscription(ann(), id()).await.unwrap();
        for n in 0..MAX_SUBSCRIPTIONS_PER_PERSON {
            shop.start(&format!("other-{n}"), shop.wish()).await.unwrap();
        }
        refused(shop.svc.resume_subscription(ann(), id()).await, TOO_MANY_SUBSCRIPTIONS);
        assert_eq!(
            shop.list().await.last().unwrap().subscription.id,
            id(),
            "the ended one is last"
        );
    })
    .await;
}

/// The two events of a deletion come in either order, and a change comes before or after them.
#[tokio::test]
async fn a_deleted_account_ends_everything_in_either_order_and_keeps_nothing_of_the_person() {
    for mark_first in [true, false] {
        on_own_database(async |pool| {
            let shop = Shop::new(pool, true).await;
            shop.delivered().await;
            shop.open(2, 3).await;
            shop.start("second", shop.wish()).await.unwrap();
            shop.run("UPDATE subscriptions.periods SET state = 'charging' WHERE number = 1 AND closed_at IS NULL").await;
            let seen = shop.list().await;
            let mut conn = shop.pool.acquire().await.unwrap();
            if mark_first {
                purge_user(&mut conn, ANN).await.unwrap();
                assert_eq!(shop.list().await, []);
                refused(shop.change(&seen[0], quantity(3)).await, NO_SUCH_SUBSCRIPTION);
            }
            for _ in 0..2 {
                end_person(&mut conn, ANN).await.unwrap();
            }
            if !mark_first {
                purge_user(&mut conn, ANN).await.unwrap();
            }
            drop(conn);
            let left = "(SELECT string_agg(concat_ws(' ', state, state_reason, asked IS NULL AND address_id IS NULL \
                        AND method_id IS NULL AND consent_text = '' AND start_key = id AND schedule_ask_at IS NULL), ', ') \
                        FROM subscriptions.subscriptions)";
            assert_eq!(shop.read(left).await, "ended account_deleted t, ended account_deleted t");
            let periods = "(SELECT string_agg(concat_ws(' ', number, state, closed_at IS NOT NULL, address_id), ', ' \
                           ORDER BY number, state) FROM subscriptions.periods)";
            assert_eq!(shop.read(periods).await, "1 charging f, 1 paid t, 2 ended t");

            let id = seen[0].subscription.id.clone();
            refused(shop.svc.resume_subscription(ann(), id).await, NO_SUCH_SUBSCRIPTION);
            for key in ["key", "new"] {
                assert_eq!(shop.start(key, shop.wish()).await.unwrap_err().status, Status::Forbidden);
            }
        })
        .await;
    }
}
