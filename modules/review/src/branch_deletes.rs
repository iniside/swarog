//! Deleting the source branch of a merged merge request, for a user (`delete_source_branches`) or for the
//! repository's rule (`review.branch_cleanup`), through `lorehubapi::Revisions::archive_branch`. lorehub checks the
//! branch and its head; review checks who asks and that no open merge request uses the branch. No
//! transaction is open while lorehub is asked.
//!
//! Every deletion is a `review.branch_deletes` row before lorehub is asked: a user's is written by the op,
//! the rule's by the merge in its own transaction. The row goes with the timeline row that names the
//! outcome, so an answer that was lost, or a process that stopped after the call, leaves a row the
//! merge-check worker's loop takes when its lease ends. For a user it never deletes: it reads whether
//! the branch is gone and names the user if so. For the rule it asks again, which is safe.
//!
//! lorehub's `Archived` proves no author: two calls at once can both get it. The first to settle writes the one
//! timeline row and takes the other's row with it. A branch found gone after an answer was lost may have been deleted by
//! anybody, so its timeline row only says who asked ([`TIMELINE_BRANCH_DELETION_ASKED`]).
//!
//! The rule leaves the branch of a merge request that brought nothing: an empty new branch counts as merged as
//! soon as its target moves on, and somebody is about to work on it. The worker asks before it deletes, since the
//! merge itself waits for no such read.

use std::collections::{BTreeSet, HashMap};
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use lorehubapi::{ArchiveOutcome, ArchiveRefusal, READ_ACTION, WRITE_ACTION};
use opsapi::{Error, Status};
use reviewapi::*;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::checks::{check_lore_id, merge_request_id, NO_REPOSITORY};
use crate::internal;
use crate::merge_checks::{backoff, bounded, LEASE, MAX_AGE, ROWS_PER_PASS};
use crate::service::Service;
use crate::service_helpers::Reader;
use crate::source_checks::{see_branch, Seen};
use crate::store_branch_deletes::BranchDelete;
use crate::store_source_checks::CheckFor;

/// How long one call keeps asking lorehub, under the 10 s the portal waits for an answer.
const DELETE_BUDGET: Duration = Duration::from_secs(8);
/// Deletions, and authz questions, of one call in flight at once.
const AT_ONCE: usize = 8;

/// The `stop_at` of a walk to a repository's first revision.
const FIRST_REVISION: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// A branch lorehub answered gone; `head` is what it was archived at, when known.
struct Gone {
    name: String,
    head: Option<String>,
}

/// Whom the timeline names for a branch that is gone.
#[derive(Clone, Copy, PartialEq)]
enum Credit {
    /// lorehub archived it for this row, just now.
    Archived,
    /// It is gone, and lorehub was asked for this row before, without an answer.
    Asked,
    /// It was gone before this row asked: the oldest other row whose answer was lost asked, or nobody.
    Other,
}

/// Why a branch stays, as the `DELETION_` constants say it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Refusal {
    result: &'static str,
    head: String,
    in_use_by: i64,
}

impl Refusal {
    fn of(result: &'static str) -> Refusal {
        Refusal {
            result,
            ..Refusal::default()
        }
    }

    fn in_use(number: i64) -> Refusal {
        Refusal {
            in_use_by: number,
            ..Refusal::of(DELETION_IN_USE)
        }
    }

    /// The `detail` of [`TIMELINE_BRANCH_KEPT`].
    fn detail(&self) -> String {
        match self.result {
            DELETION_IN_USE => format!("{} {}", self.result, self.in_use_by),
            DELETION_HEAD_MOVED if !self.head.is_empty() => format!("{} {}", self.result, self.head),
            result => result.to_string(),
        }
    }
}

impl From<ArchiveRefusal> for Refusal {
    fn from(refusal: ArchiveRefusal) -> Refusal {
        match refusal {
            ArchiveRefusal::UnknownBranch => Refusal::of(DELETION_UNKNOWN_BRANCH),
            ArchiveRefusal::DefaultBranch => Refusal::of(DELETION_DEFAULT_BRANCH),
            ArchiveRefusal::NoHead => Refusal::of(DELETION_HEAD_MOVED),
            ArchiveRefusal::HeadMoved { head } => Refusal {
                head,
                ..Refusal::of(DELETION_HEAD_MOVED)
            },
            ArchiveRefusal::Locked => Refusal::of(DELETION_LOCKED),
            ArchiveRefusal::Protected => Refusal::of(DELETION_PROTECTED),
            ArchiveRefusal::NotSetUp => Refusal::of(DELETION_NOT_SET_UP),
            ArchiveRefusal::ByServer => Refusal::of(DELETION_REFUSED),
        }
    }
}

fn answer(id: &str, refusal: Refusal) -> SourceBranchDeletion {
    SourceBranchDeletion {
        merge_request_id: id.to_string(),
        result: refusal.result.to_string(),
        branch_name: String::new(),
        head: refusal.head,
        in_use_by: refusal.in_use_by,
    }
}

fn answer_gone(id: &str, result: &str, gone: Gone) -> SourceBranchDeletion {
    SourceBranchDeletion {
        merge_request_id: id.to_string(),
        result: result.to_string(),
        branch_name: gone.name,
        head: gone.head.unwrap_or_default(),
        in_use_by: 0,
    }
}

impl Service {
    pub(crate) async fn delete_sources(
        &self,
        caller: &str,
        merge_request_ids: &[String],
    ) -> Result<Vec<SourceBranchDeletion>, Error> {
        if merge_request_ids.len() > MAX_BRANCH_DELETIONS {
            return Err(Error::invalid(format!("at most {MAX_BRANCH_DELETIONS} merge requests")));
        }
        // An id that is none of ours is `None`: it answers for itself, like one the caller cannot read.
        let mut ids: Vec<Option<String>> = Vec::with_capacity(merge_request_ids.len());
        for id in merge_request_ids {
            match merge_request_id(id) {
                Ok(id) => ids.push(Some(id)),
                Err(e) if e.status == Status::NotFound => ids.push(None),
                Err(e) => return Err(e),
            }
        }
        let known: Vec<String> = ids.iter().flatten().cloned().collect();
        if known.iter().collect::<BTreeSet<_>>().len() != known.len() {
            return Err(Error::invalid("a merge request is named twice"));
        }
        if known.is_empty() {
            return Ok(merge_request_ids
                .iter()
                .map(|id| answer(id, Refusal::of(DELETION_NOT_FOUND)))
                .collect());
        }
        let found: HashMap<String, MergeRequest> = self
            .store
            .merge_requests(&known)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|merge_request| (merge_request.id.clone(), merge_request))
            .collect();
        let repositories: BTreeSet<&str> = found.values().map(|m| m.repository.as_str()).collect();
        let asked: Vec<_> = repositories
            .iter()
            .map(|repository| self.held_actions(caller, repository))
            .collect();
        let held: Vec<Vec<String>> = futures::stream::iter(asked).buffered(AT_ONCE).try_collect().await?;
        let held: HashMap<&str, Vec<String>> = repositories.into_iter().zip(held).collect();
        let handle = self.handle_of(caller).await?;

        let until = Instant::now() + DELETE_BUDGET;
        let deletions: Vec<_> = merge_request_ids
            .iter()
            .zip(&ids)
            .map(|(given, id)| {
                let merge_request = id.as_ref().and_then(|id| found.get(id));
                let refused = match merge_request {
                    None => Some(DELETION_NOT_FOUND),
                    Some(m) => {
                        let holds = |action: &str| held[m.repository.as_str()].iter().any(|h| h == action);
                        if !holds(READ_ACTION) {
                            Some(DELETION_NOT_FOUND)
                        } else if !holds(WRITE_ACTION) {
                            Some(DELETION_FORBIDDEN)
                        } else if m.state != STATE_MERGED {
                            Some(DELETION_NOT_MERGED)
                        } else {
                            None
                        }
                    }
                };
                let handle = handle.as_str();
                async move {
                    match (merge_request, refused) {
                        (Some(merge_request), None) => self.delete_one(caller, handle, merge_request, until).await,
                        (_, refused) => answer(given, Refusal::of(refused.unwrap_or(DELETION_NOT_FOUND))),
                    }
                }
            })
            .collect();
        Ok(futures::stream::iter(deletions).buffered(AT_ONCE).collect().await)
    }

    /// Deletes the source branch of the merged `merge_request` for `caller`, who may write to its repository.
    async fn delete_one(
        &self,
        caller: &str,
        handle: &str,
        merge_request: &MergeRequest,
        until: Instant,
    ) -> SourceBranchDeletion {
        let id = merge_request.id.as_str();
        if Instant::now() >= until {
            return answer(id, Refusal::of(DELETION_NOT_SENT));
        }
        let row = match self.record_delete(caller, handle, merge_request).await {
            Ok(Ok(row)) => row,
            Ok(Err(refusal)) => return answer(id, refusal),
            Err(e) if e.status == Status::NotFound => return answer(id, Refusal::of(DELETION_NOT_FOUND)),
            Err(e) => {
                tracing::error!(merge_request_id = %id, error = %e.msg, "review: a branch deletion was not recorded");
                return answer(id, Refusal::of(DELETION_FAILED));
            }
        };
        let asked = tokio::time::timeout_at(until, self.archive(merge_request)).await;
        let (credit, gone) = match asked {
            Ok(Ok(ArchiveOutcome::Archived { name, head })) => (Credit::Archived, Gone { name, head }),
            Ok(Ok(ArchiveOutcome::AlreadyArchived { name, head })) => (Credit::Other, Gone { name, head }),
            Ok(Ok(ArchiveOutcome::Refused(refusal))) => {
                self.forget_delete(&row).await;
                return answer(id, refusal.into());
            }
            Ok(Err(e)) if matches!(e.status, Status::Invalid | Status::Internal) => {
                tracing::error!(merge_request_id = %id, error = %e.msg, "review: lorehub could not delete a branch");
                self.forget_delete(&row).await;
                return answer(id, Refusal::of(DELETION_FAILED));
            }
            // The row stays: the worker finds out what became of the branch.
            Ok(Err(e)) => {
                tracing::warn!(merge_request_id = %id, error = %e.msg, "review: no answer to a branch deletion");
                return answer(id, Refusal::of(DELETION_UNKNOWN));
            }
            Err(_) => return answer(id, Refusal::of(DELETION_UNKNOWN)),
        };
        if let Err(e) = self.settle_gone(&row, merge_request, &gone, credit).await {
            // The branch is gone whatever happens here; the row stays, so the worker writes the timeline.
            tracing::error!(merge_request_id = %id, error = %e, "review: a branch deletion was not written down");
        }
        let result = match credit {
            Credit::Archived => DELETION_DELETED,
            Credit::Asked | Credit::Other => DELETION_ALREADY_DELETED,
        };
        answer_gone(id, result, gone)
    }

    /// The user's row, committed before lorehub is asked, unless an open merge request uses the branch.
    async fn record_delete(
        &self,
        caller: &str,
        handle: &str,
        merge_request: &MergeRequest,
    ) -> Result<Result<BranchDelete, Refusal>, Error> {
        let mut tx = self.begin_in(merge_request, STATE_MERGED, Some(caller), &[]).await?;
        let using = self
            .store
            .open_request_using(
                &mut *tx,
                &merge_request.repository,
                &merge_request.source_branch,
                &merge_request.id,
            )
            .await
            .map_err(internal)?;
        if let Some(number) = using {
            return Ok(Err(Refusal::in_use(number)));
        }
        let row = self
            .store
            .insert_branch_delete_tx(&mut tx, merge_request, caller, handle, LEASE)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Ok(row))
    }

    async fn forget_delete(&self, row: &BranchDelete) {
        if let Err(e) = self.store.drop_branch_delete(&self.store.pool, row).await {
            tracing::error!(merge_request_id = %row.merge_request_id, error = %e, "review: a refused branch deletion stays queued");
        }
    }

    async fn archive(&self, merge_request: &MergeRequest) -> Result<ArchiveOutcome, Error> {
        self.revisions()
            .archive_branch(
                merge_request.repository.clone(),
                merge_request.source_branch.clone(),
                merge_request.source_head.clone(),
            )
            .await
    }

    /// Writes that the branch of `row`'s merge request is gone and ends every row that may have deleted it, in
    /// one transaction; `credit` tells whom the timeline names. A deletion lorehub just did is always written: an
    /// earlier one the timeline shows was undone, whether or not that was checked yet. False, writing nothing,
    /// once `row` was settled or claimed by another.
    async fn settle_gone(
        &self,
        row: &BranchDelete,
        merge_request: &MergeRequest,
        gone: &Gone,
        credit: Credit,
    ) -> Result<bool, sqlx::Error> {
        let store = &self.store;
        let (repository, branch) = (&merge_request.repository, &merge_request.source_branch);
        let mut tx = store.pool.begin().await?;
        // The users' locks come before the repository's.
        let users = store.delete_requesters_tx(&mut tx, &merge_request.id).await?;
        let locked: Vec<&str> = users.iter().map(String::as_str).collect();
        let purged = store.lock_users_tx(&mut tx, &locked).await?;
        store.lock_repository_tx(&mut tx, repository).await?;
        if store.repository_purged_tx(&mut tx, repository).await? {
            return Ok(false);
        }
        let taken = store.take_branch_deletes_tx(&mut tx, &merge_request.id, &users).await?;
        let is_mine = |other: &&BranchDelete| other.id == row.id && other.claim == row.claim;
        if !taken.iter().any(|other| is_mine(&other)) {
            return Ok(false);
        }
        let credited = taken.iter().find(|other| is_mine(other) == (credit != Credit::Other));
        if let Some(credited) = credited {
            let archived = credit == Credit::Archived;
            if archived || !store.shown_deleted_tx(&mut tx, &merge_request.id).await? {
                let by = credited
                    .requested_by
                    .as_deref()
                    .filter(|by| !purged.iter().any(|p| p == by));
                let kind = match (archived, credited.by_rule) {
                    (true, true) => TIMELINE_BRANCH_DELETED_BY_RULE,
                    (true, false) => TIMELINE_BRANCH_DELETED,
                    (false, true) => TIMELINE_BRANCH_DELETION_ASKED_BY_RULE,
                    (false, false) => TIMELINE_BRANCH_DELETION_ASKED,
                };
                let handle = by.map_or("", |_| credited.requested_handle.as_str());
                store
                    .insert_timeline_tx(
                        &mut tx,
                        &merge_request.id,
                        kind,
                        by,
                        handle,
                        gone.head.as_deref().unwrap_or_default(),
                    )
                    .await?;
            }
        }
        // The check corrects the mark should the branch be back already.
        store.mark_deleted_tx(&mut tx, repository, branch, &gone.name).await?;
        store
            .queue_source_check_tx(&mut tx, repository, branch, &gone.name, CheckFor::Existence)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Ends the rule's `row` with the reason it gave up.
    async fn settle_kept(&self, row: &BranchDelete, reason: &str) -> Result<Outcome, sqlx::Error> {
        let mut tx = self.store.pool.begin().await?;
        self.store.lock_repository_tx(&mut tx, &row.repository).await?;
        if !self.store.drop_branch_delete(&mut *tx, row).await? {
            return Ok(Outcome::Lost);
        }
        if self.store.repository_purged_tx(&mut tx, &row.repository).await? {
            tx.commit().await?;
            return Ok(Outcome::Dropped);
        }
        self.store
            .insert_timeline_tx(&mut tx, &row.merge_request_id, TIMELINE_BRANCH_KEPT, None, "", reason)
            .await?;
        tx.commit().await?;
        Ok(Outcome::Kept)
    }

    pub(crate) async fn merged_sources_as(
        &self,
        reader: Reader<'_>,
        repository: &str,
        branches: &[String],
    ) -> Result<Vec<MergedSource>, Error> {
        check_lore_id("repository", repository)?;
        if branches.len() > MAX_MERGED_SOURCES {
            return Err(Error::invalid(format!("at most {MAX_MERGED_SOURCES} branches")));
        }
        branches
            .iter()
            .try_for_each(|branch| check_lore_id("a branch", branch))?;
        if !self.reader_may_read(reader, repository).await? {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        self.store
            .merged_by_source(repository, branches)
            .await
            .map_err(internal)
    }
}

/// What one claimed deletion came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The branch is gone and the timeline says so; the row is gone.
    Deleted,
    /// The rule gave up, with the reason in the timeline; the row is gone.
    Kept,
    /// Nothing to do: the rule is off, the repository or the request is gone, or a user's deletion did not
    /// happen. The row is gone.
    Dropped,
    /// lorehub did not answer; the row is due again after a backoff.
    Retry,
    /// Another claim took the row; this worker wrote nothing.
    Lost,
}

/// Runs due deletions until none is due, `ROWS_PER_PASS` ran or `stop` is set; answers each one's repository
/// and outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let claimed = svc.store.claim_branch_delete(LEASE, MAX_AGE).await;
        let Some(row) = claimed.map_err(internal)? else {
            break;
        };
        let outcome = run_one(svc, &row).await?;
        outcomes.push((row.repository, outcome));
    }
    Ok(outcomes)
}

async fn run_one(svc: &Service, row: &BranchDelete) -> Result<Outcome, Error> {
    let Some(merge_request) = svc.store.merge_request(&row.merge_request_id).await.map_err(internal)? else {
        return dropped(svc, row).await;
    };
    let mut conn = svc.store.pool.acquire().await.map_err(internal)?;
    let purged = svc.store.repository_purged_tx(&mut conn, &row.repository).await;
    drop(conn);
    if purged.map_err(internal)? {
        return dropped(svc, row).await;
    }
    if !row.by_rule {
        return follow_up(svc, row, &merge_request, None).await;
    }
    if !svc
        .store
        .rules(&row.repository)
        .await
        .map_err(internal)?
        .branch_cleanup
        .enabled
    {
        return follow_up(svc, row, &merge_request, None).await;
    }
    match brought_nothing(svc, &merge_request).await {
        Ok(None) => {}
        Ok(Some(kept)) => return follow_up(svc, row, &merge_request, Some(Refusal::of(kept))).await,
        Err(e) => return away(svc, row, e).await,
    }
    // Nothing slow comes between this and the archive.
    match may_ask(svc, row, &merge_request).await.map_err(internal)? {
        MayAsk::Yes => {}
        MayAsk::No(refusal) => return follow_up(svc, row, &merge_request, refusal).await,
        MayAsk::Lost => return Ok(Outcome::Lost),
    }
    match bounded("lorehub: archive_branch", svc.archive(&merge_request)).await {
        Ok(ArchiveOutcome::Archived { name, head }) => {
            gone(svc, row, &merge_request, Gone { name, head }, Credit::Archived).await
        }
        Ok(ArchiveOutcome::AlreadyArchived { name, head }) => {
            let credit = if row.asked { Credit::Asked } else { Credit::Other };
            gone(svc, row, &merge_request, Gone { name, head }, credit).await
        }
        Ok(ArchiveOutcome::Refused(refusal)) => kept(svc, row, &Refusal::from(refusal).detail()).await,
        Err(e) if e.status == Status::Invalid => kept(svc, row, DELETION_FAILED).await,
        Err(e) => away(svc, row, e).await,
    }
}

/// Whether the rule may ask lorehub now.
enum MayAsk {
    Yes,
    /// Not any more: the reason for the timeline, none when the rule is off or the repository is purged.
    No(Option<Refusal>),
    /// Another claim took the row.
    Lost,
}

/// Reads the rule and the other open requests under the repository's lock, which opening a request takes too, and
/// records on the row that lorehub is asked.
async fn may_ask(svc: &Service, row: &BranchDelete, merge_request: &MergeRequest) -> Result<MayAsk, sqlx::Error> {
    let (store, repository) = (&svc.store, &row.repository);
    let mut tx = store.pool.begin().await?;
    store.lock_repository_tx(&mut tx, repository).await?;
    let purged = store.repository_purged_tx(&mut tx, repository).await?;
    if purged || !store.rules_tx(&mut tx, repository).await?.branch_cleanup.enabled {
        return Ok(MayAsk::No(None));
    }
    let using = store
        .open_request_using(&mut *tx, repository, &merge_request.source_branch, &merge_request.id)
        .await?;
    if let Some(number) = using {
        return Ok(MayAsk::No(Some(Refusal::in_use(number))));
    }
    if !store.mark_asked_tx(&mut tx, row, LEASE).await? {
        return Ok(MayAsk::Lost);
    }
    tx.commit().await?;
    Ok(MayAsk::Yes)
}

/// Why the rule leaves the branch of `merge_request`: its source head was in the target's history already when it was
/// opened (`base_head`), or that cannot be read; `None` when the request brought something. An error is worth
/// asking again.
async fn brought_nothing(svc: &Service, merge_request: &MergeRequest) -> Result<Option<&'static str>, Error> {
    let asked = svc.revisions().merged_heads(
        merge_request.repository.clone(),
        merge_request.base_head.clone(),
        FIRST_REVISION.to_string(),
        vec![merge_request.source_head.clone()],
    );
    match bounded("lorehub: merged_heads", asked).await {
        Ok(held) if !held.merged.is_empty() => Ok(Some(KEPT_NOTHING_MERGED)),
        Ok(held) if held.truncated => Ok(Some(KEPT_HISTORY_UNREAD)),
        Ok(_) => Ok(None),
        Err(e) if matches!(e.status, Status::Invalid | Status::Internal) => {
            tracing::warn!(merge_request_id = %merge_request.id, error = %e.msg,
                "review: the history a merge request was opened on does not read; the rule leaves its branch");
            Ok(Some(KEPT_HISTORY_UNREAD))
        }
        Err(e) => Err(e),
    }
}

/// Ends a row that is not to ask for a deletion (again). One lorehub was asked for before first learns what became
/// of the branch, and is credited when it is gone. Else `refusal` goes to the timeline, and without one the row
/// just ends.
async fn follow_up(
    svc: &Service,
    row: &BranchDelete,
    merge_request: &MergeRequest,
    refusal: Option<Refusal>,
) -> Result<Outcome, Error> {
    if row.asked {
        match see_branch(svc, &row.repository, &merge_request.source_branch).await {
            Ok(Seen::Gone) => {
                let found = Gone {
                    name: String::new(),
                    head: None,
                };
                return gone(svc, row, merge_request, found, Credit::Asked).await;
            }
            Ok(Seen::There(_)) => {}
            Err(e) if e.status == Status::Invalid => {}
            Err(e) => return away(svc, row, e).await,
        }
    }
    match refusal {
        Some(refusal) => kept(svc, row, &refusal.detail()).await,
        None => dropped(svc, row).await,
    }
}

async fn gone(
    svc: &Service,
    row: &BranchDelete,
    merge_request: &MergeRequest,
    gone: Gone,
    credit: Credit,
) -> Result<Outcome, Error> {
    let settled = svc.settle_gone(row, merge_request, &gone, credit).await;
    Ok(if settled.map_err(internal)? {
        Outcome::Deleted
    } else {
        Outcome::Lost
    })
}

async fn kept(svc: &Service, row: &BranchDelete, reason: &str) -> Result<Outcome, Error> {
    svc.settle_kept(row, reason).await.map_err(internal)
}

async fn dropped(svc: &Service, row: &BranchDelete) -> Result<Outcome, Error> {
    let dropped = svc.store.drop_branch_delete(&svc.store.pool, row).await;
    Ok(if dropped.map_err(internal)? {
        Outcome::Dropped
    } else {
        Outcome::Lost
    })
}

/// lorehub gave no answer: asks again after a backoff, and gives up on a row [`MAX_AGE`] old.
async fn away(svc: &Service, row: &BranchDelete, e: Error) -> Result<Outcome, Error> {
    if row.stale {
        tracing::warn!(repository = %row.repository, merge_request_id = %row.merge_request_id, attempts = row.attempts,
            error = %e.msg, "review: a branch deletion unresolved for 7 days was given up");
        return if row.by_rule {
            kept(svc, row, KEPT_UNAVAILABLE).await
        } else {
            dropped(svc, row).await
        };
    }
    let delay = backoff(row.attempts);
    tracing::warn!(repository = %row.repository, merge_request_id = %row.merge_request_id, attempts = row.attempts,
        retry_in_secs = delay.as_secs(), error = %e.msg, "review: a branch deletion failed at lorehub");
    let delayed = svc.store.delay_branch_delete(row, delay).await;
    Ok(if delayed.map_err(internal)? {
        Outcome::Retry
    } else {
        Outcome::Lost
    })
}
