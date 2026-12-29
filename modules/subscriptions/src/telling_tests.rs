use opsapi::{Identity, Status};
use paymentsapi::{Schedule, ScheduleAnswer, ScheduleState};
use subscriptionsapi::*;

use crate::fake_payments::Script;
use crate::starting::tests::{Shop, ANN};
use crate::tests::on_own_database;

fn ann() -> Identity {
    Identity::user(ANN)
}

impl Shop {
    /// A pass of the job, with everything that waits made due.
    async fn tell(&self) {
        self.run(
            "UPDATE subscriptions.subscriptions SET schedule_ask_at = now(), schedule_asking_until = NULL \
             WHERE schedule_ask_at IS NOT NULL",
        )
        .await;
        self.svc.tell_due_schedules().await.unwrap();
    }

    /// How the schedule under the reference of the only subscription stands.
    async fn schedule(&self) -> Schedule {
        let reference = self.text("SELECT schedule_ref FROM subscriptions.subscriptions").await;
        let stands = self.payments.stands.lock().unwrap();
        stands.iter().find(|(known, _)| *known == reference).unwrap().1.clone()
    }

    fn asked_changes(&self) -> Vec<String> {
        std::mem::take(&mut *self.payments.changes.lock().unwrap())
    }

    async fn is_told(&self) -> bool {
        self.read("(SELECT schedule_ask_at IS NULL FROM subscriptions.subscriptions)")
            .await
            == "t"
    }
}

#[tokio::test]
async fn a_change_reaches_payments_after_lost_answers_and_none_at_all() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        let shown = seen
            .rhythm_days
            .iter()
            .find(|r| r.rhythm_months == 3)
            .unwrap()
            .next_delivery
            .clone();
        let change = SubscriptionChange {
            rhythm_months: Some(3),
            ..Default::default()
        };
        shop.change(&seen, change).await.unwrap();

        // An older payments, then one whose answers are lost: each pass gets one change further.
        shop.script(Script::Fail(Status::NotFound));
        shop.tell().await;
        let waits =
            "(SELECT concat_ws(' ', schedule_ask_at > now(), schedule_asking_until > now(), last_error IS NOT NULL) \
                     FROM subscriptions.subscriptions)";
        assert_eq!(shop.read(waits).await, "t t t");
        shop.script(Script::LoseAnswer);
        for _ in 0..2 {
            shop.tell().await;
            assert!(!shop.is_told().await);
        }
        shop.tell().await;
        assert!(shop.is_told().await);
        let strike = shop.read(&format!("'{shown}'::date - 3")).await;
        assert_eq!(shop.asked_changes(), ["every 3".to_owned(), format!("day {strike}")]);
        let schedule = shop.schedule().await;
        assert_eq!((schedule.every.count, schedule.next_day), (3, Some(strike)));
        shop.tell().await;
        assert!(shop.asked_changes().is_empty());
    })
    .await;
}

#[tokio::test]
async fn a_change_during_a_telling_is_told_after_it() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        let id = seen.subscription.id.clone();
        shop.svc.pause_subscription(ann(), id.clone()).await.unwrap();
        // Somebody tells the pause; the person resumes meanwhile.
        let taken: Vec<String> =
            sqlx::query_scalar("SELECT subscriptions.take_tellings(20, interval '1 minute')::text")
                .fetch_all(&shop.pool)
                .await
                .unwrap();
        assert_eq!(taken.len(), 1);
        let paused = shop.list().await[0].version;
        shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
        shop.svc.tell_due_schedules().await.unwrap();
        assert!(!shop.is_told().await, "nobody else tells it meanwhile");
        shop.payments.stands.lock().unwrap()[0].1.state = ScheduleState::Paused;
        sqlx::query("SELECT subscriptions.settle_telling($1, $2, 'told')")
            .bind(&id)
            .bind(paused)
            .execute(&shop.pool)
            .await
            .unwrap();
        assert!(!shop.is_told().await);
        shop.svc.tell_due_schedules().await.unwrap();
        assert!(shop.is_told().await);
        assert_eq!(shop.schedule().await.state, ScheduleState::Active);
    })
    .await;
}

#[tokio::test]
async fn one_taken_up_again_gets_a_new_schedule_only_when_the_old_one_has_ended() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.delivered().await.subscription.id;
        let first = shop.schedule().await;

        // Taken up again before payments was told of the end.
        shop.svc.end_subscription(ann(), id.clone()).await.unwrap();
        shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
        shop.tell().await;
        assert_eq!(shop.schedule().await, first);

        shop.svc.end_subscription(ann(), id.clone()).await.unwrap();
        shop.script(Script::LoseAnswer);
        for _ in 0..2 {
            shop.tell().await;
        }
        assert_eq!(
            (shop.schedule().await.state, shop.is_told().await),
            (ScheduleState::Ended, true)
        );

        // The start of the new one is lost, then the rhythm is changed: that is no other start.
        let again = shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
        for _ in 0..2 {
            shop.tell().await;
        }
        assert!(!shop.is_told().await);
        let change = SubscriptionChange {
            rhythm_months: Some(3),
            ..Default::default()
        };
        let changed = shop.change(&again, change).await.unwrap();
        shop.script(Script::Answer);
        shop.tell().await;
        let second = shop.schedule().await;
        assert_ne!(second.id, first.id);
        assert_eq!(
            (second.state, second.period, second.every.count),
            (ScheduleState::Active, 2, 3)
        );
        let next = changed.subscription.next_delivery.unwrap();
        assert_eq!(second.next_day, Some(shop.read(&format!("'{next}'::date - 3")).await));
        assert_eq!(shop.payments.stands.lock().unwrap().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn a_card_payments_refuses_is_shown_and_the_rest_is_told() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let seen = shop.delivered().await;
        shop.payments
            .method
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .id = "new".into();
        let to_card = |card: &str| SubscriptionChange {
            method_id: Some(card.into()),
            ..Default::default()
        };
        let changed = shop.change(&seen, to_card("new")).await.unwrap();
        shop.script(Script::Refuse(ScheduleAnswer::MethodExpired));
        shop.tell().await;
        assert!(shop.is_told().await);
        let shown = shop.list().await.remove(0);
        assert_eq!(shown.obstacle.as_deref(), Some(METHOD_UNUSABLE));
        assert_eq!(shown.version, changed.version);

        shop.script(Script::Answer);
        shop.payments
            .method
            .lock()
            .unwrap()
            .as_mut()
            .unwrap()
            .as_mut()
            .unwrap()
            .id = "newer".into();
        assert_eq!(shop.change(&shown, to_card("newer")).await.unwrap().obstacle, None);
        shop.tell().await;
        assert_eq!(shop.schedule().await.method_id, "newer");
    })
    .await;
}

/// Payments told a period that was not opened here, as after a pause of the same day.
#[tokio::test]
async fn a_schedule_never_strikes_on_a_day_it_has_struck_on_nor_in_the_past() {
    on_own_database(async |pool| {
        let shop = Shop::new(pool, true).await;
        let id = shop.delivered().await.subscription.id;
        let (today, tomorrow) = (shop.day(0).await, shop.day(1).await);
        for (struck, strike) in [(None, &today), (Some(today.clone()), &tomorrow)] {
            shop.run("UPDATE subscriptions.subscriptions SET next_delivery = now()::date - 5")
                .await;
            shop.payments.stands.lock().unwrap()[0].1.told_day = struck;
            shop.svc.pause_subscription(ann(), id.clone()).await.unwrap();
            shop.run("UPDATE subscriptions.subscriptions SET next_delivery = now()::date + 1")
                .await;
            shop.svc.resume_subscription(ann(), id.clone()).await.unwrap();
            shop.tell().await;
            assert_eq!(shop.schedule().await.next_day.as_ref(), Some(strike));
        }
    })
    .await;
}
