//! Whether the source branch of a merge request still exists. `lorehub.branch_deleted`, `branch_created` and
//! `branch_pushed` have no order between them, so none of them sets or clears a mark: each only queues a
//! check of the branch (`review.source_checks`), as `create`, `reopen` and a deletion of review's own do. The
//! merge-check worker's loop claims due checks under a lease, asks lorehub's `branch_head` and writes what it
//! answers: the mark (`review.deleted_branches`) and a timeline row for a branch that is gone; for one that is
//! there, no mark, and its current head as the source head, as a push sets it. An event that arrives while
//! lorehub is asked takes the claim away, so the last answer written is one read after the last event.

use std::sync::Arc;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use lorehubapi::{NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Status};
use reviewapi::STATE_OPEN;
use sqlx::PgConnection;
use tokio::sync::watch;

use crate::internal;
use crate::merge_checks::{backoff, bounded, LEASE, ROWS_PER_PASS};
use crate::service::Service;
use crate::store_source_checks::{CheckFor, SourceCheck};

/// `AfterRegistration`: what was deleted before this subscription is found by the check `migrate` queues once
/// for each source branch of an open merge request.
pub(crate) const BRANCH_DELETED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.branch-deleted.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) fn on_branch_deleted<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: lorehubevents::BranchDeleted,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        queue_check(
            &svc,
            conn,
            &e.repository,
            &e.branch,
            &e.branch_name,
            CheckFor::Existence,
        )
        .await
        .map_err(BusError::transport)
    })
}

/// Queues a check of `branch` for an event, under the repository's lock; nothing in a purged repository.
pub(crate) async fn queue_check(
    svc: &Service,
    conn: &mut PgConnection,
    repository: &str,
    branch: &str,
    branch_name: &str,
    check: CheckFor,
) -> Result<(), sqlx::Error> {
    svc.store.lock_repository_tx(conn, repository).await?;
    if svc.store.repository_purged_tx(conn, repository).await? {
        return Ok(());
    }
    svc.store
        .queue_source_check_tx(conn, repository, branch, branch_name, check)
        .await
}

/// What one claimed source check came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The branch is gone and marked; the row is gone.
    Deleted,
    /// The branch exists and is not marked; `restored` when it was.
    Exists { restored: bool },
    /// The repository is purged, or lorehub refused the id as Invalid; the row is gone.
    Dropped,
    /// lorehub did not answer; the row is due again after a backoff, however old it is.
    Retry,
    /// An event or another worker took the claim; nothing was written.
    Lost,
}

/// Whether a branch exists, as lorehub answers it.
pub(crate) enum Seen {
    Gone,
    /// `None`: it has no revision.
    There(Option<String>),
}

/// Reads whether `branch` exists.
pub(crate) async fn see_branch(svc: &Service, repository: &str, branch: &str) -> Result<Seen, Error> {
    let asked = svc.revisions().branch_head(repository.to_string(), branch.to_string());
    match bounded("lorehub: branch_head", asked).await {
        Ok(found) => Ok(Seen::There(Some(found.head))),
        Err(e) if e.status == Status::NotFound && e.msg == UNKNOWN_BRANCH => Ok(Seen::Gone),
        Err(e) if e.status == Status::NotFound && e.msg == NO_HEAD => Ok(Seen::There(None)),
        Err(e) => Err(e),
    }
}

/// Runs due source checks until none is due, `ROWS_PER_PASS` ran or `stop` is set; answers each one's
/// repository and outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let Some(check) = svc.store.claim_source_check(LEASE).await.map_err(internal)? else {
            break;
        };
        let outcome = check_one(svc, &check).await?;
        outcomes.push((check.repository, outcome));
    }
    Ok(outcomes)
}

async fn check_one(svc: &Service, check: &SourceCheck) -> Result<Outcome, Error> {
    let seen = match see_branch(svc, &check.repository, &check.branch).await {
        Ok(seen) => seen,
        Err(e) if e.status == Status::Invalid => {
            tracing::warn!(repository = %check.repository, branch = %check.branch, error = %e.msg,
                "review: lorehub refused a source check as invalid; it was dropped");
            return match svc.store.delete_source_check(&svc.store.pool, check).await {
                Ok(true) => Ok(Outcome::Dropped),
                Ok(false) => Ok(Outcome::Lost),
                Err(e) => Err(internal(e)),
            };
        }
        Err(e) => {
            let delay = backoff(check.attempts);
            tracing::warn!(repository = %check.repository, branch = %check.branch, attempts = check.attempts,
                retry_in_secs = delay.as_secs(), error = %e.msg, "review: a source check failed at lorehub");
            return match svc.store.delay_source_check(check, delay).await {
                Ok(true) => Ok(Outcome::Retry),
                Ok(false) => Ok(Outcome::Lost),
                Err(e) => Err(internal(e)),
            };
        }
    };
    settle(svc, check, seen).await.map_err(internal)
}

/// Writes what lorehub answered, in one transaction under the repository's lock, which every writer that
/// queues a check holds too: a claim still there means no event came since the branch was read.
async fn settle(svc: &Service, check: &SourceCheck, seen: Seen) -> Result<Outcome, sqlx::Error> {
    let (store, repository, branch) = (&svc.store, &check.repository, &check.branch);
    let mut tx = store.pool.begin().await?;
    store.lock_repository_tx(&mut tx, repository).await?;
    if !store.delete_source_check(&mut *tx, check).await? {
        return Ok(Outcome::Lost);
    }
    if store.repository_purged_tx(&mut tx, repository).await? {
        tx.commit().await?;
        return Ok(Outcome::Dropped);
    }
    let head = match seen {
        Seen::Gone => {
            store
                .mark_deleted_tx(&mut tx, repository, branch, &check.branch_name)
                .await?;
            store.note_source_deleted_tx(&mut tx, repository, branch).await?;
            tx.commit().await?;
            return Ok(Outcome::Deleted);
        }
        Seen::There(head) => head,
    };
    let restored = store.clear_deleted_tx(&mut tx, repository, branch).await?;
    if restored {
        store
            .note_source_restored_tx(&mut tx, repository, branch, head.as_deref().unwrap_or_default())
            .await?;
    }
    if let Some(head) = head.filter(|_| restored || check.take_head) {
        let moved = store.take_source_head_tx(&mut tx, repository, branch, &head).await?;
        let mut open = Vec::new();
        for (id, state, target_branch, base_head) in &moved {
            if state == STATE_OPEN {
                store
                    .queue_merge_check_tx(&mut tx, repository, target_branch, base_head, "", None)
                    .await?;
                open.push(id.as_str());
            }
        }
        // A restored branch's row above names the head already.
        if !restored && !open.is_empty() {
            store.insert_timeline_pushed_tx(&mut tx, &open, None, &head).await?;
        }
    }
    tx.commit().await?;
    Ok(Outcome::Exists { restored })
}
