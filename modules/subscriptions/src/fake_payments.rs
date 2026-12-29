//! The saved methods and the schedules of a scripted `payments`, for the tests here and those of `cmd/subscriptions-svc`.

use std::sync::Mutex;

use async_trait::async_trait;
use opsapi::{Error, Status};
use paymentsapi::{
    HeldMethod, HeldMethodState, Interval, NewSchedule, SavedMethods, Schedule, ScheduleAnswer, ScheduleState,
    Schedules,
};

/// What becomes of a start of a schedule.
#[derive(Clone, Debug)]
pub(crate) enum Script {
    Answer,
    /// The schedule is kept and its answer lost.
    LoseAnswer,
    Fail(Status),
    Refuse(ScheduleAnswer),
}

pub(crate) struct FakePayments {
    pub(crate) script: Mutex<Script>,
    /// The kept schedules, each reference once.
    pub(crate) kept: Mutex<Vec<NewSchedule>>,
    /// How often a start of a schedule was asked for.
    pub(crate) asked: Mutex<usize>,
    pub(crate) method: Mutex<Result<Option<HeldMethod>, Status>>,
}

impl FakePayments {
    /// With an active method `method` of `user`.
    pub(crate) fn new(user: &str, method: &str) -> FakePayments {
        let held = HeldMethod {
            id: method.into(),
            user_id: user.into(),
            provider: "fake".into(),
            state: HeldMethodState::Active,
            brand: None,
            last_four: None,
        };
        FakePayments {
            script: Mutex::new(Script::Answer),
            kept: Mutex::new(Vec::new()),
            asked: Mutex::new(0),
            method: Mutex::new(Ok(Some(held))),
        }
    }

    fn keep(&self, new: NewSchedule) -> ScheduleAnswer {
        let mut kept = self.kept.lock().unwrap();
        match kept.iter().find(|k| k.reference == new.reference) {
            Some(known) if *known != new => return ScheduleAnswer::OtherContents,
            Some(_) => {}
            None => kept.push(new.clone()),
        }
        ScheduleAnswer::Schedule(Schedule {
            id: format!("schedule of {}", new.reference),
            user_id: new.user_id,
            state: ScheduleState::Active,
            method_id: new.method_id,
            method_state: HeldMethodState::Active,
            every: new.every,
            next_day: Some(new.first_day.clone()),
            first_day: new.first_day,
            period: new.first_period,
            told_day: None,
            skipped: 0,
            zone: "Europe/Warsaw".into(),
        })
    }
}

#[async_trait]
impl SavedMethods for FakePayments {
    async fn saved_method(&self, method_id: String) -> Result<Option<HeldMethod>, Error> {
        let held = self.method.lock().unwrap().clone();
        let held = held.map_err(|status| Error::new(status, "scripted answer"))?;
        Ok(held.filter(|m| m.id == method_id))
    }
}

#[async_trait]
impl Schedules for FakePayments {
    async fn start_schedule(&self, schedule: NewSchedule) -> Result<ScheduleAnswer, Error> {
        *self.asked.lock().unwrap() += 1;
        let script = self.script.lock().unwrap().clone();
        match script {
            Script::Answer => Ok(self.keep(schedule)),
            Script::LoseAnswer => {
                let _ = self.keep(schedule);
                Err(Error::unavailable("the answer was lost"))
            }
            Script::Fail(status) => Err(Error::new(status, "scripted answer")),
            Script::Refuse(answer) => Ok(answer),
        }
    }

    async fn schedule(&self, _caller: String, _reference: String) -> Result<Option<Schedule>, Error> {
        unreachable!("no start asks this")
    }

    async fn set_schedule_state(
        &self,
        _caller: String,
        _reference: String,
        _state: ScheduleState,
    ) -> Result<ScheduleAnswer, Error> {
        unreachable!("no start asks this")
    }

    async fn set_schedule_method(
        &self,
        _caller: String,
        _reference: String,
        _method_id: String,
    ) -> Result<ScheduleAnswer, Error> {
        unreachable!("no start asks this")
    }

    async fn set_schedule_interval(
        &self,
        _caller: String,
        _reference: String,
        _every: Interval,
    ) -> Result<ScheduleAnswer, Error> {
        unreachable!("no start asks this")
    }

    async fn move_schedule(
        &self,
        _caller: String,
        _reference: String,
        _first_day: String,
    ) -> Result<ScheduleAnswer, Error> {
        unreachable!("no start asks this")
    }
}
