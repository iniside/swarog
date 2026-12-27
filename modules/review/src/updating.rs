//! `update_branch`: a person brings the source branch of an open merge request up to date with its target, with their
//! own repository token. lorehub builds the revision and pushes it, and loreserver takes it only on the head the
//! person saw, so a repeated press lands once and no attempt is kept. Nothing about the new head is written here: the push
//! event moves the merge request, by which approvals lapse and the merge check is queued.
//!
//! A merge under way refuses the update, looked at again just before the push. One that starts after that look goes on
//! at the head it was asked for, whichever push lands first: the merge request is recorded as merged at that head, and
//! the update stays on the source branch as a revision nobody merged, for which the cleanup rule keeps the branch.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use lorehubapi::{BuildOutcome, BuildUpdate, BuiltMerge, PushOutcome, PushRefusal, PushUpdate};
use opsapi::{Error, Status};
use reviewapi::{
    MergeRequest, UpdateAnswer, REFUSED_SOURCE_MOVED, STATE_OPEN, UPDATE_DONE, UPDATE_NOTHING_NEW, UPDATE_REFUSED,
    UPDATE_UNKNOWN,
};
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::checks::{
    check_revision, merge_request_id, AGENT_MAY_NOT_UPDATE, MERGE_RUNNING, NOT_OPEN, NOT_WRITER, NO_MERGE_REQUEST,
    NO_SOURCE_TO_UPDATE,
};
use crate::internal;
use crate::merge_attempts::{NOT_SENT, START_WITHIN};
use crate::merge_checks::no_branch_head;
use crate::merge_refusals::{of_build, of_push, of_update, Details};
use crate::merging::{check_token, in_message, ANSWER_WITHIN, BUILT_WITHIN, CHECKS_WITHIN, PUSH_WITHIN};
use crate::service::Service;
use crate::service_helpers::Reader;

/// A person's update of the source branch at the head they saw. No `Debug`: it holds their token.
struct Update {
    merge_request: MergeRequest,
    person: String,
    token: String,
}

/// What the reads and the build came to.
enum Prepared {
    Built(Box<Update>, BuiltMerge),
    Done(UpdateAnswer),
}

fn too_slow() -> Error {
    Error::unavailable("preparing the update took too long and nothing was changed; try again")
}

pub(crate) async fn in_time<T>(read: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(CHECKS_WITHIN, read)
        .await
        .unwrap_or_else(|_| Err(too_slow()))
}

fn answered(state: &str) -> UpdateAnswer {
    UpdateAnswer {
        state: state.to_string(),
        ..UpdateAnswer::default()
    }
}

fn updated(head: &str) -> UpdateAnswer {
    UpdateAnswer {
        head: head.to_string(),
        ..answered(UPDATE_DONE)
    }
}

fn refused(reason: &str, details: &Details) -> UpdateAnswer {
    UpdateAnswer {
        refusal: Some(of_update(reason, details)),
        ..answered(UPDATE_REFUSED)
    }
}

/// Its last paragraph is ours, as in a merge's.
fn message(source: &str, target: &str, number: i64) -> String {
    let (source, target) = (in_message(source), in_message(target));
    format!("Merge {target} into {source}\n\nMerge request !{number}, updated in the portal.")
}

impl Service {
    pub(crate) async fn update_as(
        &self,
        caller: &str,
        id: &str,
        head: &str,
        token: String,
    ) -> Result<UpdateAnswer, Error> {
        let started = Instant::now();
        let id = merge_request_id(id)?;
        check_revision(head)?;
        check_token(&token)?;
        let built = self.build_update(caller, &id, head, token);
        let (update, built) = match tokio::time::timeout_at(started + BUILT_WITHIN, built).await {
            Ok(Ok(Prepared::Built(update, built))) => (update, built),
            Ok(Ok(Prepared::Done(answer))) => return Ok(answer),
            Ok(Err(e)) => return Err(e),
            Err(_) => return Err(too_slow()),
        };
        let (tell, told) = oneshot::channel();
        let svc = self.clone();
        let running = async move {
            // Nobody listens once the caller was told that the outcome is unknown.
            let _ = tell.send(svc.push_update(&update, &built).await);
        };
        if !self.merging.spawn(running) {
            return Err(Error::unavailable(
                "the server is restarting and nothing was changed; try again",
            ));
        }
        match tokio::time::timeout_at(started + ANSWER_WITHIN, told).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) | Err(_) => Ok(answered(UPDATE_UNKNOWN)),
        }
    }

    async fn build_update(&self, caller: &str, id: &str, head: &str, token: String) -> Result<Prepared, Error> {
        let merge_request = self.readable(Reader::User(caller), id).await?;
        self.refuse_running(id).await?;
        if merge_request.state != STATE_OPEN {
            return Err(Error::conflict(NOT_OPEN));
        }
        if !merge_request.source_deleted_at.is_empty() {
            return Err(Error::conflict(NO_SOURCE_TO_UPDATE));
        }
        let repository = &merge_request.repository;
        in_time(self.may_update(caller, repository)).await?;
        if merge_request.source_head != head {
            return Ok(Prepared::Done(refused(REFUSED_SOURCE_MOVED, &Details::default())));
        }
        let named = |branch: &String| self.revisions().branch_head(repository.clone(), branch.clone());
        let names =
            async { futures::try_join!(named(&merge_request.source_branch), named(&merge_request.target_branch)) };
        let (source, target) = match in_time(names).await {
            Ok(names) => names,
            Err(e) if no_branch_head(&e) => {
                let gone = of_push(&PushRefusal::NotFound);
                return Ok(Prepared::Done(refused(gone, &Details::default())));
            }
            Err(e) => {
                tracing::warn!(merge_request_id = %id, error = %e.msg, "review: an update's branches were not read");
                return Err(Error::unavailable(
                    "the branches could not be read and nothing was changed; try again",
                ));
            }
        };
        let asked = self.merges().build_update(BuildUpdate {
            repository: repository.clone(),
            person: caller.to_string(),
            token: token.clone(),
            branch: merge_request.source_branch.clone(),
            head: head.to_string(),
            from_branch: merge_request.target_branch.clone(),
            message: message(&source.name, &target.name, merge_request.number),
        });
        match asked.await {
            Ok(BuildOutcome::Built(built)) => {
                let update = Update {
                    merge_request,
                    person: caller.to_string(),
                    token,
                };
                Ok(Prepared::Built(Box::new(update), built))
            }
            Ok(BuildOutcome::Refused(refusal)) => Ok(Prepared::Done(match of_build(&refusal) {
                None => answered(UPDATE_NOTHING_NEW),
                Some((reason, details)) => refused(reason, &details),
            })),
            Err(e) => {
                tracing::warn!(merge_request_id = %id, error = %e.msg, "review: lorehub did not build an update");
                Err(Error::unavailable(
                    "the server could not prepare the update and nothing was changed; try again",
                ))
            }
        }
    }

    /// Refuses an agent and a caller without `write`.
    pub(crate) async fn may_update(&self, caller: &str, repository: &str) -> Result<(), Error> {
        let unread = "who you are could not be checked and nothing was changed; try again";
        let (is_agent, may_write) =
            futures::try_join!(self.is_agent(caller, unread), self.may_write(caller, repository))?;
        if is_agent {
            return Err(Error::forbidden(AGENT_MAY_NOT_UPDATE));
        }
        if !may_write {
            return Err(Error::forbidden(NOT_WRITER));
        }
        Ok(())
    }

    /// Checks once more what may have changed during the build, pushes and settles.
    async fn push_update(&self, update: &Update, built: &BuiltMerge) -> Result<UpdateAnswer, Error> {
        let merge_request = &update.merge_request;
        in_time(self.may_update(&update.person, &merge_request.repository)).await?;
        match self.store.state_and_merge(&merge_request.id).await.map_err(internal)? {
            None => return Err(Error::not_found(NO_MERGE_REQUEST)),
            Some((_, true)) => return Err(Error::conflict(MERGE_RUNNING)),
            Some((state, _)) if state != STATE_OPEN => return Err(Error::conflict(NOT_OPEN)),
            Some(_) => {}
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
        let push = self.merges().push_update(PushUpdate {
            repository: merge_request.repository.clone(),
            person: update.person.clone(),
            token: update.token.clone(),
            branch: merge_request.source_branch.clone(),
            head: merge_request.source_head.clone(),
            revision: built.revision.clone(),
            start_by: u64::try_from((now + START_WITHIN).as_millis()).unwrap_or(0),
        });
        let pushed = match tokio::time::timeout(PUSH_WITHIN, push).await {
            Ok(pushed) => pushed,
            Err(_) => Err(Error::unavailable("lorehub: push_update timed out")),
        };
        Ok(self
            .settle_push(merge_request, &merge_request.source_head, &built.revision, pushed)
            .await)
    }

    /// What became of the push of `revision` onto `onto`, an update's or a suggestion's. After an answer that does not
    /// tell, the branch's head may.
    pub(crate) async fn settle_push(
        &self,
        merge_request: &MergeRequest,
        onto: &str,
        revision: &str,
        pushed: Result<PushOutcome, Error>,
    ) -> UpdateAnswer {
        let id = &merge_request.id;
        let refusal = match pushed {
            Ok(PushOutcome::Landed { .. }) => return updated(revision),
            Ok(PushOutcome::LandedAs { revision: landed, .. }) => {
                tracing::error!(merge_request_id = %id, pushed = %revision, %landed,
                    "review: loreserver holds what was pushed to a source branch as another revision");
                return updated(&landed);
            }
            Ok(PushOutcome::NotSent(refusal)) => return self.not_updated(&refusal).await,
            Err(e) if matches!(e.status, Status::Invalid | Status::NotFound) => {
                tracing::error!(merge_request_id = %id, error = %e.msg, "review: lorehub did not take a revision to push to a source branch");
                return refused(NOT_SENT, &Details::default());
            }
            Ok(PushOutcome::Refused(refusal)) => Some(refusal),
            Ok(PushOutcome::Unanswered) => None,
            Err(e) => {
                tracing::warn!(merge_request_id = %id, error = %e.msg,
                    "review: a source branch was pushed to without an answer from lorehub");
                None
            }
        };
        let read = in_time(self.head_of(&merge_request.repository, &merge_request.source_branch)).await;
        match (read, refusal) {
            (Ok(Some(head)), _) if head == revision => updated(revision),
            // The branch moved on, with the update below its head or without it.
            (_, Some(PushRefusal::TargetMoved)) => refused(REFUSED_SOURCE_MOVED, &Details::default()),
            (Ok(Some(head)), Some(_)) if head != onto => refused(REFUSED_SOURCE_MOVED, &Details::default()),
            (Ok(_), Some(refusal)) => self.not_updated(&refusal).await,
            (_, None) | (Err(_), Some(_)) => answered(UPDATE_UNKNOWN),
        }
    }

    async fn not_updated(&self, refusal: &PushRefusal) -> UpdateAnswer {
        let details = match refusal {
            PushRefusal::Locked { locks, total } => self.locked(locks, *total).await.0,
            _ => Details::default(),
        };
        refused(of_push(refusal), &details)
    }
}
