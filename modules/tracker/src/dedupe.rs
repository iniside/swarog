//! The duplicate scan. The hourly `tracker-dedupe` fire scans the projects never scanned or last scanned
//! [`SCAN_EVERY_DAYS`] or more days ago, one per `tracker.dedupe_scan_next` statement and so one per transaction (`dedupe_schema.rs`), until
//! none is due, [`PROJECTS_PER_FIRE`] are scanned or [`BUDGET`] has passed, the budget checked between projects. The
//! statements run on a transaction-pool connection: the shared clients' `lock_timeout` would end a scan's wait for a
//! project row that `tracker.delete_project` holds.

use std::time::{Duration, Instant};

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use pgpipe::{Error, Pipe};
use trackerapi::{CLOSED_STATES, SIMILARITY_THRESHOLD};

/// A fire before the first registration is made up by the next hourly one.
pub(crate) const DEDUPE_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.dedupe-on-scheduler.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) const SCAN_EVERY_DAYS: i32 = 7;
pub(crate) const PROJECTS_PER_FIRE: usize = 64;
pub(crate) const BUDGET: Duration = Duration::from_secs(5);

pub(crate) fn on_fired<'a>(
    pipe: Pipe,
    _delivery: Delivery<'a>,
    e: schedulerevents::Fired,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        if e.name != schedulerevents::schedule_names::TRACKER_DEDUPE {
            return Ok(());
        }
        scan(&pipe, BUDGET, PROJECTS_PER_FIRE)
            .await
            .map(|_| ())
            .map_err(BusError::transport)
    })
}

/// The ids of the projects scanned, in scan order.
pub(crate) async fn scan(pipe: &Pipe, budget: Duration, most: usize) -> Result<Vec<String>, Error> {
    let started = Instant::now();
    let closed = CLOSED_STATES.to_vec();
    let conn = pipe.transaction().await?;
    let mut scanned = Vec::new();
    while scanned.len() < most {
        let row = conn
            .query_one(
                "SELECT tracker.dedupe_scan_next(make_interval(days => $1::integer), $2::real, $3::text[])::text",
                &[&SCAN_EVERY_DAYS, &SIMILARITY_THRESHOLD, &closed],
            )
            .await
            .map_err(Error::Db)?;
        let Some(project) = row.get::<_, Option<String>>(0) else {
            break;
        };
        scanned.push(project);
        if started.elapsed() >= budget {
            break;
        }
    }
    Ok(scanned)
}
