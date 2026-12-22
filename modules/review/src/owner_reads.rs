//! Which code owner rules an open merge request touches. A worker of its own picks the requests of repositories
//! with rules whose stored answer (`review.owner_reads`) is missing or about another source head or another
//! revision of the list, asks lorehub's `touched_patterns` under a lease and stores what it answers for exactly
//! that head and revision. A push to the target branch, a target branch brought back and a reopen make the answer
//! due again and take a running claim away, as an event does to a source check. A read that keeps failing is tried
//! again without end; a repository whose reads keep failing pauses as a whole.

use std::sync::Arc;
use std::time::Duration;

use lorehubapi::{PatternTouch, NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Status};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::internal;
use crate::merge_checks::{backoff, bounded, supervise, Liveness, CALL_TIMEOUT, POLL_INTERVAL, ROWS_PER_PASS};
use crate::service::Service;
use crate::store_owner_reads::OwnerRead;

pub(crate) const READY_CHECK: &str = "review-owner-reads";

/// Outlasts both calls of a read, each bounded by `CALL_TIMEOUT`.
const LEASE: Duration = Duration::from_secs(CALL_TIMEOUT.as_secs() * 3);
/// The most of an example path that is stored.
pub(crate) const MAX_EXAMPLE_BYTES: usize = 1024;

/// What one claimed read came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The answer is stored.
    Stored,
    /// The read failed; it is due again after a backoff.
    Retry,
    /// The request, its head, its target or the list moved, or another worker took the claim; nothing was stored.
    Lost,
    /// The module is stopping; the read is due again at once.
    Stopped,
}

/// Why a read failed, and whether other requests of the repository would fail the same way.
struct Failure {
    error: Error,
    shared: bool,
}

/// Runs due reads until none is due, `ROWS_PER_PASS` ran or `stop` is set; answers each one's repository and
/// outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    let mut stop = stop.clone();
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let Some(read) = svc.store.claim_owner_read(LEASE).await.map_err(internal)? else {
            break;
        };
        let answer = tokio::select! {
            answer = ask(svc, &read) => Some(answer),
            _ = stop.wait_for(|stopping| *stopping) => None,
        };
        let outcome = match answer {
            Some(answer) => settle(svc, &read, answer).await.map_err(internal)?,
            None => {
                let released = svc.store.reread_owners_tx(&svc.store.pool, &read.merge_request_id);
                released.await.map_err(internal)?;
                Outcome::Stopped
            }
        };
        outcomes.push((read.repository, outcome));
    }
    Ok(outcomes)
}

/// Asks lorehub which patterns the merge into the target's current head touches.
async fn ask(svc: &Service, read: &OwnerRead) -> Result<Vec<PatternTouch>, Failure> {
    let lore = svc.revisions();
    let target = lore.branch_head(read.repository.clone(), read.target_branch.clone());
    let target = bounded("lorehub: branch_head", target).await.map_err(|error| Failure {
        shared: !(error.status == Status::Invalid
            || error.status == Status::NotFound && (error.msg == UNKNOWN_BRANCH || error.msg == NO_HEAD)),
        error,
    })?;
    let touched = lore.touched_patterns(
        read.repository.clone(),
        target.head,
        read.source_head.clone(),
        read.patterns.clone(),
    );
    // NotFound here is a lorehub without the method.
    let touched = bounded("lorehub: touched_patterns", touched)
        .await
        .map_err(|error| Failure {
            shared: error.status != Status::Invalid,
            error,
        })?;
    if touched.patterns.len() != read.patterns.len() {
        return Err(Failure {
            error: Error::internal(format!(
                "lorehub answered {} patterns of {}",
                touched.patterns.len(),
                read.patterns.len()
            )),
            shared: true,
        });
    }
    Ok(touched.patterns)
}

/// Writes what lorehub answered, in one transaction under the repository's lock, which every writer that moves a
/// head, saves the list or takes the claim away holds too.
async fn settle(
    svc: &Service,
    read: &OwnerRead,
    answer: Result<Vec<PatternTouch>, Failure>,
) -> Result<Outcome, sqlx::Error> {
    let store = &svc.store;
    let mut tx = store.pool.begin().await?;
    store.lock_repository_tx(&mut tx, &read.repository).await?;
    let (written, outcome) = match answer {
        Ok(touched) => {
            let counts: Vec<i64> = touched.iter().map(|touch| i64::from(touch.count)).collect();
            let examples: Vec<String> = touched
                .iter()
                .map(|touch| stored_example(touch.example.as_deref().unwrap_or_default()))
                .collect();
            let stored = store.store_owner_read_tx(&mut tx, read, &counts, &examples).await?;
            (stored, Outcome::Stored)
        }
        Err(Failure { error, shared }) => {
            let failures = read.failures.saturating_add(1);
            let delay = backoff(failures);
            tracing::warn!(repository = %read.repository, merge_request_id = %read.merge_request_id, failures,
                retry_in_secs = delay.as_secs(), error = %error.msg,
                "review: reading which code owner rules a merge request touches failed");
            let failed = store.fail_owner_read_tx(&mut tx, read, delay, shared).await?;
            (failed, Outcome::Retry)
        }
    };
    tx.commit().await?;
    Ok(if written { outcome } else { Outcome::Lost })
}

/// The start of `path` as it is stored: at most [`MAX_EXAMPLE_BYTES`], whole characters, without the NUL that
/// Postgres refuses in a text.
pub(crate) fn stored_example(path: &str) -> String {
    path[..path.floor_char_boundary(MAX_EXAMPLE_BYTES)].replace('\0', "")
}

async fn run_loop(svc: Arc<Service>, mut stop: watch::Receiver<bool>) {
    let mut ticker = tokio::time::interval(POLL_INTERVAL);
    loop {
        tokio::select! {
            _ = stop.changed() => break,
            _ = ticker.tick() => {}
        }
        if *stop.borrow() {
            break;
        }
        if let Err(e) = run_pass(&svc, &stop).await {
            tracing::error!(error = %e.msg, "review code-owner read pass failed");
        }
    }
}

pub(crate) fn spawn(svc: Arc<Service>, liveness: Liveness, stop: watch::Receiver<bool>) -> JoinHandle<()> {
    supervise(run_loop(svc, stop), liveness)
}
