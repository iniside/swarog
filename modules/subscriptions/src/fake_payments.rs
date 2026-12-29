//! The saved methods and the schedules of a scripted `payments`, for the tests here and those of `cmd/subscriptions-svc`.

use std::sync::Mutex;

use async_trait::async_trait;
use opsapi::{Error, Status};
use paymentsapi::{
    HeldMethod, HeldMethodState, Interval, NewSchedule, SavedMethods, Schedule, ScheduleAnswer, ScheduleState,
    Schedules,
};

/// What becomes of a question about a schedule.
#[derive(Clone, Debug)]
pub(crate) enum Script {
    Answer,
    /// What was asked is done and its answer lost.
    LoseAnswer,
    Fail(Status),
    Refuse(ScheduleAnswer),
}

pub(crate) struct FakePayments {
    pub(crate) script: Mutex<Script>,
    /// The kept schedules, each reference once.
    pub(crate) kept: Mutex<Vec<NewSchedule>>,
    /// How each of them stands, by its reference.
    pub(crate) stands: Mutex<Vec<(String, Schedule)>>,
    /// What was asked to be changed, in order.
    pub(crate) changes: Mutex<Vec<String>>,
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
            stands: Mutex::new(Vec::new()),
            changes: Mutex::new(Vec::new()),
            asked: Mutex::new(0),
            method: Mutex::new(Ok(Some(held))),
        }
    }

    /// The saved method, and what the schedules with it say of it.
    pub(crate) fn method_becomes(&self, id: &str, state: HeldMethodState) {
        if let Ok(Some(held)) = &mut *self.method.lock().unwrap() {
            held.id = id.into();
            held.state = state;
        }
        for (_, schedule) in self.stands.lock().unwrap().iter_mut() {
            if schedule.method_id == id {
                schedule.method_state = state;
            }
        }
    }

    fn keep(&self, new: NewSchedule) -> ScheduleAnswer {
        let mut kept = self.kept.lock().unwrap();
        let mut stands = self.stands.lock().unwrap();
        match kept.iter().find(|k| k.reference == new.reference) {
            Some(known) if *known != new => return ScheduleAnswer::OtherContents,
            Some(_) => {}
            None => {
                kept.push(new.clone());
                let schedule = Schedule {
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
                };
                stands.push((new.reference.clone(), schedule));
            }
        }
        let known = stands.iter().find(|(reference, _)| *reference == new.reference);
        ScheduleAnswer::Schedule(known.unwrap().1.clone())
    }

    fn change(
        &self,
        reference: &str,
        what: String,
        change: impl FnOnce(&mut Schedule),
    ) -> Result<ScheduleAnswer, Error> {
        self.changes.lock().unwrap().push(what);
        let script = self.script.lock().unwrap().clone();
        match script {
            Script::Fail(status) => return Err(Error::new(status, "scripted answer")),
            Script::Refuse(answer) => return Ok(answer),
            Script::Answer | Script::LoseAnswer => {}
        }
        let mut stands = self.stands.lock().unwrap();
        let Some((_, schedule)) = stands.iter_mut().find(|(known, _)| known == reference) else {
            return Ok(ScheduleAnswer::NoSuchSchedule);
        };
        if schedule.state == ScheduleState::Ended {
            return Ok(ScheduleAnswer::Ended);
        }
        change(schedule);
        if matches!(script, Script::LoseAnswer) {
            return Err(Error::unavailable("the answer was lost"));
        }
        Ok(ScheduleAnswer::Schedule(schedule.clone()))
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

    async fn schedule(&self, _caller: String, reference: String) -> Result<Option<Schedule>, Error> {
        if let Script::Fail(status) = *self.script.lock().unwrap() {
            return Err(Error::new(status, "scripted answer"));
        }
        let stands = self.stands.lock().unwrap();
        Ok(stands
            .iter()
            .find(|(known, _)| *known == reference)
            .map(|(_, s)| s.clone()))
    }

    async fn set_schedule_state(
        &self,
        _caller: String,
        reference: String,
        state: ScheduleState,
    ) -> Result<ScheduleAnswer, Error> {
        self.change(&reference, format!("{state:?}"), |s| s.state = state)
    }

    async fn set_schedule_method(
        &self,
        _caller: String,
        reference: String,
        method_id: String,
    ) -> Result<ScheduleAnswer, Error> {
        self.change(&reference, format!("method {method_id}"), |s| {
            s.method_id = method_id;
            s.method_state = HeldMethodState::Active;
        })
    }

    async fn set_schedule_interval(
        &self,
        _caller: String,
        reference: String,
        every: Interval,
    ) -> Result<ScheduleAnswer, Error> {
        self.change(&reference, format!("every {}", every.count), |s| s.every = every)
    }

    async fn move_schedule(
        &self,
        _caller: String,
        reference: String,
        first_day: String,
    ) -> Result<ScheduleAnswer, Error> {
        self.change(&reference, format!("day {first_day}"), |s| {
            s.next_day = Some(first_day.clone());
            s.first_day = first_day;
        })
    }
}
