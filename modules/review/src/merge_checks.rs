//! Merged detection. A `lorehub.branch_pushed` delivery moves the source head of the open and closed
//! merge requests from the pushed branch and queues `merge_checks` rows, all in the delivery
//! transaction with no remote call; a delivery with `first_push` set that names its pusher also queues
//! a draft (`auto_open`). A worker started in `start` claims due rows, asks
//! `lorehubapi::merged_heads` which open merge requests' source heads the target's history holds, and
//! marks those merged with `review.merged` in one transaction under the repository's lock; the event
//! says whether the target is the repository's default branch (`Revisions::default_branch`, false
//! when that read fails). A claim
//! leases its row under a claim token; the lease is renewed after every lorehub call, and a worker whose
//! claim another one took deletes and delays nothing. A row `create` queued re-checks the request's
//! source head instead. The same loop runs the draft auto-opens (`auto_open`), the source checks
//! (`source_checks`) and the branch deletions (`branch_deletes`).

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use futures::FutureExt;
use lorehubapi::{MAX_CANDIDATES, NO_HEAD, UNKNOWN_BRANCH};
use opsapi::{Error, Status};
use reviewapi::STATE_OPEN;
use sqlx::PgConnection;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::internal;
use crate::service::Service;
use crate::source_checks::queue_check;
use crate::store_merge_checks::MergeCheck;
use crate::store_source_checks::CheckFor;
use crate::webhook_source;

/// `AfterRegistration`: a push from before this module's first boot moves no merge request.
pub(crate) const BRANCH_PUSHED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "review.branch-pushed.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) const READY_CHECK: &str = "review-merge-checks";

pub(crate) const POLL_INTERVAL: Duration = Duration::from_secs(5);
/// Bounds each lorehub call; the lease, renewed after each, outlasts one.
pub(crate) const CALL_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const LEASE: Duration = Duration::from_secs(CALL_TIMEOUT.as_secs() * 2);
pub(crate) const BACKOFF_BASE: Duration = Duration::from_secs(5);
pub(crate) const BACKOFF_MAX: Duration = Duration::from_secs(300);
pub(crate) const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub(crate) const ROWS_PER_PASS: usize = 64;
/// Under the app's 5 s module stop grace.
const STOP_GRACE: Duration = Duration::from_secs(4);

pub(crate) fn on_branch_pushed<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    e: lorehubevents::BranchPushed,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        let pusher = e.pushed_by.as_deref();
        if let Some(pusher) = pusher.filter(|_| e.first_push) {
            svc.store
                .queue_auto_open_tx(conn, &e.repository, &e.branch, pusher)
                .await
                .map_err(BusError::transport)?;
        }
        svc.store
            .track_push_tx(conn, &e.repository, &e.branch, &e.previous_head, &e.head, pusher)
            .await
            .map_err(BusError::transport)?;
        svc.store
            .reread_owners_into_tx(conn, &e.repository, &e.branch)
            .await
            .map_err(BusError::transport)?;
        // The push may have brought the branch back. It set the source heads itself.
        queue_check(&svc, conn, &e.repository, &e.branch, &e.branch_name, CheckFor::Push)
            .await
            .map_err(BusError::transport)
    })
}

/// What one claimed check came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The row is gone; `merged` merge requests were marked.
    Done { merged: usize, truncated: bool },
    /// The source re-check is done and its row gone; `moved` when it set a new source head.
    Rechecked { moved: bool },
    /// Lore failed; the row is due again after a backoff.
    Retry,
    /// Lore refused the request as Invalid; the row is gone.
    Dropped,
    /// The lease ran out and another claim took the row; this worker left it untouched.
    Lost,
}

/// A remote call bounded by `CALL_TIMEOUT`; its elapse is Unavailable.
pub(crate) async fn bounded<T>(
    what: &str,
    call: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    match tokio::time::timeout(CALL_TIMEOUT, call).await {
        Ok(answer) => answer,
        Err(_) => Err(Error::unavailable(format!("{what} timed out"))),
    }
}

pub(crate) fn backoff(attempts: i32) -> Duration {
    let doublings = attempts.saturating_sub(1).clamp(0, 16) as u32;
    BACKOFF_BASE.saturating_mul(1 << doublings).min(BACKOFF_MAX)
}

/// Drops the stale rows, then runs due checks until none is due, `ROWS_PER_PASS` ran or `stop` is
/// set; answers each check's repository and outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    for (repository, target, attempts) in svc.store.drop_stale_merge_checks(MAX_AGE).await.map_err(internal)? {
        tracing::warn!(%repository, %target, attempts, "review: a merge check unresolved for 7 days was dropped");
    }
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let Some(check) = svc.store.claim_merge_check(LEASE).await.map_err(internal)? else {
            break;
        };
        let outcome = match (&check.merge_request_id, check.expected_pushes) {
            (Some(id), Some(expected)) => recheck_source(svc, &check, id, expected).await?,
            _ => check_one(svc, &check).await?,
        };
        outcomes.push((check.repository, outcome));
    }
    Ok(outcomes)
}

/// Pushes the claim's lease out after a lorehub call; false once another claim took the row.
async fn renew(svc: &Service, check: &MergeCheck) -> Result<bool, Error> {
    svc.store
        .delay_merge_check(&check.id, &check.claim, LEASE)
        .await
        .map_err(internal)
}

/// Deletes the claimed row: `outcome`, or [`Outcome::Lost`] when another claim took it.
async fn finish(svc: &Service, check: &MergeCheck, outcome: Outcome) -> Result<Outcome, Error> {
    if svc
        .store
        .delete_merge_check(&svc.store.pool, &check.id, &check.claim)
        .await
        .map_err(internal)?
    {
        Ok(outcome)
    } else {
        Ok(Outcome::Lost)
    }
}

/// Whether lorehub answered that `branch` has no head or does not exist.
fn no_branch_head(e: &Error) -> bool {
    e.status == Status::NotFound && (e.msg == NO_HEAD || e.msg == UNKNOWN_BRANCH)
}

fn dropped_as_invalid(check: &MergeCheck, e: &Error) {
    tracing::warn!(
        repository = %check.repository,
        target = %check.target_branch,
        merge_request_id = ?check.merge_request_id,
        error = %e.msg,
        "review: lorehub refused a merge check as invalid; it was dropped"
    );
}

/// A source re-check of the merge request `id`, queued by `create`, whose head read may predate a
/// push delivered before its insert: reads the source head and sets it only while the merge request's
/// push counter is still `expected` (no push delivery moved it since `create`), then queues a check
/// of an open request's target from its base head, which also covers a target push delivered in
/// that window.
async fn recheck_source(svc: &Service, check: &MergeCheck, id: &str, expected: i64) -> Result<Outcome, Error> {
    let Some(merge_request) = svc.store.merge_request(id).await.map_err(internal)? else {
        return finish(svc, check, Outcome::Rechecked { moved: false }).await;
    };
    let asked = svc
        .revisions()
        .branch_head(check.repository.clone(), merge_request.source_branch.clone());
    let head = match tokio::time::timeout(CALL_TIMEOUT, asked).await {
        Ok(Ok(branch)) => Some(branch.head),
        // A source with no revision, or deleted (`source_checks` marks it), keeps the head the merge request holds.
        Ok(Err(e)) if no_branch_head(&e) => None,
        Ok(Err(e)) if e.status == Status::Invalid => {
            dropped_as_invalid(check, &e);
            return finish(svc, check, Outcome::Dropped).await;
        }
        Ok(Err(e)) => return retry(svc, check, e).await,
        Err(_) => return retry(svc, check, Error::unavailable("lorehub: branch_head timed out")).await,
    };
    if !renew(svc, check).await? {
        return Ok(Outcome::Lost);
    }
    let mut tx = svc.store.pool.begin().await.map_err(internal)?;
    svc.store
        .lock_repository_tx(&mut tx, &check.repository)
        .await
        .map_err(internal)?;
    let mut moved = false;
    if !svc
        .store
        .repository_purged_tx(&mut tx, &check.repository)
        .await
        .map_err(internal)?
    {
        let state = svc.store.lock_state_tx(&mut tx, id).await.map_err(internal)?;
        if let Some(head) = head.as_deref() {
            moved = svc
                .store
                .recheck_source_tx(&mut tx, id, expected, head)
                .await
                .map_err(internal)?;
        }
        if state.as_deref() == Some(STATE_OPEN) {
            let (target, base) = (&merge_request.target_branch, &merge_request.base_head);
            svc.store
                .queue_merge_check_tx(&mut tx, &check.repository, target, base, "", None)
                .await
                .map_err(internal)?;
        }
    }
    if !svc
        .store
        .delete_merge_check(&mut *tx, &check.id, &check.claim)
        .await
        .map_err(internal)?
    {
        return Ok(Outcome::Lost);
    }
    tx.commit().await.map_err(internal)?;
    Ok(Outcome::Rechecked { moved })
}

async fn check_one(svc: &Service, check: &MergeCheck) -> Result<Outcome, Error> {
    let lore = svc.revisions();
    let head = if check.head.is_empty() {
        let asked = lore.branch_head(check.repository.clone(), check.target_branch.clone());
        match tokio::time::timeout(CALL_TIMEOUT, asked).await {
            Ok(Ok(branch)) => branch.head,
            // A target with no revision yet, or deleted, holds no merge.
            Ok(Err(e)) if no_branch_head(&e) => {
                return finish(
                    svc,
                    check,
                    Outcome::Done {
                        merged: 0,
                        truncated: false,
                    },
                )
                .await;
            }
            Ok(Err(e)) if e.status == Status::Invalid => {
                dropped_as_invalid(check, &e);
                return finish(svc, check, Outcome::Dropped).await;
            }
            Ok(Err(e)) => return retry(svc, check, e).await,
            Err(_) => return retry(svc, check, Error::unavailable("lorehub: branch_head timed out")).await,
        }
    } else {
        check.head.clone()
    };
    if check.head.is_empty() && !renew(svc, check).await? {
        return Ok(Outcome::Lost);
    }
    let candidates = svc
        .store
        .open_source_heads(&check.repository, &check.target_branch)
        .await
        .map_err(internal)?;
    let (mut merged, mut truncated) = (0, false);
    let mut merged_by_handle: Option<String> = None;
    let mut into_default: Option<bool> = None;
    for chunk in candidates.chunks(MAX_CANDIDATES) {
        let asked = lore.merged_heads(
            check.repository.clone(),
            head.clone(),
            check.previous_head.clone(),
            chunk.to_vec(),
        );
        let answer = match tokio::time::timeout(CALL_TIMEOUT, asked).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(e)) if e.status == Status::Invalid => {
                dropped_as_invalid(check, &e);
                return finish(svc, check, Outcome::Dropped).await;
            }
            Ok(Err(e)) => return retry(svc, check, e).await,
            Err(_) => return retry(svc, check, Error::unavailable("lorehub: merged_heads timed out")).await,
        };
        if !renew(svc, check).await? {
            return Ok(Outcome::Lost);
        }
        if answer.truncated {
            truncated = true;
            tracing::warn!(
                repository = %check.repository,
                target = %check.target_branch,
                %head,
                "review: lorehub's history walk was truncated; a merge request it did not reach stays open"
            );
        }
        if answer.merged.is_empty() {
            continue;
        }
        let handle = match (&merged_by_handle, &check.pushed_by) {
            (Some(handle), _) => handle.clone(),
            (None, Some(pusher)) => {
                let handle = pusher_handle(svc, pusher).await;
                if !renew(svc, check).await? {
                    return Ok(Outcome::Lost);
                }
                merged_by_handle = Some(handle.clone());
                handle
            }
            (None, None) => String::new(),
        };
        let into_default_branch = match into_default {
            Some(into) => into,
            None => {
                let into = is_default_branch(svc, check).await;
                if !renew(svc, check).await? {
                    return Ok(Outcome::Lost);
                }
                into_default = Some(into);
                into
            }
        };
        merged += mark_merged(
            svc,
            check,
            &head,
            &answer.merged,
            &answer.matches,
            &handle,
            into_default_branch,
        )
        .await?;
    }
    finish(svc, check, Outcome::Done { merged, truncated }).await
}

async fn retry(svc: &Service, check: &MergeCheck, e: Error) -> Result<Outcome, Error> {
    let delay = backoff(check.attempts);
    tracing::warn!(
        repository = %check.repository,
        target = %check.target_branch,
        merge_request_id = ?check.merge_request_id,
        attempts = check.attempts,
        retry_in_secs = delay.as_secs(),
        error = %e.msg,
        "review: a merge check failed at lorehub"
    );
    if svc
        .store
        .delay_merge_check(&check.id, &check.claim, delay)
        .await
        .map_err(internal)?
    {
        Ok(Outcome::Retry)
    } else {
        Ok(Outcome::Lost)
    }
}

/// Marks merged the open merge requests whose source head is in `merged` and emits `review.merged`
/// for each, in one transaction under the repository's lock, so a purged repository is never marked. The same
/// transaction queues the deletion of their source branches where the repository's rule is on.
/// The check's pusher is credited with `merged_by_handle` unless purged, checked under their lock.
async fn mark_merged(
    svc: &Service,
    check: &MergeCheck,
    head: &str,
    merged: &[String],
    matches: &[lorehubapi::MergedMatch],
    merged_by_handle: &str,
    into_default_branch: bool,
) -> Result<usize, Error> {
    if merged.is_empty() {
        return Ok(0);
    }
    let by_source: HashMap<&str, &str> = matches
        .iter()
        .filter(|m| !m.merge_revision.is_empty())
        .map(|m| (m.source_head.as_str(), m.merge_revision.as_str()))
        .collect();
    let mut seen = HashSet::new();
    let head_revisions: Vec<(&str, &str)> = merged
        .iter()
        .filter(|source_head| seen.insert(source_head.as_str()))
        .map(|source_head| {
            let merge_revision = by_source.get(source_head.as_str()).copied().unwrap_or(head);
            (source_head.as_str(), merge_revision)
        })
        .collect();
    let mut tx = svc.store.pool.begin().await.map_err(internal)?;
    let (merged_by_id, merged_by_handle) = match check.pushed_by.as_deref() {
        Some(pusher)
            if svc
                .store
                .lock_users_tx(&mut tx, &[pusher])
                .await
                .map_err(internal)?
                .is_empty() =>
        {
            (Some(pusher.to_string()), merged_by_handle.to_string())
        }
        _ => (None, String::new()),
    };
    svc.store
        .lock_repository_tx(&mut tx, &check.repository)
        .await
        .map_err(internal)?;
    if svc
        .store
        .repository_purged_tx(&mut tx, &check.repository)
        .await
        .map_err(internal)?
    {
        return Ok(0);
    }
    let marked = svc
        .store
        .mark_merged_tx(
            &mut tx,
            &check.repository,
            &check.target_branch,
            &head_revisions,
            merged_by_id.as_deref(),
            &merged_by_handle,
        )
        .await
        .map_err(internal)?;
    let ids: Vec<String> = marked.iter().map(|merge_request| merge_request.id.clone()).collect();
    svc.store.queue_rule_deletes_tx(&mut tx, &ids).await.map_err(internal)?;
    for merge_request in &marked {
        let event = reviewevents::Merged {
            merge_request_id: merge_request.id.clone(),
            repository: merge_request.repository.clone(),
            number: merge_request.number,
            title: merge_request.title.clone(),
            description: merge_request.description.clone(),
            author_id: merge_request.author_id.clone(),
            source_branch: merge_request.source_branch.clone(),
            target_branch: merge_request.target_branch.clone(),
            source_head: merge_request.source_head.clone(),
            target_head: head.to_string(),
            merged_by_id: merged_by_id.clone(),
            merged_by_handle: merged_by_handle.clone(),
            into_default_branch,
            merge_revision: merge_request.merge_revision.clone(),
        };
        webhook_source::emit(&svc.bus, &mut tx, &reviewevents::MERGED, &event)
            .await
            .map_err(internal)?;
    }
    tx.commit().await.map_err(internal)?;
    Ok(marked.len())
}

/// Whether the check's target is its repository's default branch, read from lorehub's
/// `default_branch`. A failed, timed-out or empty read is false: the merge is marked all the same and
/// closes no tracker item, rather than waiting on lorehub.
async fn is_default_branch(svc: &Service, check: &MergeCheck) -> bool {
    let asked = svc.revisions().default_branch(check.repository.clone());
    match tokio::time::timeout(CALL_TIMEOUT, asked).await {
        Ok(Ok(default)) => default.is_some_and(|default| default.branch == check.target_branch),
        Ok(Err(e)) => {
            tracing::warn!(repository = %check.repository, error = %e.msg, "review: the default branch read failed; the merge is not into the default branch");
            false
        }
        Err(_) => {
            tracing::warn!(repository = %check.repository, "review: the default branch read timed out; the merge is not into the default branch");
            false
        }
    }
}

/// The handle of `pusher`, empty when the directory does not know them or cannot answer: a merge
/// is marked without the handle rather than waiting on accounts.
async fn pusher_handle(svc: &Service, pusher: &str) -> String {
    let asked = svc.directory().users_by_id(vec![pusher.to_string()]);
    match tokio::time::timeout(CALL_TIMEOUT, asked).await {
        Ok(Ok(summaries)) => summaries
            .into_iter()
            .find(|s| s.user_id.eq_ignore_ascii_case(pusher))
            .map(|s| s.handle)
            .unwrap_or_default(),
        Ok(Err(e)) => {
            tracing::warn!(%pusher, error = %e.msg, "review: the pusher's handle lookup failed; merged-by keeps only the id");
            String::new()
        }
        Err(_) => {
            tracing::warn!(%pusher, "review: the pusher's handle lookup timed out; merged-by keeps only the id");
            String::new()
        }
    }
}

/// A worker's `/readyz` state: red only once its loop died while the module was running.
#[derive(Clone)]
pub(crate) struct Liveness {
    worker: &'static str,
    dead: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
}

impl Liveness {
    /// `worker` names the loop in the check's answer and in the log.
    pub(crate) fn new(worker: &'static str) -> Self {
        Liveness {
            worker,
            dead: Arc::default(),
            stopping: Arc::default(),
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(format!("review {} loop task died", self.worker));
        }
        Ok(())
    }

    pub(crate) fn set_stopping(&self) {
        self.stopping.store(true, Ordering::SeqCst);
    }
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
            tracing::error!(error = %e.msg, "review merge-check pass failed");
        }
        if let Err(e) = crate::auto_open::run_pass(&svc, &stop).await {
            tracing::error!(error = %e.msg, "review draft auto-open pass failed");
        }
        if let Err(e) = crate::source_checks::run_pass(&svc, &stop).await {
            tracing::error!(error = %e.msg, "review source-check pass failed");
        }
        if let Err(e) = crate::branch_deletes::run_pass(&svc, &stop).await {
            tracing::error!(error = %e.msg, "review branch-deletion pass failed");
        }
    }
}

pub(crate) fn spawn(svc: Arc<Service>, liveness: Liveness, stop: watch::Receiver<bool>) -> JoinHandle<()> {
    supervise(run_loop(svc, stop), liveness)
}

/// Runs `work` on its own task; a panic, or an exit while the module is not stopping, marks
/// `liveness` dead.
pub(crate) fn supervise<F>(work: F, liveness: Liveness) -> JoinHandle<()>
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    tokio::spawn(async move {
        let result = AssertUnwindSafe(work).catch_unwind().await;
        if !liveness.stopping.load(Ordering::SeqCst) {
            if result.is_err() {
                tracing::error!(
                    worker = liveness.worker,
                    "review worker loop panicked while the module was running"
                );
            } else {
                tracing::error!(
                    worker = liveness.worker,
                    "review worker loop exited while the module was running"
                );
            }
            liveness.dead.store(true, Ordering::SeqCst);
        }
    })
}

/// Signals the loops and awaits them for `STOP_GRACE` in all, then aborts what still runs; a check in flight keeps its
/// claim and is due again when its lease ends.
pub(crate) async fn stop_tasks(stop_tx: Option<watch::Sender<bool>>, tasks: Vec<JoinHandle<()>>) {
    if let Some(tx) = stop_tx {
        let _ = tx.send(true);
    }
    let deadline = tokio::time::Instant::now() + STOP_GRACE;
    for mut task in tasks {
        match tokio::time::timeout_at(deadline, &mut task).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!(error = %e, "review worker loop task terminated abnormally"),
            Err(_) => {
                tracing::error!("review worker loop did not stop within the grace; aborting it");
                task.abort();
                if let Err(e) = task.await {
                    if !e.is_cancelled() {
                        tracing::error!(error = %e, "review aborted worker loop terminated abnormally");
                    }
                }
            }
        }
    }
}
