//! Recurring dates another module is told of; nothing is charged here.
//!
//! The job ([`run`]) tells each period that is due in the transaction that sets the next date. The days are those of one
//! time zone, a setting. The table and the counting of the dates are in `schedules_schema`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bus::{AnyTx, Bus};
use opsapi::Error;
use paymentsapi::{
    Interval, IntervalUnit, NewSchedule, Schedule, ScheduleAnswer, ScheduleState, Schedules, MAX_CALLER_BYTES,
    MAX_FIRST_PERIOD, MAX_INTERVAL_COUNT, MAX_REFERENCE_BYTES,
};
use paymentsevents::{MethodChange, PeriodDue, ScheduleChange, ScheduleChanged, PERIOD_DUE, SCHEDULE_CHANGED};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::charges::is_name;
use crate::registry::{internal, Registry};
use crate::settings::load_setting;

const TICK: Duration = Duration::from_secs(5);
const BATCH: i64 = 100;

/// The zone of the days while the operator has set none.
pub(crate) const DEFAULT_ZONE: &str = "Europe/Warsaw";

const DAY_SQL: &str = "SELECT to_char(coalesce($2::timestamptz, now()) AT TIME ZONE $1, 'YYYY-MM-DD')";

const START_SQL: &str = "SELECT payments.start_schedule($1, $2, $3, $4, $5, $6, $7::date, $8, $9::date)::text";
const CHANGE_SQL: &str = "SELECT payments.change_schedule($1, $2, $3, $4, $5, $6, $7, $8::date, $9::date)::text";
const TAKE_SQL: &str = "SELECT payments.take_period($1, $2::date, $3)::text";
const END_SQL: &str = "SELECT payments.end_schedules_of($1)";

const READ_SQL: &str = "\
SELECT payments.shown_schedule(s, $3::date)::text FROM payments.schedules s WHERE (caller, reference) = ($1, $2)";

const DUE_SQL: &str = "\
SELECT id FROM payments.schedules \
 WHERE state = 'active' AND next_day <= $1::date AND payments.method_refused(user_id, method_id) IS NULL \
 ORDER BY next_day, id LIMIT $2";

const USED_BY_SQL: &str = "\
SELECT id, caller, reference, user_id FROM payments.schedules WHERE method_id = $1 AND state <> 'ended' ORDER BY id";

/// What `payments.start_schedule` and `payments.change_schedule` answer.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Answer {
    Schedule(Box<Schedule>),
    Refused(Refused),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Refused {
    OtherContents,
    NoSuchSchedule,
    NoSuchMethod,
    MethodExpired,
    AccountDeleted,
    DayPassed,
    Ended,
}

fn answered(answer: &str, zone: String) -> Result<ScheduleAnswer, Error> {
    Ok(match serde_json::from_str(answer).map_err(internal)? {
        Answer::Schedule(schedule) => ScheduleAnswer::Schedule(Schedule { zone, ..*schedule }),
        Answer::Refused(Refused::OtherContents) => ScheduleAnswer::OtherContents,
        Answer::Refused(Refused::NoSuchSchedule) => ScheduleAnswer::NoSuchSchedule,
        Answer::Refused(Refused::NoSuchMethod) => ScheduleAnswer::NoSuchMethod,
        Answer::Refused(Refused::MethodExpired) => ScheduleAnswer::MethodExpired,
        Answer::Refused(Refused::AccountDeleted) => ScheduleAnswer::AccountDeleted,
        Answer::Refused(Refused::DayPassed) => ScheduleAnswer::DayPassed,
        Answer::Refused(Refused::Ended) => ScheduleAnswer::Ended,
    })
}

/// A change of one schedule.
pub(crate) enum Change<'a> {
    State(ScheduleState),
    Method(&'a str),
    FirstDay(&'a str),
    Every(Interval),
}

/// Today, and the zone it is the day of.
#[derive(Clone)]
pub(crate) struct Today {
    pub(crate) day: String,
    pub(crate) zone: String,
}

/// The day in `zone` at a moment, now for `None`.
pub(crate) async fn day_in(pool: &PgPool, zone: &str, at: Option<&str>) -> Result<String, Error> {
    sqlx::query_scalar(DAY_SQL)
        .bind(zone)
        .bind(at)
        .fetch_one(pool)
        .await
        .map_err(internal)
}

fn unit_word(unit: IntervalUnit) -> &'static str {
    match unit {
        IntervalUnit::Week => "week",
        IntervalUnit::Month => "month",
    }
}

fn state_word(state: ScheduleState) -> &'static str {
    match state {
        ScheduleState::Active => "active",
        ScheduleState::Paused => "paused",
        ScheduleState::Ended => "ended",
    }
}

/// Whether `text` is a day as `2027-01-31`, in this millennium.
fn is_day(text: &str) -> bool {
    let shape = text.len() == 10
        && text.starts_with('2')
        && text.bytes().enumerate().all(|(at, b)| {
            if matches!(at, 4 | 7) {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        });
    if !shape {
        return false;
    }
    let number = |part: &str| part.parse::<u32>().unwrap_or(0);
    let (year, month, day) = (number(&text[..4]), number(&text[5..7]), number(&text[8..]));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u32::from(leap),
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    };
    (1..=days).contains(&day)
}

fn check_day(day: &str) -> Result<(), Error> {
    if is_day(day) {
        return Ok(());
    }
    Err(Error::invalid("first_day is a day like 2027-01-31"))
}

fn check_interval(every: Interval) -> Result<(), Error> {
    if (1..=MAX_INTERVAL_COUNT).contains(&every.count) {
        return Ok(());
    }
    Err(Error::invalid(format!("every.count is from 1 to {MAX_INTERVAL_COUNT}")))
}

fn check(new: &NewSchedule) -> Result<(), Error> {
    let refused = |why: String| Err(Error::invalid(why));
    if !is_name(&new.caller, MAX_CALLER_BYTES) {
        return refused(format!("caller is ASCII without spaces, 1 to {MAX_CALLER_BYTES} bytes"));
    }
    if !is_name(&new.reference, MAX_REFERENCE_BYTES) {
        return refused(format!(
            "reference is ASCII without spaces, 1 to {MAX_REFERENCE_BYTES} bytes"
        ));
    }
    if !(1..=MAX_FIRST_PERIOD).contains(&new.first_period) {
        return refused(format!("first_period is from 1 to {MAX_FIRST_PERIOD}"));
    }
    check_interval(new.every)?;
    check_day(&new.first_day)
}

pub(crate) struct Scheduling {
    registry: Arc<Registry>,
    bus: Arc<Bus>,
}

impl Scheduling {
    pub(crate) fn new(registry: Arc<Registry>, bus: Arc<Bus>) -> Scheduling {
        Scheduling { registry, bus }
    }

    async fn today(&self) -> Result<Today, Error> {
        let zone = zone(&self.registry).await?;
        let day = day_in(&self.registry.pool, &zone, None).await?;
        Ok(Today { day, zone })
    }

    async fn start_on(&self, new: &NewSchedule, today: Today) -> Result<ScheduleAnswer, Error> {
        let answer: String = sqlx::query_scalar(START_SQL)
            .bind(&new.caller)
            .bind(&new.reference)
            .bind(&new.user_id)
            .bind(&new.method_id)
            .bind(unit_word(new.every.unit))
            .bind(new.every.count as i32)
            .bind(&new.first_day)
            .bind(new.first_period)
            .bind(&today.day)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        answered(&answer, today.zone)
    }

    async fn change_on(
        &self,
        caller: &str,
        reference: &str,
        change: Change<'_>,
        today: Today,
    ) -> Result<ScheduleAnswer, Error> {
        let (mut state, mut method, mut every, mut first) = (None, None, None, None);
        let what = match change {
            Change::State(to) => {
                state = Some(state_word(to));
                "state"
            }
            Change::Method(id) => {
                method = Some(id);
                "method"
            }
            Change::FirstDay(day) => {
                first = Some(day);
                "first_day"
            }
            Change::Every(interval) => {
                every = Some(interval);
                "every"
            }
        };
        let answer: String = sqlx::query_scalar(CHANGE_SQL)
            .bind(caller)
            .bind(reference)
            .bind(what)
            .bind(state)
            .bind(method)
            .bind(every.map(|e| unit_word(e.unit)))
            .bind(every.map(|e| e.count as i32))
            .bind(first)
            .bind(&today.day)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        answered(&answer, today.zone)
    }

    async fn read_on(&self, caller: &str, reference: &str, today: Today) -> Result<Option<Schedule>, Error> {
        let row: Option<String> = sqlx::query_scalar(READ_SQL)
            .bind(caller)
            .bind(reference)
            .bind(&today.day)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let row: Option<Schedule> = row.map(|r| serde_json::from_str(&r)).transpose().map_err(internal)?;
        Ok(row.map(|schedule| Schedule {
            zone: today.zone,
            ..schedule
        }))
    }

    /// Tells the period of the schedule `id` that is due, if one is.
    async fn tell_one(&self, id: &str, today: &Today) -> Result<bool, Error> {
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let due: Option<String> = sqlx::query_scalar(TAKE_SQL)
            .bind(id)
            .bind(&today.day)
            .bind(&today.zone)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(due) = due else { return Ok(false) };
        let due: PeriodDue = serde_json::from_str(&due).map_err(internal)?;
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &PERIOD_DUE, &due)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(true)
    }

    /// Tells every period that is due.
    pub(crate) async fn tell_due(&self) -> Result<(), Error> {
        let today = self.today().await?;
        loop {
            let due: Vec<String> = sqlx::query_scalar(DUE_SQL)
                .bind(&today.day)
                .bind(BATCH)
                .fetch_all(&self.registry.pool)
                .await
                .map_err(internal)?;
            let mut told = 0;
            for id in &due {
                match self.tell_one(id, &today).await {
                    Ok(done) => told += usize::from(done),
                    Err(e) => {
                        tracing::warn!(schedule = %id, error = %e.msg, "payments: a period waits for the next pass")
                    }
                }
            }
            if due.len() < BATCH as usize || told == 0 {
                return Ok(());
            }
        }
    }
}

/// The time zone the days are of.
pub(crate) async fn zone(registry: &Registry) -> Result<String, Error> {
    let setting = load_setting(&registry.pool, &registry.zone_setting)
        .await
        .map_err(internal)?;
    let zone = setting.as_ref().and_then(|s| s.value.as_str());
    Ok(zone.unwrap_or(DEFAULT_ZONE).to_owned())
}

/// Tells of each schedule that uses the method what became of it, in the transaction that changed it.
pub(crate) async fn tell_of_method(
    bus: &Bus,
    conn: &mut PgConnection,
    change: MethodChange,
    method: &str,
) -> Result<(), bus::Error> {
    let change = match change {
        MethodChange::Removed => ScheduleChange::MethodRemoved,
        MethodChange::Expired => ScheduleChange::MethodExpired,
        MethodChange::Renewed => ScheduleChange::MethodRenewed,
        MethodChange::Saved | MethodChange::Other => return Ok(()),
    };
    let used_by: Vec<(String, String, String, String)> = sqlx::query_as(USED_BY_SQL)
        .bind(method)
        .fetch_all(&mut *conn)
        .await
        .map_err(bus::Error::transport)?;
    for (schedule_id, caller, reference, user_id) in used_by {
        let changed = ScheduleChanged {
            schedule_id,
            caller,
            reference,
            user_id,
            method_id: method.to_owned(),
            change,
        };
        bus.emit_tx(AnyTx::new(&mut *conn), &SCHEDULE_CHANGED, &changed).await?;
    }
    Ok(())
}

/// The account was deleted: its schedules end.
pub(crate) async fn forget_person(conn: &mut PgConnection, user: &str) -> Result<(), bus::Error> {
    sqlx::query(END_SQL)
        .bind(user)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

/// The job that tells the periods.
pub(crate) async fn run(scheduling: Arc<Scheduling>, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        if let Err(e) = scheduling.tell_due().await {
            tracing::warn!(error = %e.msg, "payments: a pass over the schedules failed");
        }
    }
}

#[async_trait]
impl Schedules for Scheduling {
    async fn start_schedule(&self, schedule: NewSchedule) -> Result<ScheduleAnswer, Error> {
        check(&schedule)?;
        self.start_on(&schedule, self.today().await?).await
    }

    async fn schedule(&self, caller: String, reference: String) -> Result<Option<Schedule>, Error> {
        self.read_on(&caller, &reference, self.today().await?).await
    }

    async fn set_schedule_state(
        &self,
        caller: String,
        reference: String,
        state: ScheduleState,
    ) -> Result<ScheduleAnswer, Error> {
        let today = self.today().await?;
        self.change_on(&caller, &reference, Change::State(state), today).await
    }

    async fn set_schedule_method(
        &self,
        caller: String,
        reference: String,
        method_id: String,
    ) -> Result<ScheduleAnswer, Error> {
        let today = self.today().await?;
        self.change_on(&caller, &reference, Change::Method(&method_id), today)
            .await
    }

    async fn set_schedule_interval(
        &self,
        caller: String,
        reference: String,
        every: Interval,
    ) -> Result<ScheduleAnswer, Error> {
        check_interval(every)?;
        let today = self.today().await?;
        self.change_on(&caller, &reference, Change::Every(every), today).await
    }

    async fn move_schedule(
        &self,
        caller: String,
        reference: String,
        first_day: String,
    ) -> Result<ScheduleAnswer, Error> {
        check_day(&first_day)?;
        let today = self.today().await?;
        self.change_on(&caller, &reference, Change::FirstDay(&first_day), today)
            .await
    }
}

#[cfg(test)]
#[path = "schedules_tests.rs"]
mod tests;
