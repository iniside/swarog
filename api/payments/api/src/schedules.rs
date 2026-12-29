//! Recurring dates another module is told of, to charge a saved method when each comes.

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

use crate::HeldMethodState;

/// Byte cap on the reference of a schedule.
pub const MAX_REFERENCE_BYTES: usize = 200;
/// The largest number of weeks or months between two dates.
pub const MAX_INTERVAL_COUNT: u32 = 60;
/// The largest number a schedule may begin its periods with.
pub const MAX_FIRST_PERIOD: i64 = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntervalUnit {
    Week,
    Month,
}

/// How far one date is from the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interval {
    pub unit: IntervalUnit,
    /// From 1 to [`MAX_INTERVAL_COUNT`].
    pub count: u32,
}

/// What a schedule is started with. Its days are written as `2027-01-31`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewSchedule {
    /// The word of the calling module, as in [`crate::NewCharge`].
    pub caller: String,
    /// The caller's name for this schedule, for good. ASCII without spaces, at most [`MAX_REFERENCE_BYTES`].
    pub reference: String,
    pub user_id: String,
    /// A method of that person that can be charged.
    pub method_id: String,
    pub every: Interval,
    /// The first date, today or later. Every other one is counted from it: after 31 January comes 28 February, then 31 March.
    pub first_day: String,
    /// The number of the period of that date, from 1 to [`MAX_FIRST_PERIOD`]: 2 for a caller that did the first one itself.
    pub first_period: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    Active,
    /// It tells no period until it is active again.
    Paused,
    /// For good, by the caller or with the account.
    Ended,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub user_id: String,
    pub state: ScheduleState,
    /// The method given last.
    pub method_id: String,
    /// Unless this is `Active` no period is told.
    pub method_state: HeldMethodState,
    pub every: Interval,
    pub first_day: String,
    /// The date of the next period to be told. In the past while one is due and cannot be told; for a paused schedule the date it would go on
    /// with if it were active again today; `None` once it has ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_day: Option<String>,
    /// The number the next period told will have.
    pub period: i64,
    /// The date of the last period told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub told_day: Option<String>,
    /// How many dates were due and never told, in all.
    pub skipped: i64,
    /// The time zone the days are of, as `Europe/Warsaw`. The operator can change it for all schedules.
    #[serde(default)]
    pub zone: String,
}

/// What a call of [`Schedules`] did. On every answer but `Schedule` nothing was changed.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleAnswer {
    /// The schedule as it stands now.
    Schedule(Schedule),
    /// The reference names a schedule that was started with other contents.
    OtherContents,
    NoSuchSchedule,
    /// Unknown, removed, or another person's.
    NoSuchMethod,
    /// The card of the method has run out.
    MethodExpired,
    AccountDeleted,
    /// The day is before today, or a period of that day or a later one was told.
    DayPassed,
    /// The schedule has ended.
    Ended,
}

/// Recurring schedules, for another module. No person has a route to them, and nothing is charged by them.
///
/// When a date comes, the event `payments.period_due` tells its period, once. When several have come since the last one, only the latest is
/// told and the others are counted as skipped. While the method cannot be charged none is told; the latest that is due is told as soon as it can be
/// again. The event `payments.schedule_changed` tells when that begins and ends.
///
/// Every call can be repeated and then changes nothing more. An error, `NotFound` from a process that does not know the
/// call included, is never an answer.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Schedules: Send + Sync {
    /// Starts a schedule once per `(caller, reference)`. A repeated start answers it as it stands, changed or ended since.
    ///
    /// `Status::Invalid` for a value that breaks the rules of [`NewSchedule`].
    #[retry_safe]
    async fn start_schedule(&self, schedule: NewSchedule) -> Result<ScheduleAnswer, Error>;

    /// The schedule under a reference; `None` when there is none.
    #[retry_safe]
    async fn schedule(&self, caller: String, reference: String) -> Result<Option<Schedule>, Error>;

    /// Pauses a schedule, has it go on, or ends it for good. One that goes on keeps its first day and passes over the dates before today, which
    /// are not counted as skipped.
    #[retry_safe]
    async fn set_schedule_state(
        &self,
        caller: String,
        reference: String,
        state: ScheduleState,
    ) -> Result<ScheduleAnswer, Error>;

    /// Gives a schedule another method. A period that is due is told then.
    #[retry_safe]
    async fn set_schedule_method(
        &self,
        caller: String,
        reference: String,
        method_id: String,
    ) -> Result<ScheduleAnswer, Error>;

    /// Changes how far the dates are from each other. The next one is then counted from the date before it and is never before today; the
    /// very first date, and one that is due, stay. The day of the month wished for stays too, unless weeks are changed to months or
    /// months to weeks.
    #[retry_safe]
    async fn set_schedule_interval(
        &self,
        caller: String,
        reference: String,
        every: Interval,
    ) -> Result<ScheduleAnswer, Error>;

    /// Moves the next date to `first_day`, from which the later ones are counted then. The number of the period stays. The first day it has
    /// already changes nothing.
    #[retry_safe]
    async fn move_schedule(
        &self,
        caller: String,
        reference: String,
        first_day: String,
    ) -> Result<ScheduleAnswer, Error>;
}
