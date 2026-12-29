//! Brings the schedules in `payments` to what the subscriptions are. The job reads the schedule and asks for what differs, so
//! a repeated, a lost and a late call all end in the same schedule. Nobody waits for it: the row of the subscription
//! holds from the moment it is written.

use opsapi::Error;
use paymentsapi::{
    HeldMethodState, Interval, IntervalUnit, NewSchedule, Schedule, ScheduleAnswer, ScheduleState, Schedules,
};
use paymentsevents::{MethodChange, MethodChanged};
use serde::Deserialize;
use sqlx::PgConnection;
use subscriptionsapi::SubscriptionState;

use crate::service::{answer, internal, wired, Service, ASK_TIMEOUT};
use crate::starting::{BATCH, CALLER, DAYS_AHEAD, START_ZONE};

pub(crate) const METHOD_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "subscriptions.payments-method-changed.v1",
    start: bus::StartPosition::Genesis,
};

/// Longer than the five questions of a telling take together.
const LEASE_SECONDS: f64 = 60.0;

const ASK_ABOUT_SQL: &str = "SELECT subscriptions.ask_about_method($1, $2)";
const TAKE_SQL: &str = "SELECT subscriptions.take_tellings($1, make_interval(secs => $2))::text";
const SETTLE_SQL: &str = "SELECT subscriptions.settle_told($1, $2, $3)";
const PUT_OFF_SQL: &str = "SELECT subscriptions.put_off_telling($1, $2, $3)";

/// The day the schedule is to strike for a delivery: ahead of it, but neither past nor one it has struck on.
const DAY_SQL: &str = "\
SELECT greatest($1::date - $2::integer, (now() AT TIME ZONE $3)::date, $4::date + 1)::text";

/// `payments` told of a method: how the schedules with it stand is asked, whatever the event says of it.
pub(crate) async fn on_method_changed(conn: &mut PgConnection, told: &MethodChanged) -> Result<(), bus::Error> {
    if told.change == MethodChange::Saved {
        return Ok(());
    }
    let ask = sqlx::query(ASK_ABOUT_SQL).bind(&told.user_id).bind(&told.method_id);
    ask.execute(conn).await.map(|_| ()).map_err(bus::Error::transport)
}

#[derive(Deserialize)]
struct Telling {
    id: String,
    version: i64,
    state: SubscriptionState,
    schedule_ref: String,
    user_id: String,
    method_id: Option<String>,
    rhythm_months: u32,
    next_delivery: String,
    next_number: i64,
}

enum Outcome {
    /// Without a word about the card.
    Told,
    MethodUsable,
    MethodUnusable,
    /// An ended schedule never starts again.
    ScheduleEnded,
}

impl Outcome {
    fn word(&self) -> &'static str {
        match self {
            Outcome::Told => "told",
            Outcome::MethodUsable => "method_usable",
            Outcome::MethodUnusable => "method_unusable",
            Outcome::ScheduleEnded => "schedule_ended",
        }
    }
}

/// Whether the schedule can be charged.
fn standing(schedule: &Schedule) -> Outcome {
    match schedule.method_state {
        HeldMethodState::Active => Outcome::MethodUsable,
        HeldMethodState::Expired | HeldMethodState::Removed => Outcome::MethodUnusable,
    }
}

/// An answer that is right only for another moment: it is asked again.
fn not_now(answer: ScheduleAnswer) -> Error {
    Error::unavailable(format!("payments answered {answer:?}"))
}

impl Service {
    async fn ask_schedules<'a, T, F>(&'a self, ask: impl FnOnce(&'a dyn Schedules) -> F) -> Result<T, Error>
    where
        F: std::future::Future<Output = Result<T, Error>>,
    {
        let asked = async { ask(wired(&self.schedules, "payments")?.as_ref()).await };
        answer("payments", ASK_TIMEOUT, asked).await
    }

    async fn day_to_strike(&self, telling: &Telling, zone: &str, struck: Option<&str>) -> Result<String, Error> {
        sqlx::query_scalar(DAY_SQL)
            .bind(&telling.next_delivery)
            .bind(DAYS_AHEAD)
            .bind(if zone.is_empty() { START_ZONE } else { zone })
            .bind(struck)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)
    }

    async fn begin_schedule(&self, telling: &Telling, method_id: String, every: Interval) -> Result<Outcome, Error> {
        let schedule = NewSchedule {
            caller: CALLER.to_owned(),
            reference: telling.schedule_ref.clone(),
            user_id: telling.user_id.clone(),
            method_id,
            every,
            first_day: self.day_to_strike(telling, START_ZONE, None).await?,
            first_period: telling.next_number,
        };
        match self.ask_schedules(|s| s.start_schedule(schedule)).await? {
            // The deletion of the account ends the subscription when it is heard of here.
            ScheduleAnswer::Schedule(schedule) => Ok(standing(&schedule)),
            ScheduleAnswer::AccountDeleted => Ok(Outcome::Told),
            ScheduleAnswer::NoSuchMethod | ScheduleAnswer::MethodExpired => Ok(Outcome::MethodUnusable),
            other => Err(not_now(other)),
        }
    }

    /// Asks for what differs between the schedule and an active subscription.
    async fn bring_schedule(
        &self,
        telling: &Telling,
        mut schedule: Schedule,
        method_id: String,
        every: Interval,
    ) -> Result<Outcome, Error> {
        let reference = || (CALLER.to_owned(), telling.schedule_ref.clone());
        let mut refused = false;
        if schedule.method_id != method_id {
            let (caller, name) = reference();
            match self
                .ask_schedules(|s| s.set_schedule_method(caller, name, method_id))
                .await?
            {
                ScheduleAnswer::Schedule(changed) => schedule = changed,
                ScheduleAnswer::NoSuchMethod | ScheduleAnswer::MethodExpired => refused = true,
                other => return Err(not_now(other)),
            }
        }
        if schedule.every != every {
            let (caller, name) = reference();
            match self
                .ask_schedules(|s| s.set_schedule_interval(caller, name, every))
                .await?
            {
                ScheduleAnswer::Schedule(changed) => schedule = changed,
                other => return Err(not_now(other)),
            }
        }
        let day = self
            .day_to_strike(telling, &schedule.zone, schedule.told_day.as_deref())
            .await?;
        if schedule.next_day.as_ref() != Some(&day) {
            let (caller, name) = reference();
            match self.ask_schedules(|s| s.move_schedule(caller, name, day)).await? {
                ScheduleAnswer::Schedule(changed) => schedule = changed,
                other => return Err(not_now(other)),
            }
        }
        if schedule.state != ScheduleState::Active {
            let (caller, name) = reference();
            let state = ScheduleState::Active;
            match self
                .ask_schedules(|s| s.set_schedule_state(caller, name, state))
                .await?
            {
                ScheduleAnswer::Schedule(changed) => schedule = changed,
                other => return Err(not_now(other)),
            }
        }
        Ok(if refused {
            Outcome::MethodUnusable
        } else {
            standing(&schedule)
        })
    }

    async fn tell_schedule(&self, telling: &Telling) -> Result<Outcome, Error> {
        let (caller, name) = (CALLER.to_owned(), telling.schedule_ref.clone());
        let found = self.ask_schedules(|s| s.schedule(caller, name)).await?;
        let ended = found.as_ref().is_some_and(|s| s.state == ScheduleState::Ended);
        let stopped = match telling.state {
            SubscriptionState::Paused => ScheduleState::Paused,
            SubscriptionState::Ended => ScheduleState::Ended,
            SubscriptionState::Active | SubscriptionState::Starting => {
                let Some(method_id) = telling.method_id.clone() else {
                    return Ok(Outcome::Told);
                };
                let every = Interval {
                    unit: IntervalUnit::Month,
                    count: telling.rhythm_months,
                };
                return match found {
                    _ if ended => Ok(Outcome::ScheduleEnded),
                    Some(schedule) => self.bring_schedule(telling, schedule, method_id, every).await,
                    None => self.begin_schedule(telling, method_id, every).await,
                };
            }
        };
        let Some(schedule) = found.filter(|_| !ended) else {
            return Ok(Outcome::Told);
        };
        let stands = if Some(&schedule.method_id) == telling.method_id.as_ref() {
            standing(&schedule)
        } else {
            Outcome::Told
        };
        if schedule.state == stopped {
            return Ok(stands);
        }
        let (caller, name) = (CALLER.to_owned(), telling.schedule_ref.clone());
        match self
            .ask_schedules(|s| s.set_schedule_state(caller, name, stopped))
            .await?
        {
            ScheduleAnswer::Schedule(_) => Ok(stands),
            ScheduleAnswer::Ended => Ok(Outcome::Told),
            other => Err(not_now(other)),
        }
    }

    /// Tells `payments` of the subscriptions changed since it was told last.
    pub(crate) async fn tell_due_schedules(&self) -> Result<(), Error> {
        let due: Vec<String> = sqlx::query_scalar(TAKE_SQL)
            .bind(BATCH)
            .bind(LEASE_SECONDS)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let tellings = due.iter().map(async |telling| -> Result<(), Error> {
            let telling: Telling = serde_json::from_str(telling).map_err(internal)?;
            let done = match self.tell_schedule(&telling).await {
                Ok(outcome) => sqlx::query(SETTLE_SQL)
                    .bind(&telling.id)
                    .bind(telling.version)
                    .bind(outcome.word()),
                Err(e) => {
                    tracing::warn!(subscription = %telling.id, error = %e.msg, "subscriptions: payments was not told of a change yet");
                    sqlx::query(PUT_OFF_SQL)
                        .bind(&telling.id)
                        .bind(telling.version)
                        .bind(e.msg)
                }
            };
            done.execute(&self.pool).await.map(|_| ()).map_err(internal)
        });
        for done in futures::future::join_all(tellings).await {
            done?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "telling_tests.rs"]
mod tests;
