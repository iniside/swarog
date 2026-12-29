use opsapi::{Identity, Status};
use paymentsapi::{HeldMethodState, Methods};
use serde_json::Value;
use testdb::test_pool;

use super::*;
use crate::border::{CardLabel, WebhookFact};
use crate::savings::tests::support::{world, World};
use crate::savings::tests::take;

const WEEK: IntervalUnit = IntervalUnit::Week;
const MONTH: IntervalUnit = IntervalUnit::Month;

/// The schedules of one person. The days of the tests are years ahead, so no pass with the real day finds them.
struct Desk {
    w: World,
    s: Scheduling,
    method: String,
}

fn on(day: &str) -> Today {
    Today {
        day: day.into(),
        zone: DEFAULT_ZONE.into(),
    }
}

fn every(unit: IntervalUnit, count: u32) -> Interval {
    Interval { unit, count }
}

fn stands(answer: ScheduleAnswer) -> Schedule {
    match answer {
        ScheduleAnswer::Schedule(schedule) => schedule,
        other => panic!("{other:?}"),
    }
}

impl Desk {
    async fn new(pool: &PgPool) -> Desk {
        let w = world(pool).await;
        let method = w.save().await;
        Desk {
            s: w.scheduling(),
            w,
            method,
        }
    }

    /// A schedule of the person, whose id is also the caller's name here.
    fn asked(&self, reference: &str, every: Interval, first_day: &str) -> NewSchedule {
        NewSchedule {
            caller: self.w.name.into(),
            reference: reference.into(),
            user_id: self.w.user.clone(),
            method_id: self.method.clone(),
            every,
            first_day: first_day.into(),
            first_period: 2,
        }
    }

    async fn start(&self, reference: &str, every: Interval, first_day: &str) -> Schedule {
        let new = self.asked(reference, every, first_day);
        stands(self.s.start_on(&new, on(first_day)).await.unwrap())
    }

    async fn change(&self, reference: &str, change: Change<'_>, day: &str) -> ScheduleAnswer {
        self.s.change_on(self.w.name, reference, change, on(day)).await.unwrap()
    }

    async fn read(&self, reference: &str, day: &str) -> Schedule {
        let read = self.s.read_on(self.w.name, reference, on(day)).await.unwrap();
        read.expect("the schedule is there")
    }

    /// A pass of the job on that day over one schedule; whether it told a period.
    async fn pass(&self, schedule: &Schedule, day: &str) -> bool {
        self.s.tell_one(&schedule.id, &on(day)).await.unwrap()
    }

    async fn events(&self, topic: &str) -> Vec<Value> {
        let sql = "SELECT payload::text FROM asyncevents.events WHERE topic = $1 AND payload->>'user_id' = $2 \
                    ORDER BY producer_xid, tie_breaker";
        let told = sqlx::query_scalar::<_, String>(sql).bind(topic).bind(&self.w.user);
        let told = told.fetch_all(&self.w.pool).await.unwrap();
        told.iter().map(|told| serde_json::from_str(told).unwrap()).collect()
    }

    /// Period, date and skipped dates of what was told.
    async fn told(&self) -> Vec<(i64, String, i64)> {
        let due = self.events("payments.period_due").await.into_iter();
        let due = due.map(|e| serde_json::from_value::<PeriodDue>(e).unwrap());
        due.map(|e| (e.period, e.day, e.skipped)).collect()
    }

    async fn lost(&self) -> Vec<Value> {
        let changed = self.events("payments.schedule_changed").await.into_iter();
        changed.map(|e| e["change"].clone()).collect()
    }
}

fn period(number: i64, day: &str, skipped: i64) -> (i64, String, i64) {
    (number, day.into(), skipped)
}

/// Each month has its last day when it is shorter, and the next one has the day wished for again; the same for a year from
/// 29 February.
#[tokio::test]
async fn the_ends_of_months_do_not_drift() {
    let Some(pool) = test_pool().await else { return };
    for (rhythm, days) in [
        (
            every(MONTH, 1),
            ["2032-01-31", "2032-02-29", "2032-03-31", "2032-04-30", "2032-05-31"],
        ),
        (
            every(MONTH, 1),
            ["2033-01-31", "2033-02-28", "2033-03-31", "2033-04-30", "2033-05-31"],
        ),
        (
            every(MONTH, 12),
            ["2032-02-29", "2033-02-28", "2034-02-28", "2035-02-28", "2036-02-29"],
        ),
        (
            every(WEEK, 2),
            ["2032-02-22", "2032-03-07", "2032-03-21", "2032-04-04", "2032-04-18"],
        ),
    ] {
        let d = Desk::new(&pool).await;
        let schedule = d.start("a", rhythm, days[0]).await;
        for (at, day) in days.iter().enumerate() {
            assert!(at == 0 || !d.pass(&schedule, days[at - 1]).await, "told once a day");
            let before = d.read("a", day).await;
            assert_eq!((before.next_day.as_deref(), before.period), (Some(*day), at as i64 + 2));
            assert!(d.pass(&schedule, day).await);
        }
        let expected: Vec<_> = days.iter().zip(2..).map(|(day, n)| period(n, day, 0)).collect();
        assert_eq!(d.told().await, expected);
    }
}

/// A day begins an hour earlier or later by UTC once the clock has changed, and the hour that comes twice tells nothing twice.
#[tokio::test]
async fn a_period_is_due_when_its_day_begins_in_the_zone() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let spring = d.start("spring", every(WEEK, 1), "2032-03-28").await;
    let autumn = d.start("autumn", every(WEEK, 1), "2032-10-31").await;
    for (schedule, moment, tells) in [
        (&spring, "2032-03-27T22:59:59Z", false),
        (&spring, "2032-03-27T23:00:00Z", true),
        (&spring, "2032-04-03T21:59:59Z", false),
        (&spring, "2032-04-03T22:00:00Z", true),
        (&autumn, "2032-10-30T21:59:59Z", false),
        (&autumn, "2032-10-30T22:00:00Z", true),
        (&autumn, "2032-10-31T00:30:00Z", false),
        (&autumn, "2032-10-31T01:30:00Z", false),
        (&autumn, "2032-11-06T22:59:59Z", false),
        (&autumn, "2032-11-06T23:00:00Z", true),
    ] {
        let day = day_in(&pool, DEFAULT_ZONE, Some(moment)).await.unwrap();
        assert_eq!(d.pass(schedule, &day).await, tells, "{moment}");
    }
    let day = day_in(&pool, "America/New_York", Some("2032-11-06T23:00:00Z")).await;
    assert_eq!(day.unwrap(), "2032-11-06");
}

#[tokio::test]
async fn a_pause_passes_over_its_dates_and_keeps_the_day_and_the_number() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let schedule = d.start("a", every(MONTH, 1), "2032-01-31").await;
    assert!(d.pass(&schedule, "2032-01-31").await);
    let state = |state, day| d.change("a", Change::State(state), day);
    let paused = stands(state(ScheduleState::Paused, "2032-02-10").await);
    assert_eq!((paused.state, paused.period), (ScheduleState::Paused, 3));
    assert!(!d.pass(&schedule, "2032-02-29").await);
    assert_eq!(d.read("a", "2032-04-02").await.next_day.as_deref(), Some("2032-04-30"));
    for _ in 0..2 {
        let resumed = stands(state(ScheduleState::Active, "2032-04-02").await);
        let is = (resumed.next_day.as_deref(), resumed.period, resumed.skipped);
        assert_eq!(is, (Some("2032-04-30"), 3, 0));
    }
    assert!(!d.pass(&schedule, "2032-04-29").await);
    // Active again on an active one: the period that is due stays.
    assert_eq!(
        stands(state(ScheduleState::Active, "2032-05-02").await)
            .next_day
            .as_deref(),
        Some("2032-04-30")
    );
    assert!(d.pass(&schedule, "2032-05-02").await);
    assert_eq!(d.told().await, [period(2, "2032-01-31", 0), period(3, "2032-04-30", 0)]);
}

/// The module was down over three dates: by the real day, both workers at once.
#[tokio::test]
async fn after_a_stop_two_workers_tell_the_latest_period_once() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let days = "SELECT to_char(today - 15, 'YYYY-MM-DD'), to_char(today - 1, 'YYYY-MM-DD'), \
                       to_char(today + 6, 'YYYY-MM-DD') FROM (SELECT (now() AT TIME ZONE $1)::date AS today) t";
    let (first, latest, next): (String, String, String) =
        sqlx::query_as(days).bind(DEFAULT_ZONE).fetch_one(&pool).await.unwrap();
    let schedule = d.start("a", every(WEEK, 1), &first).await;
    let other = d.w.scheduling();
    let (one, two) = tokio::join!(d.s.tell_due(), other.tell_due());
    one.unwrap();
    two.unwrap();
    d.s.tell_due().await.unwrap();
    assert_eq!(d.told().await, [period(2, &latest, 2)]);
    let event = d.events("payments.period_due").await.remove(0);
    let expected = serde_json::json!({
        "schedule_id": schedule.id, "caller": d.w.name, "reference": "a", "user_id": d.w.user, "method_id": d.method,
        "period": 2, "day": latest, "skipped": 2, "next_day": next, "zone": DEFAULT_ZONE,
    });
    assert_eq!(event, expected);
    let read = d.s.schedule(d.w.name.into(), "a".into()).await.unwrap().unwrap();
    let is = (read.period, read.skipped, read.told_day, read.next_day);
    assert_eq!(is, (3, 2, Some(latest), Some(next)));
}

/// A second worker waits for the first: it tells nothing after one that did, and the period after one that was stopped.
#[tokio::test]
async fn a_worker_behind_another_tells_only_what_that_one_did_not() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    for (reference, stopped) in [("done", false), ("stopped", true)] {
        let schedule = d.start(reference, every(MONTH, 1), "2032-01-10").await;
        let mut first = pool.begin().await.unwrap();
        let taken: Option<String> = sqlx::query_scalar(TAKE_SQL)
            .bind(&schedule.id)
            .bind("2032-01-10")
            .bind(DEFAULT_ZONE)
            .fetch_one(&mut *first)
            .await
            .unwrap();
        assert!(taken.is_some());
        let end = async {
            crate::test_support::someone_waits(&mut first).await;
            if stopped {
                first.rollback().await.unwrap();
            } else {
                first.commit().await.unwrap();
            }
        };
        let (told, ()) = tokio::join!(d.pass(&schedule, "2032-01-10"), end);
        assert_eq!(told, stopped, "{reference}");
        assert_eq!(d.read(reference, "2032-01-10").await.period, 3);
    }
}

/// A worker that waits behind the end finds nothing to tell.
#[tokio::test]
async fn a_schedule_that_ends_while_due_tells_nothing_more() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let schedule = d.start("a", every(MONTH, 1), "2032-01-10").await;
    let mut ending = pool.begin().await.unwrap();
    let end = "SELECT payments.change_schedule($1, 'a', 'state', 'ended', NULL, NULL, NULL, NULL, '2032-01-10')::text";
    let _: String = sqlx::query_scalar(end)
        .bind(d.w.name)
        .fetch_one(&mut *ending)
        .await
        .unwrap();
    let worker = async {
        crate::test_support::someone_waits(&mut ending).await;
        ending.commit().await.unwrap();
    };
    let (told, ()) = tokio::join!(d.pass(&schedule, "2032-01-10"), worker);
    assert!(!told);
    let ended = stands(d.change("a", Change::State(ScheduleState::Ended), "2032-01-10").await);
    assert_eq!((ended.state, ended.next_day), (ScheduleState::Ended, None));
    for change in [
        Change::State(ScheduleState::Active),
        Change::Method(&d.method),
        Change::FirstDay("2032-05-01"),
        Change::Every(every(WEEK, 1)),
    ] {
        assert_eq!(d.change("a", change, "2032-01-10").await, ScheduleAnswer::Ended);
    }
    assert!(!d.pass(&schedule, "2032-02-10").await);
    assert!(d.told().await.is_empty());
}

/// Without its method a schedule tells no period; with another one it tells the latest that is due, once.
#[tokio::test]
async fn a_lost_method_is_told_and_another_one_goes_on() {
    let Some(pool) = test_pool().await else { return };
    let mut d = Desk::new(&pool).await;
    let schedule = d.start("a", every(MONTH, 1), "2032-01-31").await;
    d.start("paused", every(MONTH, 1), "2032-01-31").await;
    d.start("ended", every(MONTH, 1), "2032-01-31").await;
    let _ = d
        .change("paused", Change::State(ScheduleState::Paused), "2032-01-31")
        .await;
    let _ = d
        .change("ended", Change::State(ScheduleState::Ended), "2032-01-31")
        .await;
    let who = || Identity::user(d.w.user.as_str());
    let mine = d.w.savings.my_methods(who()).await.unwrap().methods;
    assert_eq!(mine[0].schedules, Some(2), "the ended one does not count");
    for _ in 0..2 {
        d.w.savings.remove_method(who(), d.method.clone()).await.unwrap();
    }
    assert_eq!(d.lost().await, ["method_removed", "method_removed"]);
    assert!(!d.pass(&schedule, "2032-01-31").await && !d.pass(&schedule, "2032-02-29").await);
    let read = d.read("a", "2032-03-01").await;
    let is = (read.method_state, read.next_day.as_deref());
    assert_eq!(is, (HeldMethodState::Removed, Some("2032-01-31")));

    let theirs = Desk::new(&pool).await.method;
    for method in [&d.method, &theirs, "none"] {
        let refused = d.change("a", Change::Method(method), "2032-03-01").await;
        assert_eq!(refused, ScheduleAnswer::NoSuchMethod);
    }
    let old = std::mem::replace(&mut d.method, d.w.save().await);
    assert_ne!(old, d.method);
    let given = stands(d.change("a", Change::Method(&d.method), "2032-03-01").await);
    assert_eq!((given.method_state, given.period), (HeldMethodState::Active, 2));
    assert!(d.pass(&schedule, "2032-03-01").await && !d.pass(&schedule, "2032-03-01").await);
    assert_eq!(d.told().await, [period(2, "2032-02-29", 1)]);
    assert_eq!(d.events("payments.period_due").await[0]["method_id"], d.method.as_str());
}

/// A card that ran out stops its schedules until the bank renews it, each time told.
#[tokio::test]
async fn an_expired_card_stops_its_schedule_until_it_is_renewed() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let schedule = d.start("a", every(MONTH, 1), "2032-01-31").await;
    let past = "UPDATE payments.methods SET expiry_month = 1, expiry_year = 2020 WHERE id = $1 RETURNING method_ref";
    let method_ref: String = sqlx::query_scalar(past).bind(&d.method).fetch_one(&pool).await.unwrap();
    assert!(!d.pass(&schedule, "2032-01-31").await, "also before the change is told");
    d.w.savings.tidy().await.unwrap();
    assert!(!d.pass(&schedule, "2032-01-31").await);
    assert_eq!(d.read("a", "2032-01-31").await.method_state, HeldMethodState::Expired);
    let again = d.change("a", Change::Method(&d.method), "2032-01-31").await;
    assert_eq!(again, ScheduleAnswer::MethodExpired);
    let card = CardLabel {
        brand: "visa".into(),
        last_four: "0001".into(),
        expiry_month: 2,
        expiry_year: 2090,
    };
    take(&d.w, "a", WebhookFact::MethodUpdated { method_ref, card }).await;
    assert_eq!(d.lost().await, ["method_expired", "method_renewed"]);
    assert!(d.pass(&schedule, "2032-02-01").await);
}

#[tokio::test]
async fn a_schedule_is_started_once_per_reference() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let first = "2032-01-31";
    let new = d.asked("a", every(MONTH, 3), first);
    let start = async |new: &NewSchedule, day: &str| d.s.start_on(new, on(day)).await.unwrap();
    let theirs = NewSchedule {
        method_id: Desk::new(&pool).await.method,
        ..new.clone()
    };
    assert_eq!(start(&theirs, first).await, ScheduleAnswer::NoSuchMethod);
    assert_eq!(start(&new, "2032-02-01").await, ScheduleAnswer::DayPassed);
    assert_eq!(d.s.read_on(d.w.name, "a", on(first)).await.unwrap(), None);
    assert_eq!(
        d.change("a", Change::State(ScheduleState::Paused), first).await,
        ScheduleAnswer::NoSuchSchedule
    );

    let (one, two) = tokio::join!(start(&new, first), start(&new, first));
    assert_eq!(one, two);
    let schedule = stands(one);
    assert_eq!((schedule.period, schedule.zone.as_str()), (2, DEFAULT_ZONE));
    let other = NewSchedule {
        every: every(MONTH, 2),
        ..new.clone()
    };
    assert_eq!(start(&other, first).await, ScheduleAnswer::OtherContents);
    // The answer to the start was lost, and the schedule went on meanwhile.
    assert!(d.pass(&schedule, first).await);
    let _ = d.change("a", Change::Every(every(MONTH, 1)), "2032-02-02").await;
    let again = stands(start(&new, "2032-02-02").await);
    assert_eq!((again.id, again.period), (schedule.id, 3));
    assert_eq!(again.next_day.as_deref(), Some("2032-02-29"));

    for broken in [
        NewSchedule {
            caller: "a b".into(),
            ..new.clone()
        },
        NewSchedule {
            reference: String::new(),
            ..new.clone()
        },
        NewSchedule {
            every: every(WEEK, 0),
            ..new.clone()
        },
        NewSchedule {
            every: every(WEEK, MAX_INTERVAL_COUNT + 1),
            ..new.clone()
        },
        NewSchedule {
            first_period: 0,
            ..new.clone()
        },
        NewSchedule {
            first_day: "2033-02-29".into(),
            ..new.clone()
        },
        NewSchedule {
            first_day: "31.01.2032".into(),
            ..new.clone()
        },
    ] {
        let refused = d.s.start_schedule(broken.clone()).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid, "{broken:?}");
    }
}

#[tokio::test]
async fn the_schedules_of_a_deleted_account_end_and_none_is_started() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let schedule = d.start("a", every(MONTH, 1), "2032-01-31").await;
    for _ in 0..2 {
        d.w.delete_person().await;
    }
    assert!(!d.pass(&schedule, "2032-01-31").await);
    assert_eq!(d.read("a", "2032-01-31").await.state, ScheduleState::Ended);
    assert!(d.told().await.is_empty() && d.lost().await.is_empty());
    let new = d.asked("b", every(MONTH, 1), "2032-01-31");
    let refused = d.s.start_on(&new, on("2032-01-31")).await.unwrap();
    assert_eq!(refused, ScheduleAnswer::AccountDeleted);
}

/// Each case: first day and rhythm, the day until which periods were told, the change and its day, then the next dates.
#[tokio::test]
async fn a_changed_rhythm_is_counted_from_the_date_before() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    for (at, (rhythm, told, to, day, next, after)) in [
        // The day wished for stays: 31.
        (
            every(MONTH, 1),
            "2032-02-29",
            every(MONTH, 2),
            "2032-03-05",
            "2032-04-30",
            "2032-06-30",
        ),
        (
            every(MONTH, 2),
            "2032-01-31",
            every(MONTH, 1),
            "2032-02-05",
            "2032-02-29",
            "2032-03-31",
        ),
        // Dates of the new rhythm that have passed are not told.
        (
            every(MONTH, 6),
            "2032-01-31",
            every(MONTH, 1),
            "2032-05-02",
            "2032-05-31",
            "2032-06-30",
        ),
        (
            every(MONTH, 1),
            "2032-01-31",
            every(WEEK, 2),
            "2032-02-01",
            "2032-02-14",
            "2032-02-28",
        ),
        (
            every(WEEK, 1),
            "2032-01-31",
            every(MONTH, 1),
            "2032-02-01",
            "2032-02-29",
            "2032-03-31",
        ),
        // The first date of all, and one that is due, stay.
        (
            every(MONTH, 1),
            "",
            every(WEEK, 1),
            "2032-01-02",
            "2032-01-31",
            "2032-02-07",
        ),
        (
            every(MONTH, 1),
            "2032-01-31",
            every(MONTH, 3),
            "2032-03-01",
            "2032-02-29",
            "2032-05-31",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let name = at.to_string();
        let schedule = stands(
            d.s.start_on(&d.asked(&name, rhythm, "2032-01-31"), on("2032-01-01"))
                .await
                .unwrap(),
        );
        if !told.is_empty() {
            d.pass(&schedule, told).await;
        }
        for _ in 0..2 {
            let changed = stands(d.change(&name, Change::Every(to), day).await);
            assert_eq!(
                (changed.every, changed.next_day.as_deref()),
                (to, Some(next)),
                "case {at}"
            );
        }
        assert!(d.pass(&schedule, day.max(next)).await);
        assert_eq!(d.read(&name, next).await.next_day.as_deref(), Some(after), "case {at}");
    }
}

#[tokio::test]
async fn a_moved_schedule_is_counted_from_its_new_first_day() {
    let Some(pool) = test_pool().await else { return };
    let d = Desk::new(&pool).await;
    let schedule = d.start("a", every(MONTH, 1), "2032-01-10").await;
    assert!(d.pass(&schedule, "2032-01-10").await);
    for (first_day, day) in [("2032-01-09", "2032-01-10"), ("2032-01-31", "2032-02-01")] {
        let refused = d.change("a", Change::FirstDay(first_day), day).await;
        assert_eq!(refused, ScheduleAnswer::DayPassed);
    }
    let moved = stands(d.change("a", Change::FirstDay("2032-01-31"), "2032-01-20").await);
    assert_eq!((moved.next_day.as_deref(), moved.period), (Some("2032-01-31"), 3));
    assert!(d.pass(&schedule, "2032-01-31").await);
    // The answer was lost and the call comes again on the day it was moved to.
    let again = stands(d.change("a", Change::FirstDay("2032-01-31"), "2032-01-31").await);
    assert_eq!(again.next_day.as_deref(), Some("2032-02-29"));
    assert!(!d.pass(&schedule, "2032-01-31").await);
    assert_eq!(d.told().await, [period(2, "2032-01-10", 0), period(3, "2032-01-31", 0)]);
}
