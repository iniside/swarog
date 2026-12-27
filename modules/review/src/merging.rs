//! `merge_now`: a person merges an open merge request from the portal, with their own repository token. Everything is
//! read, and the merge revision built, while the person waits; nothing is on the target branch yet and whatever
//! fails then leaves nothing behind. The rest, from the gate read once more under the request's lock to the record
//! of the push, runs on a task the module owns ([`Merging`]), since dropping it between the push and its answer
//! would leave a merge nobody recorded. What a stopped process leaves is settled by `merge_attempts`.
//! A squash goes the same way; only the revision lorehub builds is another.
//! The token is in memory for as long as its calls take and nowhere else.
//! [`crate::updating`] shares the rights check, the time limits and the tasks.

use std::future::Future;
use std::sync::Mutex;
use std::time::Duration;

use lorehubapi::{
    BuildMerge, BuildOutcome, BuildRefusal, BuiltMerge, PushMerge, MAX_MERGE_MESSAGE_BYTES, MAX_REPOSITORY_TOKEN_BYTES,
    MERGE_BUILD_SECS, MERGE_PUSH_ANSWER_SECS,
};
use opsapi::Error;
use reviewapi::{
    MergeAnswer, MergeRequest, Reviewer, MAX_MERGE_TOKEN_BYTES, MERGE_KIND_MERGE, MERGE_KIND_SQUASH, MERGE_MERGED,
    MERGE_PENDING, MERGE_REFUSED, STATE_MERGED, STATE_OPEN,
};
use sqlx::PgConnection;
use tokio::sync::oneshot;
use tokio::task::JoinSet;
use tokio::time::Instant;

use crate::checks::{
    check_revision, merge_request_id, AGENT_MAY_NOT_MERGE, MERGE_HEAD_MOVED, MERGE_RUNNING, NOT_OPEN, NOT_WRITER,
    NO_MERGE_REQUEST,
};
use crate::internal;
use crate::merge_attempts::{Kind, NewAttempt, Settled, START_WITHIN, TARGET_MOVED};
use crate::merge_refusals;
use crate::merged::{Found, Merger, Target};
use crate::owner_gate::{OwnersAnswer, Rights};
use crate::rules::{merge_blockers, Lifts};
use crate::service::Service;
use crate::service_helpers::Reader;

/// How long the caller waits for the merge; one that takes longer is answered as running.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(8);

/// How much of it may go by before the merge is built.
pub(crate) const BUILT_WITHIN: Duration = Duration::from_millis(7500);

/// One round of the reads about the caller and the reviewers.
pub(crate) const CHECKS_WITHIN: Duration = Duration::from_millis(1500);

// A build may take all the time lorehub gives it.
const _: () = assert!(BUILT_WITHIN.as_millis() >= CHECKS_WITHIN.as_millis() + (MERGE_BUILD_SECS as u128) * 1000);
const _: () = assert!(MAX_MERGE_TOKEN_BYTES == MAX_REPOSITORY_TOKEN_BYTES);

/// How long the push is waited for: its start, loreserver's answer and room for lorehub's own.
pub(crate) const PUSH_WITHIN: Duration = Duration::from_secs(START_WITHIN.as_secs() + MERGE_PUSH_ANSWER_SECS + 10);

/// Bytes of a branch name in a merge revision's message.
const MAX_NAME_BYTES: usize = 1024;

/// The merges and updates whose push may be under way in this process, held apart from the calls that asked for them.
#[derive(Default)]
pub(crate) struct Merging(Mutex<Running>);

#[derive(Default)]
struct Running {
    stopping: bool,
    tasks: JoinSet<()>,
}

impl Merging {
    /// Runs `merge` to its end whether or not somebody waits; false when the module is stopping.
    pub(crate) fn spawn(&self, merge: impl Future<Output = ()> + Send + 'static) -> bool {
        let mut running = self.0.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(ended) = running.tasks.try_join_next() {
            log_ended(ended);
        }
        if running.stopping {
            return false;
        }
        running.tasks.spawn(merge);
        true
    }

    /// Takes no merge any more and waits up to `grace` for those under way. One that needs longer runs on for as long
    /// as the process does.
    pub(crate) async fn stop(&self, grace: Duration) {
        let mut tasks = {
            let mut running = self.0.lock().unwrap_or_else(|e| e.into_inner());
            running.stopping = true;
            std::mem::take(&mut running.tasks)
        };
        let ended = async {
            while let Some(ended) = tasks.join_next().await {
                log_ended(ended);
            }
        };
        if tokio::time::timeout(grace, ended).await.is_err() {
            tracing::warn!(
                left = tasks.len(),
                "review: stopping with merges under way; the worker settles them"
            );
            tasks.detach_all();
        }
    }
}

fn log_ended(ended: Result<(), tokio::task::JoinError>) {
    if let Err(e) = ended {
        tracing::error!(error = %e, "review: a merge ended abnormally; the worker settles it");
    }
}

/// A person's merge at the source head they saw. No `Debug`: it holds their token.
struct Merge {
    merge_request: MergeRequest,
    kind: Kind,
    person: String,
    person_handle: String,
    token: String,
}

/// Within `CHECKS_WITHIN`, else Unavailable.
async fn in_time<T>(read: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    match tokio::time::timeout(CHECKS_WITHIN, read).await {
        Ok(answer) => answer,
        Err(_) => Err(too_slow()),
    }
}

fn too_slow() -> Error {
    Error::unavailable("preparing the merge took too long and nothing was merged; try again")
}

fn no_squash() -> Error {
    Error::invalid("this server does not squash; merge the request instead")
}

fn target_changed() -> Error {
    Error::conflict("the target branch changed meanwhile; reload the merge request and try again")
}

fn kind_of(kind: &str) -> Result<Kind, Error> {
    match kind {
        MERGE_KIND_MERGE => Ok(Kind::Merge),
        MERGE_KIND_SQUASH => Ok(Kind::Squash),
        _ => Err(Error::invalid("kind must be merge or squash")),
    }
}

pub(crate) fn check_token(token: &str) -> Result<(), Error> {
    if token.is_empty() || token.len() > MAX_MERGE_TOKEN_BYTES {
        return Err(Error::invalid(format!(
            "token must be 1 to {MAX_MERGE_TOKEN_BYTES} bytes"
        )));
    }
    Ok(())
}

/// A branch name as a revision's message holds it: on one line and bounded.
pub(crate) fn in_message(name: &str) -> String {
    let mut name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    while name.len() > MAX_NAME_BYTES {
        name.pop();
    }
    name
}

/// The message of the merge or squash revision. Its last paragraph is ours, so nothing a person wrote stands where
/// the tracker reads trailers from.
fn message(source: &str, merge_request: &MergeRequest, kind: Kind) -> String {
    let source = in_message(source);
    let title = merge_request.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let number = merge_request.number;
    let how = match kind {
        Kind::Merge => "merged",
        Kind::Squash => "squashed",
    };
    format!("Merge {source}: {title} (!{number})\n\nMerge request !{number}, {how} in the portal.")
}

const _: () = assert!(2 * MAX_NAME_BYTES + 128 < MAX_MERGE_MESSAGE_BYTES);
const _: () = assert!(MAX_NAME_BYTES + reviewapi::MAX_TITLE_BYTES + 128 < MAX_MERGE_MESSAGE_BYTES);

fn answered(state: &str) -> MergeAnswer {
    MergeAnswer {
        state: state.to_string(),
        ..MergeAnswer::default()
    }
}

impl Service {
    pub(crate) async fn merge_as(
        &self,
        caller: &str,
        id: &str,
        head: &str,
        kind: &str,
        token: String,
    ) -> Result<MergeAnswer, Error> {
        let started = Instant::now();
        let id = merge_request_id(id)?;
        check_revision(head)?;
        let kind = kind_of(kind)?;
        check_token(&token)?;
        let built = self.build(caller, &id, head, kind, token);
        let (merge, built) = match tokio::time::timeout_at(started + BUILT_WITHIN, built).await {
            Ok(Ok(Prepared::Built(merge, built))) => (merge, built),
            Ok(Ok(Prepared::Done(answer))) => return Ok(answer),
            Ok(Err(e)) => return Err(e),
            Err(_) => return self.not_built_in_time(&id).await,
        };
        let (tell, told) = oneshot::channel();
        let svc = self.clone();
        let running = async move {
            // Nobody listens once the caller was told that it is running.
            let _ = tell.send(svc.push(&merge, &built).await);
        };
        if !self.merging.spawn(running) {
            return Err(Error::unavailable(
                "the server is restarting and nothing was merged; try again",
            ));
        }
        match tokio::time::timeout_at(started + ANSWER_WITHIN, told).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err(Error::unavailable(
                "the merge stopped half way; reload the merge request to see what became of it",
            )),
            Err(_) => Ok(answered(MERGE_PENDING)),
        }
    }

    /// The time ran out before the push. A merge that was there already may have been recorded in it, or be on its way
    /// into the record, so only a merged request has a certain answer.
    async fn not_built_in_time(&self, id: &str) -> Result<MergeAnswer, Error> {
        let merge_request = self.store.merge_request(id).await.map_err(internal)?;
        if merge_request.is_some_and(|merge_request| merge_request.state == STATE_MERGED) {
            return self.merged_answer(id).await;
        }
        Err(Error::unavailable(
            "preparing the merge took too long; reload the merge request to see whether it is merged before you try again",
        ))
    }

    /// Everything before the push: a built merge, or the answer when there is none to push.
    async fn build(&self, caller: &str, id: &str, head: &str, kind: Kind, token: String) -> Result<Prepared, Error> {
        let merge_request = self.readable(Reader::User(caller), id).await?;
        self.refuse_running(id).await?;
        if merge_request.state != STATE_OPEN {
            return Err(Error::conflict(NOT_OPEN));
        }
        if merge_request.source_head != head {
            return Err(Error::conflict(MERGE_HEAD_MOVED));
        }
        let (repository, target_branch) = (&merge_request.repository, &merge_request.target_branch);
        let person_handle = in_time(self.may_merge(caller, repository)).await?;
        if self.record_if_landed(&merge_request).await? {
            return Ok(Prepared::Done(self.merged_answer(id).await?));
        }
        let may_review = self.who_may_review(&merge_request).await?;
        {
            let mut conn = self.store.pool.acquire().await.map_err(internal)?;
            self.pass_gate(&mut conn, id, head, &may_review).await?;
        }
        let source = self
            .revisions()
            .branch_head(repository.clone(), merge_request.source_branch.clone());
        let source = in_time(source).await.map_err(|e| {
            tracing::warn!(merge_request_id = %id, error = %e.msg, "review: a merge's source branch was not read");
            Error::unavailable("the source branch could not be read and nothing was merged; try again")
        })?;
        let asked = self.merges().build_merge(BuildMerge {
            repository: repository.clone(),
            person: caller.to_string(),
            token: token.clone(),
            source_branch: merge_request.source_branch.clone(),
            source_head: head.to_string(),
            target_branch: target_branch.clone(),
            message: message(&source.name, &merge_request, kind),
            squash: kind == Kind::Squash,
        });
        let merge = Merge {
            merge_request,
            kind,
            person: caller.to_string(),
            person_handle,
            token,
        };
        match asked.await {
            Ok(BuildOutcome::Built(built)) if built.squash != (kind == Kind::Squash) => {
                tracing::error!(merge_request_id = %id, "review: lorehub is older than the squash and built a merge");
                Err(no_squash())
            }
            Ok(BuildOutcome::Built(built)) => Ok(Prepared::Built(Box::new(merge), built)),
            Ok(BuildOutcome::Refused(refusal)) => Ok(Prepared::Done(self.unbuilt(&merge, &refusal).await?)),
            Err(e) => {
                tracing::warn!(merge_request_id = %id, error = %e.msg, "review: lorehub did not build a merge");
                Err(Error::unavailable(
                    "the server could not prepare the merge and nothing was merged; try again",
                ))
            }
        }
    }

    pub(crate) async fn refuse_running(&self, id: &str) -> Result<(), Error> {
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        if self.store.attempt_open_tx(&mut conn, id).await.map_err(internal)? {
            return Err(Error::conflict(MERGE_RUNNING));
        }
        Ok(())
    }

    /// Refuses an agent and a caller without `write`; answers the caller's handle.
    async fn may_merge(&self, caller: &str, repository: &str) -> Result<String, Error> {
        let unread = "who you are could not be checked and nothing was merged; try again";
        let (is_agent, may_write, handle) = futures::try_join!(
            self.is_agent(caller, unread),
            self.may_write(caller, repository),
            self.handle_of(caller)
        )?;
        if is_agent {
            return Err(Error::forbidden(AGENT_MAY_NOT_MERGE));
        }
        if !may_write {
            return Err(Error::forbidden(NOT_WRITER));
        }
        Ok(handle)
    }

    /// Whether `caller` is an agent; Unavailable with `unread` when accounts did not say.
    pub(crate) async fn is_agent(&self, caller: &str, unread: &'static str) -> Result<bool, Error> {
        let parents = self.agents().parents_of(vec![caller.to_string()]).await.map_err(|e| {
            tracing::warn!(error = %e.msg, "review: whether a push is asked for by an agent was not read");
            Error::unavailable(unread)
        })?;
        Ok(!parents.is_empty())
    }

    /// Whether each reviewer may review now. One that cannot be read is an error: it may be the one whose word counts.
    async fn reviewers_rights(&self, merge_request: &MergeRequest) -> Result<Rights, Error> {
        let reviewers = self.store.reviewers(&merge_request.id).await.map_err(internal)?;
        let users = reviewers.iter().map(|r| r.user_id.as_str());
        let rights = self.rights_of(&merge_request.repository, users, CHECKS_WITHIN).await;
        if rights.values().any(Option::is_none) {
            return Err(Error::unavailable(
                "the reviewers' rights could not be read and nothing was merged; try again",
            ));
        }
        Ok(rights)
    }

    /// What the gate needs of others: the reviewers' rights, and whether anybody but the author may review.
    async fn who_may_review(&self, merge_request: &MergeRequest) -> Result<MayReview, Error> {
        let (repository, author) = (&merge_request.repository, &merge_request.author_id);
        let until = Instant::now() + CHECKS_WITHIN;
        let (rights, nobody_else) = futures::join!(
            self.reviewers_rights(merge_request),
            self.nobody_else_reviews(repository, author, until),
        );
        Ok(MayReview {
            rights: rights?,
            nobody_else,
        })
    }

    /// Refuses with Conflict unless the merge request, as `conn` sees it, is at `head` and the merge gate is open.
    async fn pass_gate(
        &self,
        conn: &mut PgConnection,
        id: &str,
        head: &str,
        may_review: &MayReview,
    ) -> Result<(), Error> {
        let store = &self.store;
        let Some(merge_request) = store.merge_request_tx(conn, id).await.map_err(internal)? else {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        };
        if merge_request.source_head != head {
            return Err(Error::conflict(MERGE_HEAD_MOVED));
        }
        let repository = merge_request.repository.as_str();
        let (_, override_head) = store.gate_heads_tx(conn, id).await.map_err(internal)?;
        let present = store.reviewers_tx(conn, id).await.map_err(internal)?;
        let (rules, owners) = store.rules_and_owners_tx(conn, repository).await.map_err(internal)?;
        let ids = [id.to_string()];
        let touched = store.owners_touched(&mut *conn, &ids).await.map_err(internal)?;
        let states = store
            .required_states(&mut *conn, &[(repository, head)])
            .await
            .map_err(internal)?;
        // A reviewer who came after the rights were read passed that check in the write that added them.
        let counting: Vec<Reviewer> = present
            .into_iter()
            .filter(|r| may_review.rights.get(&r.user_id).copied().flatten().unwrap_or(true))
            .collect();
        let answer = OwnersAnswer::of(&merge_request, &owners, touched.get(id), &counting);
        let states = states.into_values().next().unwrap_or_default();
        let blockers = merge_blockers(
            &merge_request,
            &counting,
            &rules,
            Lifts {
                override_head: &override_head,
                nobody_else: may_review.nobody_else,
            },
            &states,
            &answer,
            None,
        );
        if blockers.lines.is_empty() {
            return Ok(());
        }
        Err(Error::conflict(format!(
            "the merge request may not be merged: {}",
            blockers.lines.join("; ")
        )))
    }

    /// The answer when no merge was built. Files that clash are kept with the merge request, the rest passes with
    /// the answer.
    async fn unbuilt(&self, merge: &Merge, refusal: &BuildRefusal) -> Result<MergeAnswer, Error> {
        let merge_request = &merge.merge_request;
        if let BuildRefusal::NotSetUp { reason } = refusal {
            tracing::error!(%reason, "review: lorehub cannot build merges");
        }
        let Some((reason, details)) = merge_refusals::of_build(refusal) else {
            return self.record_contained(merge_request).await;
        };
        if !details.paths.is_empty() {
            let person = (merge.person.as_str(), merge.person_handle.as_str());
            let kept = async {
                let mut tx = self.begin_write(merge_request, Some(person.0), &[]).await?;
                self.store
                    .keep_unbuilt_tx(&mut tx, merge_request, merge.kind.name(), person, (reason, &details))
                    .await
                    .map_err(internal)?;
                tx.commit().await.map_err(internal)
            };
            if let Err(e) = kept.await {
                tracing::warn!(merge_request_id = %merge_request.id, error = %e.msg, "review: why a merge was refused was not kept");
            }
        }
        let refusal = merge_refusals::view(reason, &details, merge.kind.name(), &merge.person_handle, "");
        Ok(MergeAnswer {
            refusal: Some(refusal),
            ..answered(MERGE_REFUSED)
        })
    }

    /// The target already holds the source head: records the merge as the detection would, credited to nobody.
    async fn record_contained(&self, merge_request: &MergeRequest) -> Result<MergeAnswer, Error> {
        let (repository, branch) = (&merge_request.repository, &merge_request.target_branch);
        let head = self.head_of(repository, branch).await?.ok_or_else(target_changed)?;
        let source_head = &merge_request.source_head;
        let merge_revision = self
            .brought_or_head(repository, &head, source_head, CHECKS_WITHIN)
            .await;
        let merge_revision = merge_revision.ok_or_else(target_changed)?;
        let is_default = self.is_default_branch(repository, branch).await;
        let Some((mut tx, merger)) = self.begin_record(repository, Merger::default()).await? else {
            return Err(Error::not_found(NO_MERGE_REQUEST));
        };
        let target = Target {
            repository,
            branch,
            head: &head,
            is_default,
        };
        let found = Found {
            merge_request: Some(&merge_request.id),
            source_head,
            merge_revision: &merge_revision,
            landed: false,
        };
        self.record_merged_tx(&mut tx, &target, &[found], &merger).await?;
        tx.commit().await.map_err(internal)?;
        self.merged_answer(&merge_request.id).await
    }

    async fn merged_answer(&self, id: &str) -> Result<MergeAnswer, Error> {
        let merged = self.store.merge_request(id).await.map_err(internal)?;
        let merged = merged.ok_or_else(|| Error::not_found(NO_MERGE_REQUEST))?;
        // Closed by somebody between the reads and the record.
        if merged.state != STATE_MERGED {
            return Err(Error::conflict(NOT_OPEN));
        }
        Ok(MergeAnswer {
            merge_revision: merged.merge_revision,
            ..answered(MERGE_MERGED)
        })
    }

    /// Reads the gate once more under the request's lock, commits the attempt with it, pushes and records.
    async fn push(&self, merge: &Merge, built: &BuiltMerge) -> Result<MergeAnswer, Error> {
        let Merge {
            merge_request, person, ..
        } = merge;
        let head = merge_request.source_head.as_str();
        // An earlier push may have landed under the revision just built, and lorehub finds nothing wrong with a second
        // squash of one source.
        if self.record_if_landed(merge_request).await? {
            return self.merged_answer(&merge_request.id).await;
        }
        let (may_review, _) = futures::try_join!(
            self.who_may_review(merge_request),
            in_time(self.may_merge(person, &merge_request.repository)),
        )?;
        let mut tx = self.begin_write(merge_request, Some(person), &[]).await?;
        self.pass_gate(&mut tx, &merge_request.id, head, &may_review).await?;
        let unproven = self
            .store
            .unproven_elsewhere_tx(&mut tx, &merge_request.id, &built.target_head)
            .await;
        if unproven.map_err(internal)? {
            let details = merge_refusals::Details::default();
            let refusal = merge_refusals::view(TARGET_MOVED, &details, merge.kind.name(), &merge.person_handle, "");
            return Ok(MergeAnswer {
                refusal: Some(refusal),
                ..answered(MERGE_REFUSED)
            });
        }
        let new = NewAttempt {
            merge_request,
            kind: merge.kind,
            source_head: head,
            target_head: &built.target_head,
            revision: &built.revision,
            person,
            person_handle: &merge.person_handle,
        };
        let attempt = self.open_attempt_tx(&mut tx, &new).await?;
        tx.commit().await.map_err(internal)?;

        let push = self.merges().push_merge(PushMerge {
            repository: merge_request.repository.clone(),
            person: person.clone(),
            token: merge.token.clone(),
            source_branch: merge_request.source_branch.clone(),
            target_branch: merge_request.target_branch.clone(),
            revision: built.revision.clone(),
            target_head: built.target_head.clone(),
            squash_of: (merge.kind == Kind::Squash).then(|| head.to_string()),
            start_by: u64::try_from(attempt.start_by_ms).unwrap_or(0),
        });
        let pushed = match tokio::time::timeout(PUSH_WITHIN, push).await {
            Ok(pushed) => pushed,
            Err(_) => Err(Error::unavailable("lorehub: push_merge timed out")),
        };
        let settled = self.settle_answer(&attempt, pushed).await.unwrap_or_else(|e| {
            tracing::error!(merge_request_id = %merge_request.id, error = %e.msg,
                "review: a merge was pushed and not settled; the worker settles it");
            Settled::Running
        });
        match settled {
            Settled::Merged => Ok(self.merged_answer(&merge_request.id).await.unwrap_or(MergeAnswer {
                merge_revision: attempt.revision,
                ..answered(MERGE_MERGED)
            })),
            Settled::Running => Ok(answered(MERGE_PENDING)),
            Settled::Gone => Err(Error::not_found(NO_MERGE_REQUEST)),
            Settled::Closed(reason) => {
                let kept = self.store.merge_standing(merge_request).await;
                let kept = kept.ok().and_then(|standing| standing.refusal);
                let refusal = kept.unwrap_or_else(|| {
                    let details = merge_refusals::Details::default();
                    merge_refusals::view(&reason, &details, merge.kind.name(), &merge.person_handle, "")
                });
                Ok(MergeAnswer {
                    refusal: Some(refusal),
                    ..answered(MERGE_REFUSED)
                })
            }
        }
    }
}

/// Who may review, as read just before the gate.
struct MayReview {
    rights: Rights,
    nobody_else: bool,
}

/// What the reads and the build came to.
enum Prepared {
    Built(Box<Merge>, BuiltMerge),
    Done(MergeAnswer),
}
