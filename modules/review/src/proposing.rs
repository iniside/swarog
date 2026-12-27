//! `propose_change`: a person puts a change on a new branch and opens a merge request from it, with their own repository
//! token. The change is a `review.branch_changes` row, committed first and keyed by the id the person's client chose for
//! the branch. Then the revision is built, so a change that is refused leaves no branch, and the branch is created. The row
//! keeps the revision before it is pushed, and the merge request is opened in one transaction with the row.
//!
//! The person sends the same change again after a lost answer. One call at a time holds the row, and a kept revision is
//! the only one ever pushed for it, so however often it is sent there is one revision and one request. The worker loop
//! in `merge_checks` has no token and pushes nothing: it opens the request of a revision that is in the branch, and
//! drops a row whose push can no longer land. Whoever comes first opens it, under the row's lock.

use std::future::Future;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use lorehubapi::{
    BuildChange, ChangeOutcome, CreateBranch, CreateOutcome, FileAction, FileChange, PushChange, PushOutcome,
    PushRefusal, BRANCH_CREATE_SECS, CHANGE_BUILD_SECS, CHANGE_PUSH_ANSWER_SECS, CHANGE_PUSH_SETTLED_SECS,
    MAX_BRANCH_NAME_BYTES, MAX_CHANGE_BYTES, MAX_CHANGE_FILES, MAX_CHANGE_PATH_BYTES, MAX_COMMIT_MESSAGE_BYTES,
    MAX_MERGE_MESSAGE_BYTES, READ_ACTION, WRITE_ACTION,
};
use opsapi::{Error, Status};
use reviewapi::{
    ChangeAction, ChangeAnswer, ChangeRefusal, ChangedFile, ProposedChange, RefusedPath, CHANGE_OPENED, CHANGE_REFUSED,
    CHANGE_RUNNING, MAX_CHANGED_BYTES, MAX_CHANGED_FILES, MAX_CHANGED_PATH_BYTES, MAX_CHANGE_BRANCH_NAME_BYTES,
    MAX_CHANGE_MESSAGE_BYTES, REFUSED_OTHER_CHANGE,
};
use sha2::{Digest, Sha256};
use tokio::sync::{oneshot, watch};
use tokio::time::Instant;

use crate::checks::{
    check_lore_id, check_revision, check_text, check_title_description, refuse_nul, AGENT_MAY_NOT_CHANGE, NOT_WRITER,
    NO_REPOSITORY,
};
use crate::internal;
use crate::merge_attempts::{Held, LOOK_EVERY, START_WITHIN};
use crate::merge_checks::{backoff, bounded, LEASE, MAX_AGE, ROWS_PER_PASS};
use crate::merge_refusals::Details;
use crate::merging::check_token;
use crate::proposing_refusals::{of_build, of_create, of_push, text, Refusal};
use crate::proposing_refusals::{HEAD_MOVED, NO_ANSWER, TARGET_GONE, TOO_LARGE, UNSETTLED};
use crate::service::Service;
use crate::store::NewMergeRequest;
use crate::store_proposals::{BranchChange, NewBranchChange};

/// How long the caller waits; a change that takes longer is answered as running. The gateway ends a request after 30 s.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(25);
/// How much of it the reads before the first write may take.
const PREPARED_WITHIN: Duration = Duration::from_secs(6);

// Each of lorehub's own limits, with room for the way there and back.
const CREATED_WITHIN: Duration = Duration::from_secs(2 * BRANCH_CREATE_SECS + 4);
const BUILT_WITHIN: Duration = Duration::from_secs(CHANGE_BUILD_SECS + 4);
const PUSHED_WITHIN: Duration = Duration::from_secs(START_WITHIN.as_secs() + CHANGE_PUSH_ANSWER_SECS + 10);

/// How long one call holds a change: longer than it may take from there to the end of its push.
const HELD_FOR: Duration = Duration::from_secs(120);
const _: () = assert!(
    HELD_FOR.as_secs()
        > PREPARED_WITHIN.as_secs() + CREATED_WITHIN.as_secs() + BUILT_WITHIN.as_secs() + PUSHED_WITHIN.as_secs()
);

/// How long after a push's start deadline it may still land. lorehub's clock may put the start up to `START_WITHIN` later
/// than the database's does.
pub(crate) const LANDS_WITHIN: Duration = Duration::from_secs(CHANGE_PUSH_SETTLED_SECS + START_WITHIN.as_secs());

/// How long a change without a push is kept for its person to send it again, and how long an unanswered creation of its
/// branch is asked for again.
pub(crate) const GIVE_UP_AFTER: Duration = Duration::from_secs(10 * 60);

/// How long the worker tries to settle a pushed change. An auto-open that waits for it goes after `MAX_AGE`; the day
/// between is for that one to open its draft.
pub(crate) const SETTLED_WITHIN: Duration = Duration::from_secs(MAX_AGE.as_secs() - 24 * 60 * 60);

/// The last paragraph of the message is ours, so nothing a person wrote stands where the tracker reads trailers from.
const LAST_PARAGRAPH: &str = "\n\nChanged in the portal.";

const _: () = assert!(MAX_CHANGE_MESSAGE_BYTES == MAX_COMMIT_MESSAGE_BYTES);
const _: () = assert!(MAX_CHANGE_MESSAGE_BYTES + LAST_PARAGRAPH.len() <= MAX_MERGE_MESSAGE_BYTES);
const _: () = assert!(MAX_CHANGE_BRANCH_NAME_BYTES == MAX_BRANCH_NAME_BYTES);
const _: () = assert!(MAX_CHANGED_FILES == MAX_CHANGE_FILES && MAX_CHANGED_PATH_BYTES == MAX_CHANGE_PATH_BYTES);
const _: () = assert!(MAX_CHANGED_BYTES == MAX_CHANGE_BYTES);

/// How the revision of a change is made.
enum Build {
    Files(Vec<FileChange>),
}

impl Build {
    /// `branch_changes.kind`.
    fn kind(&self) -> &'static str {
        match self {
            Build::Files(_) => "files",
        }
    }
}

/// A checked change of a person and their right to make it. No `Debug`: it holds their token and content.
struct Proposal {
    change: ProposedChange,
    /// The whole message of the revision.
    message: String,
    build: Build,
    digest: String,
    person: String,
    token: String,
}

/// A change this call holds.
struct Mine {
    row: BranchChange,
    claim: String,
}

/// Where a change stands before a call works on it.
enum Taken {
    Mine(Box<Mine>),
    Done(ChangeAnswer),
}

/// What the branch says about the kept revision.
enum Seen {
    /// Its history from `head` holds it.
    Landed { head: String },
    /// Its head is another one without it below: it never lands.
    Moved,
    /// The head is the one it was built on, or the branch is gone.
    Unmoved,
}

/// What the worker did with one change.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Its merge request is open.
    Opened,
    /// It ended with a reason.
    Refused,
    /// Its push can no longer land; the row is gone.
    Dropped,
    /// Its push may still land.
    Waiting,
    /// A read or the opening failed; it is due again after a backoff.
    Retry,
}

fn running() -> ChangeAnswer {
    ChangeAnswer {
        state: CHANGE_RUNNING.to_string(),
        ..ChangeAnswer::default()
    }
}

fn opened(merge_request_id: String, number: i64) -> ChangeAnswer {
    ChangeAnswer {
        state: CHANGE_OPENED.to_string(),
        merge_request_id,
        number,
        refusal: None,
    }
}

fn refused(refusal: Refusal) -> ChangeAnswer {
    ChangeAnswer {
        state: CHANGE_REFUSED.to_string(),
        refusal: Some(ChangeRefusal {
            reason: refusal.reason.to_string(),
            text: text(refusal.reason).to_string(),
            lasting: refusal.lasting,
            files: refusal.files,
            ..ChangeRefusal::default()
        }),
        ..ChangeAnswer::default()
    }
}

fn with_locks(mut answer: ChangeAnswer, details: Details) -> ChangeAnswer {
    if let Some(refusal) = &mut answer.refusal {
        refusal.locks_total = details.total;
        refusal.locks = details
            .paths
            .into_iter()
            .map(|held| RefusedPath {
                path: held.path,
                kind: held.kind.to_string(),
                owner_handle: held.owner_handle,
            })
            .collect();
    }
    answer
}

/// The answer a change's row gives by itself.
fn standing(row: &BranchChange) -> ChangeAnswer {
    match (row.state.as_str(), &row.merge_request_id) {
        ("opened", Some(id)) => opened(id.clone(), row.number.unwrap_or_default()),
        ("refused", _) => ChangeAnswer {
            state: CHANGE_REFUSED.to_string(),
            refusal: Some(ChangeRefusal {
                reason: row.reason.clone(),
                text: text(&row.reason).to_string(),
                lasting: true,
                ..ChangeRefusal::default()
            }),
            ..ChangeAnswer::default()
        },
        _ => running(),
    }
}

fn too_slow() -> Error {
    Error::unavailable("preparing the change took too long and nothing was changed; try again")
}

/// The person's text with LF line ends and our last paragraph.
fn message(written: &str) -> Result<String, Error> {
    let written = written.replace("\r\n", "\n").replace('\r', "\n");
    check_text("message", &written, MAX_CHANGE_MESSAGE_BYTES, false)?;
    if written.trim().is_empty() {
        return Err(Error::invalid("message must not be blank"));
    }
    Ok(format!("{}{LAST_PARAGRAPH}", written.trim()))
}

/// The files as lorehub takes them, and the bytes of their contents together.
fn checked_files(files: &[ChangedFile]) -> Result<(Vec<FileChange>, usize), Error> {
    if files.is_empty() || files.len() > MAX_CHANGED_FILES {
        return Err(Error::invalid(format!("files must be 1 to {MAX_CHANGED_FILES}")));
    }
    let mut bytes = 0;
    let mut checked = Vec::with_capacity(files.len());
    for file in files {
        check_text("a file's path", &file.path, MAX_CHANGED_PATH_BYTES, true)?;
        let action = match (file.action, &file.content) {
            (ChangeAction::Add, Some(_)) => FileAction::Add,
            (ChangeAction::Replace, Some(_)) => FileAction::Replace,
            (ChangeAction::Delete, None) => FileAction::Delete,
            _ => {
                return Err(Error::invalid(
                    "a file to add or replace needs its content, one to delete has none",
                ))
            }
        };
        if let Some(content) = &file.content {
            let decoded = STANDARD.decode(content);
            bytes += decoded
                .map_err(|_| Error::invalid("a file's content must be base64"))?
                .len();
        }
        checked.push(FileChange {
            path: file.path.clone(),
            action,
            content: file.content.clone(),
            stored: None,
        });
    }
    Ok((checked, bytes))
}

/// Everything that makes two changes the same. Each part goes in behind its length, so no two lists of parts agree.
fn digest(change: &ProposedChange, message: &str, build: &Build) -> String {
    let mut hash = Sha256::new();
    let mut add = |part: &str| {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    };
    for part in [
        build.kind(),
        &change.name,
        &change.parent,
        &change.start,
        &change.target_branch,
        &change.title,
        &change.description,
        message,
    ] {
        add(part);
    }
    let Build::Files(files) = build;
    for file in files {
        add(&file.path);
        add(match file.action {
            FileAction::Add => "add",
            FileAction::Replace => "replace",
            FileAction::Delete => "delete",
        });
        add(file.content.as_deref().unwrap_or_default());
    }
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `call` within `limit`; its elapse is Unavailable.
async fn within<T>(limit: Duration, call: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let answer = tokio::time::timeout(limit, call).await;
    answer.unwrap_or_else(|_| Err(Error::unavailable("lorehub did not answer in time")))
}

impl Service {
    pub(crate) async fn propose_as(
        &self,
        caller: String,
        change: ProposedChange,
        token: String,
    ) -> Result<ChangeAnswer, Error> {
        let started = Instant::now();
        for (field, id) in [
            ("repository", &change.repository),
            ("branch", &change.branch),
            ("parent", &change.parent),
            ("target_branch", &change.target_branch),
        ] {
            check_lore_id(field, id)?;
        }
        if change.branch == change.target_branch || change.branch == change.parent {
            return Err(Error::invalid("the new branch must have an id of its own"));
        }
        check_revision(&change.start)?;
        check_text("name", &change.name, MAX_CHANGE_BRANCH_NAME_BYTES, true)?;
        check_title_description(&change.title, &change.description)?;
        check_token(&token)?;
        refuse_nul("token", &token)?;
        let message = message(&change.message)?;
        let (files, bytes) = checked_files(&change.files)?;
        if bytes > MAX_CHANGED_BYTES {
            return Ok(refused(Refusal::lasting(TOO_LARGE)));
        }
        let build = Build::Files(files);
        let proposal = Proposal {
            digest: digest(&change, &message, &build),
            change,
            message,
            build,
            person: caller,
            token,
        };
        let taken = tokio::time::timeout(PREPARED_WITHIN, self.take_change(&proposal)).await;
        let held = match taken.unwrap_or_else(|_| Err(too_slow()))? {
            Taken::Mine(held) => held,
            Taken::Done(answer) => return Ok(answer),
        };
        let (tell, told) = oneshot::channel();
        let svc = self.clone();
        let working = async move {
            // Nobody listens once the caller was told that it is running.
            let _ = tell.send(svc.work_on(proposal, &held).await);
        };
        if !self.merging.spawn(working) {
            return Err(Error::unavailable(
                "the server is restarting and nothing was changed; try again in a few minutes",
            ));
        }
        match tokio::time::timeout_at(started + ANSWER_WITHIN, told).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) | Err(_) => Ok(running()),
        }
    }

    /// Checks the person's rights and commits the change, or finds the one committed under the branch's id, and takes it
    /// for this call.
    async fn take_change(&self, proposal: &Proposal) -> Result<Taken, Error> {
        let (change, person) = (&proposal.change, proposal.person.as_str());
        let (repository, branch) = (change.repository.as_str(), change.branch.as_str());
        let generation = self.store.registration_generation(&self.store.pool, repository).await;
        let generation = generation.map_err(internal)?;
        let unread = "who you are could not be checked and nothing was changed; try again";
        let (is_agent, actions, person_handle) = futures::try_join!(
            self.is_agent(person, unread),
            self.held_actions(person, repository),
            self.handle_of(person)
        )?;
        let holds = |wanted: &str| actions.iter().any(|action| action == wanted);
        if !holds(READ_ACTION) {
            return Err(Error::not_found(NO_REPOSITORY));
        }
        if is_agent {
            return Err(Error::forbidden(AGENT_MAY_NOT_CHANGE));
        }
        if !holds(WRITE_ACTION) {
            return Err(Error::forbidden(NOT_WRITER));
        }
        let known = self.store.branch_change(repository, branch, LANDS_WITHIN).await;
        if known.map_err(internal)?.is_none() {
            let target = change.target_branch.clone();
            self.revisions().branch_head(repository.to_string(), target).await?;
        }
        let mut tx = self.begin_open(repository, person, &[], generation).await?;
        let new = NewBranchChange {
            repository,
            branch,
            kind: proposal.build.kind(),
            person_id: person,
            person_handle: &person_handle,
            name: &change.name,
            parent_branch: &change.parent,
            start_revision: &change.start,
            target_branch: &change.target_branch,
            title: &change.title,
            description: &change.description,
            digest: &proposal.digest,
        };
        let row = self.store.insert_or_lock_change_tx(&mut tx, &new, LANDS_WITHIN).await;
        let row = row.map_err(internal)?;
        if row.person_id != person || row.digest != proposal.digest {
            return Ok(Taken::Done(refused(Refusal::lasting(REFUSED_OTHER_CHANGE))));
        }
        if row.state != "open" || row.claimed {
            return Ok(Taken::Done(standing(&row)));
        }
        let claim = self.store.claim_change_tx(&mut tx, &row, HELD_FOR, GIVE_UP_AFTER).await;
        let claim = claim.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(Taken::Mine(Box::new(Mine { row, claim })))
    }

    async fn work_on(&self, proposal: Proposal, held: &Mine) -> Result<ChangeAnswer, Error> {
        let answer = self.carry_out(proposal, held).await;
        let settled = matches!(&answer, Ok(answer) if answer.state == CHANGE_OPENED
            || answer.refusal.as_ref().is_some_and(|refusal| refusal.lasting));
        if !settled {
            if let Err(e) = self.store.release_change(&held.row, &held.claim).await {
                tracing::warn!(error = %e, "review: a change on a new branch stays held until its time is over");
            }
        }
        answer
    }

    async fn carry_out(&self, proposal: Proposal, held: &Mine) -> Result<ChangeAnswer, Error> {
        let mut row = held.row.clone();
        let mut push = PushChange {
            repository: row.repository.clone(),
            person: proposal.person.clone(),
            token: proposal.token.clone(),
            branch: row.branch.clone(),
            head: row.start_revision.clone(),
            revision: row.revision.clone(),
            start_by: 0,
        };
        // Whether a copy of an earlier call may still land, whatever becomes of this one.
        let may_land = !row.revision.is_empty() && !row.waited_out;
        if row.revision.is_empty() {
            push.revision = match self.build_and_branch(proposal, held).await? {
                Ok(revision) => revision,
                Err(answer) => return Ok(answer),
            };
            row.revision = push.revision.clone();
        }
        let sent = self
            .store
            .send_change(&row, &held.claim, &push.revision, START_WITHIN, LOOK_EVERY);
        let Some(start_by) = sent.await.map_err(internal)? else {
            return self.standing_now(&row).await;
        };
        push.start_by = u64::try_from(start_by).unwrap_or(0);
        let pushed = within(PUSHED_WITHIN, self.changes().push_change(push)).await;
        self.settle_change(&row, &held.claim, pushed, may_land).await
    }

    /// Builds the revision, then creates the branch, so a change that cannot be built leaves none. The inner error is the
    /// answer when there is nothing to push. The row keeps the revision only once the branch is at its start.
    async fn build_and_branch(&self, proposal: Proposal, held: &Mine) -> Result<Result<String, ChangeAnswer>, Error> {
        let (row, change) = (&held.row, proposal.change);
        let Build::Files(files) = proposal.build;
        let built = self.changes().build_change(BuildChange {
            repository: row.repository.clone(),
            person: proposal.person.clone(),
            token: proposal.token.clone(),
            branch: row.branch.clone(),
            head: row.start_revision.clone(),
            parent: Some(change.parent.clone()),
            message: proposal.message,
            files,
        });
        let revision = match within(BUILT_WITHIN, built).await {
            Ok(ChangeOutcome::Built(built)) => built.revision,
            Ok(ChangeOutcome::Refused(refusal)) => return self.refuse(held, of_build(refusal)).await.map(Err),
            Err(e) if e.status == Status::Invalid => return Err(self.forget(held, e).await),
            Err(e) => {
                tracing::warn!(error = %e.msg, "review: lorehub did not build a change on a new branch");
                return Ok(Err(running()));
            }
        };
        let created = self.changes().create_branch(CreateBranch {
            repository: row.repository.clone(),
            person: proposal.person,
            token: proposal.token,
            branch: row.branch.clone(),
            name: change.name,
            parent: change.parent,
            start: row.start_revision.clone(),
        });
        match within(CREATED_WITHIN, created).await {
            Ok(CreateOutcome::Created { head }) if head == row.start_revision => Ok(Ok(revision)),
            Ok(CreateOutcome::Created { .. }) => self.refuse(held, Refusal::lasting(HEAD_MOVED)).await.map(Err),
            Ok(CreateOutcome::Refused(refusal)) => self.refuse(held, of_create(&refusal)).await.map(Err),
            Err(e) if e.status == Status::Invalid => Err(self.forget(held, e).await),
            unanswered => {
                if let Err(e) = unanswered {
                    tracing::warn!(error = %e.msg, "review: a new branch was asked for without an answer from lorehub");
                }
                if row.age_secs > GIVE_UP_AFTER.as_secs_f64() {
                    return self.refuse(held, Refusal::lasting(NO_ANSWER)).await.map(Err);
                }
                Ok(Err(running()))
            }
        }
    }

    /// lorehub found a field malformed: nothing of the change is kept.
    async fn forget(&self, held: &Mine, e: Error) -> Error {
        match self.store.forget_change(&held.row, &held.claim).await {
            Ok(()) => e,
            Err(failed) => internal(failed),
        }
    }

    /// The answer of a refusal before anything was pushed. A lasting one ends the change.
    async fn refuse(&self, held: &Mine, refusal: Refusal) -> Result<ChangeAnswer, Error> {
        if refusal.lasting {
            let ended = self
                .store
                .refuse_change(&held.row, "", Some(&held.claim), refusal.reason);
            if !ended.await.map_err(internal)? {
                return self.standing_now(&held.row).await;
            }
        }
        Ok(refused(refusal))
    }

    /// What became of the push of the row's revision. After an answer that does not say, the branch does.
    async fn settle_change(
        &self,
        row: &BranchChange,
        claim: &str,
        pushed: Result<PushOutcome, Error>,
        mut may_land: bool,
    ) -> Result<ChangeAnswer, Error> {
        let refusal = match pushed {
            Ok(PushOutcome::Landed { .. }) => return self.open_or_running(row, &row.revision).await,
            Ok(PushOutcome::LandedAs { revision, .. }) => {
                tracing::error!(pushed = %row.revision, landed = %revision,
                    "review: loreserver holds a change as another revision than the one pushed");
                self.store.change_landed_as(row, &revision).await.map_err(internal)?;
                let row = BranchChange {
                    revision: revision.clone(),
                    ..row.clone()
                };
                return self.open_or_running(&row, &revision).await;
            }
            Ok(PushOutcome::NotSent(refusal)) => Some(refusal),
            Ok(PushOutcome::Refused(refusal)) => {
                may_land = true;
                Some(refusal)
            }
            Ok(PushOutcome::Unanswered) => None,
            Err(e) => {
                tracing::warn!(error = %e.msg, "review: a change was pushed without an answer from lorehub");
                None
            }
        };
        match self.look_for(row).await {
            Ok(Seen::Landed { head }) => return self.open_or_running(row, &head).await,
            Ok(Seen::Moved) => return self.moved(row).await,
            Ok(Seen::Unmoved) => {}
            Err(e) => tracing::warn!(error = %e.msg, "review: a new branch was not read after its push"),
        }
        let refusal = match refusal {
            // The branch was not read as moved, so nothing is known.
            None | Some(PushRefusal::TargetMoved) => return Ok(running()),
            Some(refusal) => refusal,
        };
        let mut shown = of_push(&refusal);
        if shown.lasting && !may_land {
            let ended = self.store.refuse_change(row, &row.revision, Some(claim), shown.reason);
            if !ended.await.map_err(internal)? {
                return self.standing_now(row).await;
            }
        } else {
            shown.lasting = false;
        }
        let answer = refused(shown);
        Ok(match refusal {
            PushRefusal::Locked { locks, total } => with_locks(answer, self.locked(&locks, total).await.0),
            _ => answer,
        })
    }

    async fn moved(&self, row: &BranchChange) -> Result<ChangeAnswer, Error> {
        let ended = self.store.refuse_change(row, &row.revision, None, HEAD_MOVED).await;
        if !ended.map_err(internal)? {
            return self.standing_now(row).await;
        }
        Ok(refused(Refusal::lasting(HEAD_MOVED)))
    }

    async fn look_for(&self, row: &BranchChange) -> Result<Seen, Error> {
        let Some(head) = self.head_of(&row.repository, &row.branch).await? else {
            return Ok(Seen::Unmoved);
        };
        if head == row.revision {
            return Ok(Seen::Landed { head });
        }
        if head == row.start_revision {
            return Ok(Seen::Unmoved);
        }
        match self.brought_by(&row.repository, &head, &row.revision).await? {
            Held::By(_) => Ok(Seen::Landed { head }),
            Held::No => Ok(Seen::Moved),
            Held::CutShort => Err(Error::unavailable("lorehub: the history walk was cut short")),
        }
    }

    async fn standing_now(&self, row: &BranchChange) -> Result<ChangeAnswer, Error> {
        let row = self
            .store
            .branch_change(&row.repository, &row.branch, LANDS_WITHIN)
            .await;
        Ok(row.map_err(internal)?.map_or_else(running, |row| standing(&row)))
    }

    /// The change is on the branch: when its request cannot be opened now, the worker opens it.
    async fn open_or_running(&self, row: &BranchChange, head: &str) -> Result<ChangeAnswer, Error> {
        Ok(self.open_change(row, head).await.unwrap_or_else(|e| {
            tracing::warn!(error = %e.msg, "review: a pushed change has no merge request yet; the worker opens it");
            running()
        }))
    }

    /// Opens the merge request of a change whose revision is in the branch at `head`, unless somebody did.
    async fn open_change(&self, row: &BranchChange, head: &str) -> Result<ChangeAnswer, Error> {
        let (repository, person) = (row.repository.as_str(), row.person_id.as_str());
        let generation = self.store.registration_generation(&self.store.pool, repository).await;
        let generation = generation.map_err(internal)?;
        let Some(base_head) = self.head_of(repository, &row.target_branch).await? else {
            let ended = self.store.refuse_change(row, &row.revision, None, TARGET_GONE).await;
            if !ended.map_err(internal)? {
                return self.standing_now(row).await;
            }
            return Ok(refused(Refusal::lasting(TARGET_GONE)));
        };
        let mut tx = self.begin_open(repository, person, &[], generation).await?;
        let mine = self.store.lock_open_change_tx(&mut tx, row, &row.revision).await;
        if !mine.map_err(internal)? {
            drop(tx);
            return self.standing_now(row).await;
        }
        let there = self
            .store
            .open_between_tx(&mut tx, repository, &row.branch, &row.target_branch)
            .await;
        let (id, number) = match there.map_err(internal)? {
            Some(there) => there,
            None => {
                let new = NewMergeRequest {
                    repository,
                    source_branch: &row.branch,
                    target_branch: &row.target_branch,
                    source_head: head,
                    base_head: &base_head,
                    title: &row.title,
                    description: &row.description,
                    author_id: person,
                    author_handle: &row.person_handle,
                    draft: false,
                    labels: &[],
                };
                let merge_request = self.insert_opened(&mut tx, &new, &row.name, Vec::new()).await?;
                (merge_request.id, merge_request.number)
            }
        };
        self.store.change_opened_tx(&mut tx, row, &id).await.map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(opened(id, number))
    }
}

/// Drops the changes nobody sent a push for, then looks at the due ones until none is due, `ROWS_PER_PASS` were looked
/// at or `stop` is set; answers each one's repository and outcome.
pub(crate) async fn run_pass(svc: &Service, stop: &watch::Receiver<bool>) -> Result<Vec<(String, Outcome)>, Error> {
    let (unsent, _) = svc.store.drop_old_changes(MAX_AGE).await.map_err(internal)?;
    if unsent > 0 {
        tracing::info!(
            unsent,
            "review: changes on new branches that were never pushed were dropped"
        );
    }
    let mut outcomes = Vec::new();
    for _ in 0..ROWS_PER_PASS {
        if *stop.borrow() {
            break;
        }
        let next = svc.store.next_sent_change(LANDS_WITHIN, LEASE).await;
        let Some(row) = next.map_err(internal)? else {
            break;
        };
        let outcome = match run_one(svc, &row).await {
            Ok(outcome) => outcome,
            Err(e) if give_up(svc, &row).await? => {
                tracing::warn!(repository = %row.repository, branch = %row.branch, error = %e.msg,
                    "review: a pushed change on a new branch was given up unsettled");
                Outcome::Refused
            }
            Err(e) => {
                let failures = row.failures.saturating_add(1);
                let delay = backoff(failures);
                tracing::warn!(repository = %row.repository, branch = %row.branch, failures,
                    retry_in_secs = delay.as_secs(), error = %e.msg, "review: a change on a new branch was not settled");
                svc.store.delay_change(&row, failures, delay).await.map_err(internal)?;
                Outcome::Retry
            }
        };
        outcomes.push((row.repository, outcome));
    }
    Ok(outcomes)
}

/// Ends a change that could not be settled for too long; whether it did.
async fn give_up(svc: &Service, row: &BranchChange) -> Result<bool, Error> {
    if row.age_secs <= SETTLED_WITHIN.as_secs_f64() {
        return Ok(false);
    }
    let ended = svc.store.give_up_change(row, LANDS_WITHIN, UNSETTLED).await;
    ended.map_err(internal)
}

async fn run_one(svc: &Service, row: &BranchChange) -> Result<Outcome, Error> {
    // `waited_out` was read before the head: a push that landed in time shows in it.
    let answer = match svc.look_for(row).await? {
        Seen::Landed { head } => bounded("review: opening a merge request", svc.open_change(row, &head)).await?,
        Seen::Moved => svc.moved(row).await?,
        Seen::Unmoved => {
            if row.waited_out
                && svc
                    .store
                    .drop_unseen_change(row, LANDS_WITHIN)
                    .await
                    .map_err(internal)?
            {
                return Ok(Outcome::Dropped);
            }
            svc.store.delay_change(row, 0, LOOK_EVERY).await.map_err(internal)?;
            return Ok(Outcome::Waiting);
        }
    };
    Ok(match answer.state.as_str() {
        CHANGE_OPENED => Outcome::Opened,
        CHANGE_REFUSED => Outcome::Refused,
        _ => Outcome::Waiting,
    })
}
