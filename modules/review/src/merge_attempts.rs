//! A merge a person asked for, from the moment it is decided until it is known what became of its push. An
//! attempt is a `review.merge_attempts` row committed before the push: a request has at most one open, which
//! also keeps it from being closed. Whoever pushes settles it by lorehub's answer ([`Service::settle_answer`]);
//! one that is still open is settled by the worker loop in `merge_checks`, which has no token, pushes nothing and
//! reads the target's history. Every way ends in `merged` or in one guarded update of an open row, and what it
//! rests on stays true, so two that settle one attempt at once do no harm.
//!
//! The proof is the pushed revision itself in the target's history, for a squash too, whose source head is never
//! there: loreserver stores a revision numbered as `loreclient` checks it under the signature that was pushed. The
//! proof that it never lands is a head other than the one it was built on whose whole history lacks it. An attempt
//! closed with neither keeps `sent`: the worker goes on watching it, and no merge of the request is pushed onto
//! another head before that is settled ([`Service::record_if_landed`]).

use std::collections::BTreeSet;
use std::time::Duration;

use futures::{StreamExt, TryStreamExt};
use lorehubapi::{MergeLock, PushOutcome, PushRefusal, MERGE_PUSH_SETTLED_SECS};
use opsapi::{Error, Status};
use reviewapi::{MergeRequest, REFUSED_TARGET_MOVED};
use sqlx::PgConnection;
use tokio::sync::watch;

use crate::checks::{EARLIER_MERGE_UNKNOWN, MERGE_RUNNING};
use crate::internal;
use crate::merge_checks::{backoff, bounded, no_branch_head, LEASE, ROWS_PER_PASS};
use crate::merge_refusals::{of_locks, of_push, Details};
use crate::merged::{Found, Merger, Target};
use crate::service::Service;
use crate::store_merge_attempts::{is_second_open_attempt, Attempt};

/// How long after an attempt is written its push may still start: the most lorehub counts of
/// `PushMerge::start_by`.
pub(crate) const START_WITHIN: Duration = Duration::from_secs(30);

/// How long after the push's start deadline an attempt is closed when the target has not moved.
pub(crate) const LANDS_WITHIN: Duration = Duration::from_secs(5 * 60);

// lorehub's clock may put the start up to `START_WITHIN` later than the database's does.
const _: () = assert!(LANDS_WITHIN.as_secs() > MERGE_PUSH_SETTLED_SECS + START_WITHIN.as_secs());

/// When the worker first looks at an attempt, and how often while its push may still land.
pub(crate) const LOOK_EVERY: Duration = Duration::from_secs(10);

/// How often the worker looks at a closed attempt that is not proven dead.
pub(crate) const WATCH_EVERY: Duration = Duration::from_secs(10 * 60);

/// A walk down to a branch's first revision.
const FIRST_REVISION: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// How long the handles of the lock holders in a merge's way are waited for.
const HANDLES_WITHIN: Duration = Duration::from_secs(1);

/// How many histories are asked for at once.
const HISTORIES_AT_ONCE: usize = 4;

/// Why an attempt was closed (`merge_attempts.reason`).
pub(crate) const TARGET_MOVED: &str = REFUSED_TARGET_MOVED;
pub(crate) const TARGET_GONE: &str = "target_gone";
pub(crate) const TIMED_OUT: &str = "timed_out";
pub(crate) const NOT_SENT: &str = "not_sent";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Merge,
    Squash,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::Merge => "merge",
            Kind::Squash => "squash",
        }
    }
}

/// A built merge about to be pushed.
pub(crate) struct NewAttempt<'a> {
    pub(crate) merge_request: &'a MergeRequest,
    pub(crate) kind: Kind,
    pub(crate) source_head: &'a str,
    /// The target head `revision` was built on.
    pub(crate) target_head: &'a str,
    pub(crate) revision: &'a str,
    pub(crate) person: &'a str,
    pub(crate) person_handle: &'a str,
}

/// Where an attempt stands.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    /// It landed and the request is recorded as merged.
    Merged,
    /// It did not land and never will, for this reason.
    Closed(String),
    /// Its push may have landed or still land; the worker settles it.
    Running,
    /// The request or its repository is gone.
    Gone,
}

/// What one claimed attempt came to.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Settled(Settled),
    /// lorehub did not say what the history holds; the attempt is due again after a backoff.
    Retry,
}

/// What the target branch says about an attempt.
enum Seen {
    /// Its history from `head` holds the revision.
    Landed { head: String },
    /// The head is not the one the revision was built on and the history does not hold it: it never lands.
    Moved,
    /// The head is still the one it was built on.
    Unmoved,
    /// The branch is deleted or has no revision.
    TargetGone,
}

/// What a history says about one revision.
pub(crate) enum Held {
    /// This revision on the first-parent line brought it.
    By(String),
    No,
    /// The walk ended before it met the revision or the end.
    CutShort,
}

impl Service {
    /// Writes the attempt of a push that is to follow its commit. The transaction holds the lock of the person
    /// and of the open request's row ([`Service::begin_write`]) and has read the gate. While another attempt is open
    /// it is Conflict [`MERGE_RUNNING`].
    pub(crate) async fn open_attempt_tx(
        &self,
        conn: &mut PgConnection,
        new: &NewAttempt<'_>,
    ) -> Result<Attempt, Error> {
        let inserted = self
            .store
            .insert_attempt_tx(conn, new, LANDS_WITHIN, START_WITHIN, LOOK_EVERY)
            .await;
        inserted.map_err(|e| {
            if is_second_open_attempt(&e) {
                Error::conflict(MERGE_RUNNING)
            } else {
                internal(e)
            }
        })
    }

    /// Settles `attempt` by lorehub's answer to its push. Without a clear one it reads the target's history
    /// first, and leaves the attempt to the worker when that does not decide it.
    pub(crate) async fn settle_answer(
        &self,
        attempt: &Attempt,
        answer: Result<PushOutcome, Error>,
    ) -> Result<Settled, Error> {
        let refusal = match answer {
            Ok(PushOutcome::Landed { .. }) => {
                return self.record(attempt, &attempt.revision, &attempt.revision).await;
            }
            Ok(PushOutcome::LandedAs { revision, .. }) => {
                tracing::error!(merge_request_id = %attempt.merge_request_id, pushed = %attempt.revision, landed = %revision,
                    "review: loreserver holds a merge as another revision than the one pushed");
                return self.record(attempt, &revision, &revision).await;
            }
            Ok(PushOutcome::NotSent(refusal)) => {
                self.note_locks(attempt, &refusal).await;
                return self.close(attempt, of_push(&refusal), false).await;
            }
            Err(e) if matches!(e.status, Status::Invalid | Status::NotFound) => {
                tracing::error!(merge_request_id = %attempt.merge_request_id, error = %e.msg,
                    "review: lorehub did not take a merge to push");
                return self.close(attempt, NOT_SENT, false).await;
            }
            Ok(PushOutcome::Refused(refusal)) => {
                self.note_locks(attempt, &refusal).await;
                Some(refusal)
            }
            Ok(PushOutcome::Unanswered) => None,
            Err(e) => {
                tracing::warn!(merge_request_id = %attempt.merge_request_id, error = %e.msg,
                    "review: a merge was pushed without an answer from lorehub");
                None
            }
        };
        let reason = refusal.as_ref().map(of_push);
        match self.look(attempt).await {
            Ok(Seen::Landed { head }) => return self.record(attempt, &attempt.revision, &head).await,
            Ok(Seen::Moved) => return self.close(attempt, reason.unwrap_or(TARGET_MOVED), false).await,
            Ok(Seen::Unmoved) if refusal == Some(PushRefusal::TargetMoved) => {
                return self.close(attempt, TARGET_MOVED, true).await;
            }
            Ok(Seen::Unmoved | Seen::TargetGone) => {}
            Err(e) => tracing::warn!(merge_request_id = %attempt.merge_request_id, error = %e.msg,
                "review: the history after a merge's push was not read; the worker reads it again"),
        }
        if let Some(reason) = reason {
            self.store.note_refusal(&attempt.id, reason).await.map_err(internal)?;
        }
        Ok(Settled::Running)
    }

    /// Keeps the locks that were in the way with the open `attempt`, their holders by handle where the directory
    /// answers in time. A failure loses only what the person is shown.
    async fn note_locks(&self, attempt: &Attempt, refusal: &PushRefusal) {
        let PushRefusal::Locked { locks, total } = refusal else {
            return;
        };
        let (details, holders) = self.locked(locks, *total).await;
        self.keep_locks(attempt, details, holders).await;
    }

    /// The `locks` in a push's way with the handles of their holders where the directory answers in time, and the
    /// holders' ids.
    pub(crate) async fn locked(&self, locks: &[MergeLock], total: u64) -> (Details, Vec<String>) {
        let mut details = of_locks(locks, total);
        let holders: BTreeSet<String> = details.paths.iter().map(|p| p.owner_id.clone()).collect();
        let holders: Vec<String> = holders.into_iter().filter(|id| !id.is_empty()).collect();
        if !holders.is_empty() {
            let asked = self.directory().users_by_id(holders.clone());
            match tokio::time::timeout(HANDLES_WITHIN, asked).await {
                Ok(Ok(users)) => {
                    for held in &mut details.paths {
                        let holder = users.iter().find(|u| u.user_id.eq_ignore_ascii_case(&held.owner_id));
                        held.owner_handle = holder.map(|u| u.handle.clone()).unwrap_or_default();
                    }
                }
                _ => tracing::warn!("review: the handles of lock holders were not read"),
            }
        }
        (details, holders)
    }

    async fn keep_locks(&self, attempt: &Attempt, mut details: Details, holders: Vec<String>) {
        let noted = async {
            let mut tx = self.store.pool.begin().await?;
            let ids: Vec<&str> = holders.iter().map(String::as_str).collect();
            if !ids.is_empty() {
                let purged = self.store.lock_users_tx(&mut tx, &ids).await?;
                for held in details.paths.iter_mut().filter(|p| purged.contains(&p.owner_id)) {
                    held.owner_id.clear();
                    held.owner_handle.clear();
                }
            }
            self.store.note_refused_paths_tx(&mut tx, &attempt.id, &details).await?;
            tx.commit().await
        };
        if let Err(e) = noted.await {
            tracing::warn!(merge_request_id = %attempt.merge_request_id, error = %e, "review: the locks in a merge's way were not kept");
        }
    }

    /// Before a new merge of the open `merge_request` is built, and again before it is pushed: whether its target's
    /// history already holds the revision of an earlier attempt, recorded as merged then. Nothing may be built or
    /// pushed on true, nor on an error, which leaves it open. An attempt this proves dead is never asked about again.
    /// A source head somebody else merged is found by the build.
    pub(crate) async fn record_if_landed(&self, merge_request: &MergeRequest) -> Result<bool, Error> {
        let (repository, branch) = (&merge_request.repository, &merge_request.target_branch);
        let earlier = self.store.sent_attempts(&merge_request.id, LANDS_WITHIN).await;
        let mut earlier = earlier.map_err(internal)?;
        if earlier.is_empty() {
            return Ok(false);
        }
        let Some(head) = self.head_of(repository, branch).await? else {
            return Ok(false);
        };
        // The head was read after the attempts, so another one is a later one. A revision is no ancestor of the head
        // it was built on, and of two built on one head loreserver takes one.
        earlier.retain(|attempt| attempt.target_head != head);
        let histories = earlier
            .iter()
            .map(|attempt| self.brought_by(repository, &head, &attempt.revision));
        let landed: Vec<Held> = futures::stream::iter(histories.collect::<Vec<_>>())
            .buffered(HISTORIES_AT_ONCE)
            .try_collect()
            .await?;
        if let Some((attempt, _)) = earlier
            .iter()
            .zip(&landed)
            .find(|(_, landed)| matches!(landed, Held::By(_)))
        {
            self.record(attempt, &attempt.revision, &head).await?;
            return Ok(true);
        }
        let mut unknown = false;
        for (attempt, landed) in earlier.iter().zip(&landed) {
            match landed {
                Held::No => self.store.never_lands(&attempt.id).await.map_err(internal)?,
                _ => unknown = true,
            }
        }
        if unknown {
            return Err(Error::conflict(EARLIER_MERGE_UNKNOWN));
        }
        Ok(false)
    }

    /// The head of `branch`, `None` when it is deleted or has no revision.
    pub(crate) async fn head_of(&self, repository: &str, branch: &str) -> Result<Option<String>, Error> {
        let asked = self.revisions().branch_head(repository.to_string(), branch.to_string());
        match bounded("lorehub: branch_head", asked).await {
            Ok(branch) => Ok(Some(branch.head)),
            Err(e) if no_branch_head(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// The revision that brought `revision` into the history of `head`, or `head` when that is not read `within`;
    /// `None` when the history does not hold it.
    pub(crate) async fn brought_or_head(
        &self,
        repository: &str,
        head: &str,
        revision: &str,
        within: Duration,
    ) -> Option<String> {
        match tokio::time::timeout(within, self.brought_by(repository, head, revision)).await {
            Ok(Ok(Held::By(brought))) => Some(brought),
            Ok(Ok(Held::No)) => None,
            Ok(Ok(Held::CutShort) | Err(_)) | Err(_) => Some(head.to_string()),
        }
    }

    /// Whether the history of `head` holds `revision`.
    pub(crate) async fn brought_by(&self, repository: &str, head: &str, revision: &str) -> Result<Held, Error> {
        // Alone and down to the first revision, a candidate is walked for only above its own number.
        let asked = self.revisions().merged_heads(
            repository.to_string(),
            head.to_string(),
            FIRST_REVISION.to_string(),
            vec![revision.to_string()],
        );
        let held = bounded("lorehub: merged_heads", asked).await?;
        if held.merged.iter().any(|merged| merged == revision) {
            let brought = held.matches.into_iter().find(|m| m.source_head == revision);
            let brought = brought.map(|m| m.merge_revision).filter(|r| !r.is_empty());
            return Ok(Held::By(brought.unwrap_or_else(|| head.to_string())));
        }
        Ok(if held.truncated { Held::CutShort } else { Held::No })
    }

    async fn look(&self, attempt: &Attempt) -> Result<Seen, Error> {
        let Some(head) = self.head_of(&attempt.repository, &attempt.target_branch).await? else {
            return Ok(Seen::TargetGone);
        };
        if head == attempt.target_head {
            return Ok(Seen::Unmoved);
        }
        let brought = self.brought_by(&attempt.repository, &head, &attempt.revision).await?;
        match brought {
            Held::By(_) => Ok(Seen::Landed { head }),
            Held::No => Ok(Seen::Moved),
            Held::CutShort => Err(Error::unavailable("lorehub: the history walk was cut short")),
        }
    }

    /// Records that `attempt` landed as `revision`, and its request as merged at the attempt's source head
    /// unless the detection was first.
    async fn record(&self, attempt: &Attempt, revision: &str, target_head: &str) -> Result<Settled, Error> {
        let (repository, branch) = (&attempt.repository, &attempt.target_branch);
        let is_default = self.is_default_branch(repository, branch).await;
        let person = Merger {
            id: attempt.person_id.clone(),
            handle: attempt.person_handle.clone(),
        };
        let Some((mut tx, merger)) = self.begin_record(repository, person).await? else {
            return Ok(Settled::Gone);
        };
        let merged = self.store.merge_attempt_tx(&mut tx, &attempt.id, revision).await;
        if !merged.map_err(internal)? {
            drop(tx);
            return self.standing(attempt).await;
        }
        let target = Target {
            repository,
            branch,
            head: target_head,
            is_default,
        };
        let found = Found {
            merge_request: Some(&attempt.merge_request_id),
            source_head: &attempt.source_head,
            merge_revision: revision,
            landed: true,
        };
        self.record_merged_tx(&mut tx, &target, &[found], &merger).await?;
        tx.commit().await.map_err(internal)?;
        Ok(Settled::Merged)
    }

    /// Closes `attempt`; `unproven` when nothing shows that its push never lands.
    async fn close(&self, attempt: &Attempt, reason: &str, unproven: bool) -> Result<Settled, Error> {
        let closed = self.store.close_attempt(&attempt.id, reason, unproven).await;
        match closed.map_err(internal)? {
            Some(reason) => {
                tracing::info!(merge_request_id = %attempt.merge_request_id, %reason, "review: a merge did not land");
                Ok(Settled::Closed(reason))
            }
            None => self.standing(attempt).await,
        }
    }

    /// Where an attempt somebody else settled stands.
    async fn standing(&self, attempt: &Attempt) -> Result<Settled, Error> {
        let state = self.store.attempt_state(&attempt.id).await.map_err(internal)?;
        Ok(match state {
            None => Settled::Gone,
            Some((state, _)) if state == "merged" => Settled::Merged,
            Some((state, reason)) if state == "closed" => Settled::Closed(reason),
            Some(_) => Settled::Running,
        })
    }
}

/// Looks at the due attempts, open or closed and not proven dead, until none is due, `ROWS_PER_PASS` were looked at or `stop` is set; answers each
/// one's repository and outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let claimed = svc.store.claim_attempt(LANDS_WITHIN, LEASE).await;
        let Some(attempt) = claimed.map_err(internal)? else {
            break;
        };
        let outcome = run_one(svc, &attempt).await?;
        outcomes.push((attempt.repository, outcome));
    }
    Ok(outcomes)
}

async fn run_one(svc: &Service, attempt: &Attempt) -> Result<Outcome, Error> {
    if attempt.closed {
        return watch_closed(svc, attempt).await;
    }
    // `waited_out` was read before the head: a push that landed in time shows in it.
    let settled = match svc.look(attempt).await {
        Ok(Seen::Landed { head }) => svc.record(attempt, &attempt.revision, &head).await?,
        Ok(Seen::Moved) => svc.close(attempt, TARGET_MOVED, false).await?,
        Ok(Seen::Unmoved) if attempt.waited_out => svc.close(attempt, TIMED_OUT, true).await?,
        Ok(Seen::TargetGone) if attempt.waited_out => svc.close(attempt, TARGET_GONE, true).await?,
        Ok(Seen::Unmoved | Seen::TargetGone) => {
            let delayed = svc.store.delay_attempt(&attempt.id, 0, LOOK_EVERY).await;
            delayed.map_err(internal)?;
            Settled::Running
        }
        Err(e) => {
            let failures = attempt.failures.saturating_add(1);
            let delay = backoff(failures);
            tracing::warn!(repository = %attempt.repository, merge_request_id = %attempt.merge_request_id, failures,
                retry_in_secs = delay.as_secs(), error = %e.msg, "review: what became of a merge was not read");
            let delayed = svc.store.delay_attempt(&attempt.id, failures, delay).await;
            delayed.map_err(internal)?;
            return Ok(Outcome::Retry);
        }
    };
    Ok(Outcome::Settled(settled))
}

/// A closed attempt whose push nothing proved dead: it is recorded when it is there after all.
async fn watch_closed(svc: &Service, attempt: &Attempt) -> Result<Outcome, Error> {
    match svc.look(attempt).await {
        Ok(Seen::Landed { head }) => {
            tracing::warn!(repository = %attempt.repository, merge_request_id = %attempt.merge_request_id,
                "review: a merge given up landed after all");
            return Ok(Outcome::Settled(svc.record(attempt, &attempt.revision, &head).await?));
        }
        Ok(Seen::Moved) => svc.store.never_lands(&attempt.id).await.map_err(internal)?,
        Ok(Seen::Unmoved | Seen::TargetGone) => {
            let delayed = svc.store.delay_attempt(&attempt.id, 0, WATCH_EVERY).await;
            delayed.map_err(internal)?;
        }
        Err(e) => {
            tracing::warn!(repository = %attempt.repository, merge_request_id = %attempt.merge_request_id, error = %e.msg,
                "review: what became of a merge given up was not read");
            let failures = attempt.failures.saturating_add(1);
            let delayed = svc.store.delay_attempt(&attempt.id, failures, WATCH_EVERY).await;
            delayed.map_err(internal)?;
            return Ok(Outcome::Retry);
        }
    }
    Ok(Outcome::Settled(svc.standing(attempt).await?))
}
