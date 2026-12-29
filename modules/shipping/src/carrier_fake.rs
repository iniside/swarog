//! A pretended carrier for trying the shop out: it takes any number and walks its parcel from the sender to the door or
//! the locker, or back. The way is kept in `shipping.fake_carrier_parcels`, so every process tells the same one. Steps that
//! came due by time are made when somebody asks, each at the moment it was due.

use std::time::{Duration, UNIX_EPOCH};

use anyhow::Context as _;
use async_trait::async_trait;
use opsapi::Error;
use sqlx::{PgConnection, PgPool};

use crate::carrier::{Answer, CarrierProvider, ParcelEvent, ParcelState, Tracked, LATEST_AGAIN};
use crate::service::internal;

pub(crate) const FAKE_CARRIER_DDL: &str = r#"
-- The way of a parcel of the pretended carrier, its last step last: the carrier's words, and the moment of each in
-- microseconds since 1970.
CREATE TABLE IF NOT EXISTS shipping.fake_carrier_parcels (
	parcel_id text     CONSTRAINT fake_carrier_parcels_pkey PRIMARY KEY REFERENCES shipping.parcels (id) ON DELETE CASCADE,
	to_locker boolean  NOT NULL,
	words     text[]   NOT NULL,
	moments   bigint[] NOT NULL,
	CHECK (cardinality(words) > 0 AND cardinality(words) = cardinality(moments))
);
"#;

const START_SQL: &str = "\
INSERT INTO shipping.fake_carrier_parcels (parcel_id, to_locker, words, moments) \
SELECT p.id, EXISTS (SELECT 1 FROM shipping.order_lockers l WHERE l.order_id = p.order_id), ARRAY[$2], \
       ARRAY[(extract(epoch FROM clock_timestamp()) * 1000000)::bigint] \
  FROM shipping.parcels p WHERE p.id = $1 \
ON CONFLICT (parcel_id) DO NOTHING";

const READ_SQL: &str = "\
SELECT f.to_locker, f.words, f.moments, a.city, (extract(epoch FROM clock_timestamp()) * 1000000)::bigint \
  FROM shipping.fake_carrier_parcels f \
  JOIN shipping.parcels p ON p.id = f.parcel_id \
  LEFT JOIN shipping.addresses a ON a.order_id = p.order_id \
 WHERE f.parcel_id = $1 FOR UPDATE OF f";

/// Whether it goes to a locker, the words, their moments, the town of the address and the time now.
type KeptWay = (bool, Vec<String>, Vec<i64>, Option<String>, i64);

const KEEP_SQL: &str = "UPDATE shipping.fake_carrier_parcels SET words = $2, moments = $3 WHERE parcel_id = $1";

/// Whether the parcel `$1` of the carrier `$2` is still asked about for the number its shipment has.
macro_rules! followed {
    () => {
        "p.id = $1 AND p.carrier = $2 AND p.next_ask_at IS NOT NULL AND s.order_id = p.order_id \
         AND s.status = 'shipped' AND s.tracking = p.tracking \
         AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id) \
         AND NOT EXISTS (SELECT 1 FROM shipping.order_facts f \
                          WHERE f.order_id = s.order_id AND f.refunded_at IS NOT NULL)"
    };
}

const FOLLOWED_SQL: &str = concat!(
    "SELECT EXISTS (SELECT 1 FROM shipping.parcels p, shipping.shipments s WHERE ",
    followed!(),
    ")"
);

/// Makes a parcel due at once. The new generation drops an answer that is on its way and does not know of the click.
const DUE_SQL: &str = concat!(
    "UPDATE shipping.parcels p SET next_ask_at = now(), generation = p.generation + 1, updated_at = now() \
       FROM shipping.shipments s WHERE ",
    followed!()
);

const SENDER_TOWN: &str = "Poznań";
const SORTING_TOWN: &str = "Stryków";
/// Where a parcel goes whose address is deleted.
const NO_ADDRESS_TOWN: &str = "Warszawa";
/// It keeps the events of a way far below `carrier::MAX_EVENTS`.
const MAX_FAILED_ATTEMPTS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Confirmed,
    TakenOver,
    Sorted,
    Arrived,
    OnTheRound,
    InLocker,
    Missed,
    Delivered,
    GoingBack,
    GivenBack,
}

impl Step {
    const ALL: [Step; 10] = [
        Step::Confirmed,
        Step::TakenOver,
        Step::Sorted,
        Step::Arrived,
        Step::OnTheRound,
        Step::InLocker,
        Step::Missed,
        Step::Delivered,
        Step::GoingBack,
        Step::GivenBack,
    ];

    /// The carrier's word, also in the table.
    fn word(self) -> &'static str {
        match self {
            Step::Confirmed => "confirmed",
            Step::TakenOver => "adopted_at_source_branch",
            Step::Sorted => "adopted_at_sorting_center",
            Step::Arrived => "adopted_at_target_branch",
            Step::OnTheRound => "out_for_delivery",
            Step::InLocker => "ready_to_pickup",
            Step::Missed => "undelivered",
            Step::Delivered => "delivered",
            Step::GoingBack => "return_in_transit",
            Step::GivenBack => "returned_to_sender",
        }
    }

    fn state(self) -> ParcelState {
        match self {
            Step::Confirmed => ParcelState::Registered,
            Step::TakenOver => ParcelState::Accepted,
            Step::Sorted | Step::Arrived => ParcelState::InTransit,
            Step::OnTheRound => ParcelState::OutForDelivery,
            Step::InLocker => ParcelState::ReadyToCollect,
            Step::Missed => ParcelState::AttemptFailed,
            Step::Delivered => ParcelState::Delivered,
            Step::GoingBack => ParcelState::Returning,
            Step::GivenBack => ParcelState::Returned,
        }
    }

    fn place(self, destination: &str) -> &str {
        match self {
            Step::Confirmed | Step::TakenOver | Step::GivenBack => SENDER_TOWN,
            Step::Sorted => SORTING_TOWN,
            _ => destination,
        }
    }

    /// The step after this one by itself, `None` at an end.
    fn next(self, to_locker: bool) -> Option<Step> {
        match self {
            Step::Confirmed => Some(Step::TakenOver),
            Step::TakenOver => Some(Step::Sorted),
            Step::Sorted => Some(Step::Arrived),
            Step::Arrived | Step::Missed => Some(Step::OnTheRound),
            Step::OnTheRound if to_locker => Some(Step::InLocker),
            Step::OnTheRound | Step::InLocker => Some(Step::Delivered),
            Step::GoingBack => Some(Step::GivenBack),
            Step::Delivered | Step::GivenBack => None,
        }
    }
}

/// What an operator does to a parcel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Click {
    /// Its next step.
    Move,
    /// Only while it is out for delivery, at most [`MAX_FAILED_ATTEMPTS`] times.
    FailAttempt,
    /// Once the carrier has it, until it is delivered or on its way back.
    SendBack,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Clicked {
    /// The parcel is now in this state, and due for a question.
    Moved(ParcelState),
    /// The click does not fit the state, which is this one; nothing changed.
    NotNow(ParcelState),
    /// The way has this many steps now, not as many as the operator saw; nothing changed.
    Changed(usize),
    /// Nobody asks about the parcel any more, or there is none.
    Closed,
}

impl Click {
    pub(crate) const ALL: [Click; 3] = [Click::Move, Click::FailAttempt, Click::SendBack];
}

/// A followed parcel as an operator sees it before a click.
#[derive(Debug)]
pub(crate) struct Look {
    pub(crate) state: ParcelState,
    /// The steps of the way so far.
    pub(crate) steps: usize,
    /// The clicks that fit now.
    pub(crate) fits: Vec<Click>,
}

struct Way {
    to_locker: bool,
    destination: String,
    /// Never empty; the moments are microseconds since 1970 and never go back.
    steps: Vec<(Step, i64)>,
}

impl Way {
    fn last(&self) -> (Step, i64) {
        *self.steps.last().expect("a way has its first step")
    }

    fn next(&self) -> Option<Step> {
        self.last().0.next(self.to_locker)
    }

    /// Makes the steps that came due until `now`.
    fn pass_time(&mut self, now: i64, pace: i64) {
        while let Some(next) = self.next().filter(|_| pace > 0) {
            let at = self.last().1 + pace;
            if at > now {
                return;
            }
            self.steps.push((next, at));
        }
    }

    /// The step that a click makes, `None` when it does not fit.
    fn clicked(&self, click: Click) -> Option<Step> {
        let last = self.last().0;
        match click {
            Click::Move => self.next(),
            Click::FailAttempt => {
                let failed = self.steps.iter().filter(|(step, _)| *step == Step::Missed).count();
                (last == Step::OnTheRound && failed < MAX_FAILED_ATTEMPTS).then_some(Step::Missed)
            }
            Click::SendBack => (!matches!(
                last,
                Step::Confirmed | Step::Delivered | Step::GoingBack | Step::GivenBack
            ))
            .then_some(Step::GoingBack),
        }
    }

    /// When it is delivered if nobody clicks; `None` for a parcel that waits for clicks, ended or goes back.
    fn estimate(&self, pace: i64) -> Option<i64> {
        let (mut step, mut at) = self.last();
        if pace == 0 || step == Step::Delivered {
            return None;
        }
        while let Some(next) = step.next(self.to_locker) {
            (step, at) = (next, at + pace);
        }
        (step == Step::Delivered).then_some(at)
    }

    fn answer(&self, now: i64, pace: i64) -> Answer {
        let moment = |micros: i64| UNIX_EPOCH + Duration::from_micros(micros.unsigned_abs());
        let events = self.steps.iter().enumerate().map(|(n, (step, at))| ParcelEvent {
            key: (n + 1).to_string(),
            at: moment(*at),
            state: Some(step.state()),
            word: step.word().into(),
            place: step.place(&self.destination).into(),
        });
        let ask_again = match self.next() {
            Some(_) if pace > 0 => Duration::from_micros((self.last().1 + pace - now).max(0).unsigned_abs()),
            _ => LATEST_AGAIN,
        };
        Answer {
            parcel: Some(Tracked {
                estimate: self.estimate(pace).map(moment),
                page: None,
                events: events.collect(),
            }),
            ask_again,
        }
    }
}

pub(crate) struct FakeCarrier {
    pool: PgPool,
    /// Microseconds between two steps, 0 when only a click moves a parcel.
    pace: i64,
}

impl FakeCarrier {
    pub(crate) fn new(pool: PgPool, step_seconds: u32) -> FakeCarrier {
        FakeCarrier {
            pool,
            pace: i64::from(step_seconds) * 1_000_000,
        }
    }

    /// The way of a parcel until now, its first step made if there is none, and the time. The row stays locked until the
    /// caller's transaction ends.
    async fn way(&self, conn: &mut PgConnection, parcel_id: &str) -> anyhow::Result<(Way, i64)> {
        sqlx::query(START_SQL)
            .bind(parcel_id)
            .bind(Step::Confirmed.word())
            .execute(&mut *conn)
            .await?;
        let row: Option<KeptWay> = sqlx::query_as(READ_SQL).bind(parcel_id).fetch_optional(conn).await?;
        let (to_locker, words, moments, city, now) = row.context("the pretended carrier has no such parcel")?;
        let steps: Option<Vec<Step>> = words
            .iter()
            .map(|word| Step::ALL.into_iter().find(|step| step.word() == word))
            .collect();
        let steps = steps.context("the pretended carrier does not know a step of this parcel")?;
        let mut way = Way {
            to_locker,
            destination: city.unwrap_or_else(|| NO_ADDRESS_TOWN.into()),
            steps: steps.into_iter().zip(moments).collect(),
        };
        let now = now.max(way.last().1);
        way.pass_time(now, self.pace);
        Ok((way, now))
    }

    async fn keep(conn: &mut PgConnection, parcel_id: &str, way: &Way) -> anyhow::Result<()> {
        let (words, moments): (Vec<&str>, Vec<i64>) = way.steps.iter().map(|(step, at)| (step.word(), *at)).unzip();
        sqlx::query(KEEP_SQL)
            .bind(parcel_id)
            .bind(words)
            .bind(moments)
            .execute(conn)
            .await?;
        Ok(())
    }

    /// The parcel as it is now, `None` when it is not followed. Nothing is kept.
    pub(crate) async fn look(&self, parcel_id: &str) -> Result<Option<Look>, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let followed: bool = sqlx::query_scalar(FOLLOWED_SQL)
            .bind(parcel_id)
            .bind(self.name())
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if !followed {
            return Ok(None);
        }
        let (way, _) = self.way(&mut tx, parcel_id).await.map_err(internal)?;
        Ok(Some(Look {
            state: way.last().0.state(),
            steps: way.steps.len(),
            fits: Click::ALL.into_iter().filter(|c| way.clicked(*c).is_some()).collect(),
        }))
    }

    /// Does what an operator clicked to a parcel of `shipping.parcels`, whose way had `seen` steps, and makes it due for
    /// a question at once.
    pub(crate) async fn click(&self, parcel_id: &str, click: Click, seen: usize) -> Result<Clicked, Error> {
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let due = sqlx::query(DUE_SQL)
            .bind(parcel_id)
            .bind(self.name())
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        if due.rows_affected() == 0 {
            return Ok(Clicked::Closed);
        }
        let (mut way, now) = self.way(&mut tx, parcel_id).await.map_err(internal)?;
        if way.steps.len() != seen {
            return Ok(Clicked::Changed(way.steps.len()));
        }
        let Some(step) = way.clicked(click) else {
            return Ok(Clicked::NotNow(way.last().0.state()));
        };
        way.steps.push((step, now));
        FakeCarrier::keep(&mut tx, parcel_id, &way).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Clicked::Moved(step.state()))
    }
}

#[async_trait]
impl CarrierProvider for FakeCarrier {
    fn name(&self) -> &str {
        "Test Express"
    }

    /// It would mark orders as delivered that were really sent.
    fn takes_earlier_orders(&self) -> bool {
        false
    }

    async fn track(&self, parcel_id: &str, _tracking: &str) -> anyhow::Result<Answer> {
        let mut tx = self.pool.begin().await?;
        let (way, now) = self.way(&mut tx, parcel_id).await?;
        FakeCarrier::keep(&mut tx, parcel_id, &way).await?;
        tx.commit().await?;
        Ok(way.answer(now, self.pace))
    }
}

#[cfg(test)]
#[path = "carrier_fake_tests.rs"]
mod tests;
