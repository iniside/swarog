//! Draft merge requests on the first push of a new branch. Lore decides which push that is: an
//! auto-open row is queued, in the delivery transaction, by a `lorehub.branch_created` delivery that
//! names its pusher and is not `seeded`, or by a `lorehub.branch_pushed` delivery with `first_push` set
//! that names its pusher (`merge_checks`). Nothing is queued in a purged repository or for a branch a
//! merge request was ever from, and one waits for as long as a change on a new branch (`proposing`) is to open the
//! branch's request itself. The merge-check worker's loop claims
//! due rows under a lease, reads the repository's default branch and both heads from lorehub, checks the
//! pusher's `read`, and opens a draft from the branch into the default branch, titled with the
//! branch name and authored by the pusher, in `create`'s transaction; the row is deleted in it.

use std::sync::Arc;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use lorehubapi::{NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Status};
use reviewapi::MAX_TITLE_BYTES;
use sqlx::PgConnection;
use tokio::sync::watch;

use crate::checks::{check_title_description, OPEN_EXISTS};
use crate::internal;
use crate::merge_attempts::LOOK_EVERY;
use crate::merge_checks::{backoff, bounded, LEASE, MAX_AGE, ROWS_PER_PASS};
use crate::service::Service;
use crate::source_checks::queue_check;
use crate::store::NewMergeRequest;
use crate::store_auto_open::AutoOpen;
use crate::store_source_checks::CheckFor;

/// `AfterRegistration`: a branch created before this module's first boot opens nothing.
pub(crate) const BRANCH_CREATED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.branch-created.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) fn on_branch_created<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: lorehubevents::BranchCreated,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        // First: it takes the pusher's lock, which comes before the repository's.
        if let Some(pusher) = e.pushed_by.as_deref().filter(|_| !e.seeded) {
            svc.store
                .queue_auto_open_tx(conn, &e.repository, &e.branch, pusher)
                .await
                .map_err(BusError::transport)?;
        }
        // A deleted branch brought back under its id is seen as a new one.
        queue_check(
            &svc,
            conn,
            &e.repository,
            &e.branch,
            &e.branch_name,
            CheckFor::Existence,
        )
        .await
        .map_err(BusError::transport)?;
        svc.store
            .reread_owners_into_tx(conn, &e.repository, &e.branch)
            .await
            .map_err(BusError::transport)
    })
}

/// What one claimed auto-open came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// A draft was opened; the row is gone.
    Opened,
    /// Nothing is to be opened; the row is gone.
    Skipped,
    /// The branch was created for a change that opens its own merge request; the row is due again until that is settled.
    Waiting,
    /// Lore, authz or the directory failed; the row is due again after a backoff.
    Retry,
    /// The lease ran out and another claim took the row; this worker left it untouched.
    Lost,
}

/// Drops the stale rows, then runs due auto-opens until none is due, `ROWS_PER_PASS` ran or `stop`
/// is set; answers each one's repository and outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    for (repository, source, attempts) in svc.store.drop_stale_auto_opens(MAX_AGE).await.map_err(internal)? {
        tracing::warn!(%repository, %source, attempts, "review: a draft auto-open unresolved for 7 days was dropped");
    }
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let Some(row) = svc.store.claim_auto_open(LEASE).await.map_err(internal)? else {
            break;
        };
        let outcome = open_one(svc, &row).await?;
        outcomes.push((row.repository, outcome));
    }
    Ok(outcomes)
}

/// Whether `e` says there is nothing to open: an Invalid id, or a branch that has no head or is gone.
fn nothing_to_open(e: &Error) -> bool {
    e.status == Status::Invalid || (e.status == Status::NotFound && (e.msg == NO_HEAD || e.msg == UNKNOWN_BRANCH))
}

/// `name` cut to at most `MAX_TITLE_BYTES` on a character boundary.
fn draft_title(name: &str) -> &str {
    let mut end = name.len().min(MAX_TITLE_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

/// Renews the claim's lease after a remote call, so the lease outlasts the next one; false once
/// another claim took the row.
async fn renew(svc: &Service, row: &AutoOpen) -> Result<bool, Error> {
    svc.store
        .delay_auto_open(&row.id, &row.claim, LEASE)
        .await
        .map_err(internal)
}

async fn open_one(svc: &Service, row: &AutoOpen) -> Result<Outcome, Error> {
    let repository = &row.repository;
    let generation = svc
        .store
        .registration_generation(&svc.store.pool, repository)
        .await
        .map_err(internal)?;
    let default = match bounded(
        "lorehub: default_branch",
        svc.revisions().default_branch(repository.clone()),
    )
    .await
    {
        Ok(Some(default)) if default.branch != row.source_branch => default,
        Ok(_) => return finish(svc, row, Outcome::Skipped).await,
        Err(e) if nothing_to_open(&e) => return finish(svc, row, Outcome::Skipped).await,
        Err(e) => return retry(svc, row, e).await,
    };
    if !renew(svc, row).await? {
        return Ok(Outcome::Lost);
    }
    let source = svc
        .revisions()
        .branch_head(repository.clone(), row.source_branch.clone());
    let source = match bounded("lorehub: branch_head", source).await {
        Ok(source) => source,
        Err(e) if nothing_to_open(&e) => return finish(svc, row, Outcome::Skipped).await,
        Err(e) => return retry(svc, row, e).await,
    };
    if !renew(svc, row).await? {
        return Ok(Outcome::Lost);
    }
    let target = match bounded(
        "lorehub: branch_head",
        svc.revisions().branch_head(repository.clone(), default.branch.clone()),
    )
    .await
    {
        Ok(target) => target,
        Err(e) if nothing_to_open(&e) => return finish(svc, row, Outcome::Skipped).await,
        Err(e) => return retry(svc, row, e).await,
    };
    if !renew(svc, row).await? {
        return Ok(Outcome::Lost);
    }
    match bounded("authz: actions", svc.may_read(&row.pushed_by, repository)).await {
        Ok(true) => {}
        Ok(false) => return finish(svc, row, Outcome::Skipped).await,
        Err(e) => return retry(svc, row, e).await,
    }
    if !renew(svc, row).await? {
        return Ok(Outcome::Lost);
    }
    let author_handle = match bounded("accounts: users_by_id", svc.handle_of(&row.pushed_by)).await {
        Ok(handle) => handle,
        Err(e) => return retry(svc, row, e).await,
    };
    if !renew(svc, row).await? {
        return Ok(Outcome::Lost);
    }
    // A name `create` would refuse as a title never opens; retrying it could not change that.
    let title = draft_title(&source.name);
    if check_title_description(title, "").is_err() {
        return finish(svc, row, Outcome::Skipped).await;
    }

    let mut tx = match svc.begin_open(repository, &row.pushed_by, &[], generation).await {
        Ok(tx) => tx,
        Err(e) if e.status == Status::Internal => return Err(e),
        Err(_) => return finish(svc, row, Outcome::Skipped).await,
    };
    if svc
        .store
        .ever_opened_from_tx(&mut tx, repository, &row.source_branch)
        .await
        .map_err(internal)?
    {
        if !svc
            .store
            .delete_auto_open(&mut *tx, &row.id, &row.claim)
            .await
            .map_err(internal)?
        {
            return Ok(Outcome::Lost);
        }
        tx.commit().await.map_err(internal)?;
        return Ok(Outcome::Skipped);
    }
    let own_request = svc.store.change_open_tx(&mut tx, repository, &row.source_branch).await;
    if own_request.map_err(internal)? {
        drop(tx);
        let waits = svc.store.delay_auto_open(&row.id, &row.claim, LOOK_EVERY).await;
        return Ok(if waits.map_err(internal)? {
            Outcome::Waiting
        } else {
            Outcome::Lost
        });
    }
    let new = NewMergeRequest {
        repository,
        source_branch: &row.source_branch,
        target_branch: &default.branch,
        source_head: &source.head,
        base_head: &target.head,
        title,
        description: "",
        author_id: &row.pushed_by,
        author_handle: &author_handle,
        draft: true,
        labels: &[],
    };
    match svc.insert_opened(&mut tx, &new, &source.name, Vec::new()).await {
        Ok(_) => {}
        Err(e) if e.status == Status::Conflict && e.msg == OPEN_EXISTS => {
            drop(tx);
            return finish(svc, row, Outcome::Skipped).await;
        }
        Err(e) => return Err(e),
    }
    if !svc
        .store
        .delete_auto_open(&mut *tx, &row.id, &row.claim)
        .await
        .map_err(internal)?
    {
        return Ok(Outcome::Lost);
    }
    tx.commit().await.map_err(internal)?;
    Ok(Outcome::Opened)
}

/// Deletes the claimed row: `outcome`, or [`Outcome::Lost`] when another claim took it.
async fn finish(svc: &Service, row: &AutoOpen, outcome: Outcome) -> Result<Outcome, Error> {
    if svc
        .store
        .delete_auto_open(&svc.store.pool, &row.id, &row.claim)
        .await
        .map_err(internal)?
    {
        Ok(outcome)
    } else {
        Ok(Outcome::Lost)
    }
}

async fn retry(svc: &Service, row: &AutoOpen, e: Error) -> Result<Outcome, Error> {
    let delay = backoff(row.attempts);
    tracing::warn!(
        repository = %row.repository,
        source = %row.source_branch,
        attempts = row.attempts,
        retry_in_secs = delay.as_secs(),
        error = %e.msg,
        "review: a draft auto-open failed at a remote call"
    );
    if svc
        .store
        .delay_auto_open(&row.id, &row.claim, delay)
        .await
        .map_err(internal)?
    {
        Ok(Outcome::Retry)
    } else {
        Ok(Outcome::Lost)
    }
}
