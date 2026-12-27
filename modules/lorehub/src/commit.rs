//! `lorehub.commitChange`: a person changes files of a branch at the head they saw. The change is built and pushed by
//! `changes.rs` with their own token. Nothing is kept of it: loreserver takes the revision only on that head, so a
//! repeated press lands once, and after a lost answer the branch's head and history tell.

use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use authzapi::Principal;
use lorehubapi::reasons::{AGENT_MAY_NOT_COMMIT, MALFORMED_MESSAGE, MAY_NOT_COMMIT, STORED_CONTENT};
use lorehubapi::{
    BuildChange, ChangeOutcome, ChangeRefusal, Changes, CommitAnswer, CommitReason, CommitRefusal, CommitState,
    LockInWay, MergeLock, PushChange, PushOutcome, PushRefusal, CHANGE_BUILD_SECS, CHANGE_PUSH_ANSWER_SECS,
    MAX_COMMIT_MESSAGE_BYTES, MAX_MERGE_MESSAGE_BYTES, WRITE_ACTION,
};
use opsapi::Error;
use tokio::time::Instant;

use crate::ancestry::Signature;
use crate::changes::{was_head, Checked};
use crate::service::{holds, to_hex};
use crate::store::RepositoryId;
use crate::user::LorehubUser;

/// The last paragraph of the message is ours, so nothing a person wrote stands where the tracker reads trailers from.
const LAST_PARAGRAPH: &str = "\n\nChanged in the portal.";
const _: () = assert!(MAX_COMMIT_MESSAGE_BYTES + LAST_PARAGRAPH.len() <= MAX_MERGE_MESSAGE_BYTES);

const CHECKS_WITHIN: Duration = Duration::from_secs(3);
const PUSH_STARTS_WITHIN: Duration = Duration::from_secs(5);
/// For the reads after the push.
const LOOK_WITHIN: Duration = Duration::from_secs(3);
// The gateway ends a request after 30 s.
const _: () = assert!(
    CHECKS_WITHIN.as_secs()
        + CHANGE_BUILD_SECS
        + PUSH_STARTS_WITHIN.as_secs()
        + CHANGE_PUSH_ANSWER_SECS
        + LOOK_WITHIN.as_secs()
        <= 28
);

/// What a person asks for. No `Debug`: it holds their token.
pub(crate) struct Commit {
    pub(crate) repository: String,
    pub(crate) branch: String,
    pub(crate) head: String,
    pub(crate) message: String,
    pub(crate) files: Vec<lorehubapi::FileChange>,
    pub(crate) token: String,
}

fn committed(revision: &str, head: &str) -> CommitAnswer {
    CommitAnswer {
        state: CommitState::Committed,
        revision: revision.to_owned(),
        head: head.to_owned(),
        refusal: None,
    }
}

fn unknown(head: Option<String>) -> CommitAnswer {
    CommitAnswer {
        state: CommitState::Unknown,
        revision: String::new(),
        head: head.unwrap_or_default(),
        refusal: None,
    }
}

fn refused(reason: CommitReason) -> CommitAnswer {
    CommitAnswer {
        state: CommitState::Refused,
        revision: String::new(),
        head: String::new(),
        refusal: Some(CommitRefusal {
            reason,
            files: Vec::new(),
            locks: Vec::new(),
            locks_total: 0,
        }),
    }
}

fn head_moved(head: Option<String>) -> CommitAnswer {
    CommitAnswer {
        head: head.unwrap_or_default(),
        ..refused(CommitReason::HeadMoved)
    }
}

/// The person's text with LF line ends and our last paragraph.
fn message(text: &str) -> Result<String, Error> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.len() > MAX_COMMIT_MESSAGE_BYTES || text.trim().is_empty() || text.contains('\0') {
        return Err(Error::invalid(MALFORMED_MESSAGE));
    }
    Ok(format!("{}{LAST_PARAGRAPH}", text.trim()))
}

/// The answer to a change that was not built; an agent is Forbidden.
pub(crate) fn not_built(refusal: ChangeRefusal) -> Result<CommitAnswer, Error> {
    Ok(refused(match refusal {
        ChangeRefusal::Agent => return Err(Error::forbidden(AGENT_MAY_NOT_COMMIT)),
        ChangeRefusal::HeadMoved { head } => return Ok(head_moved(Some(head))),
        ChangeRefusal::Files { files } => {
            let mut answer = refused(CommitReason::Files);
            if let Some(refusal) = &mut answer.refusal {
                refusal.files = files;
            }
            return Ok(answer);
        }
        ChangeRefusal::NothingChanged => CommitReason::NothingChanged,
        ChangeRefusal::TooLarge { .. } => CommitReason::TooLarge,
        ChangeRefusal::Busy => CommitReason::Busy,
        ChangeRefusal::TooSlow => CommitReason::TooSlow,
        ChangeRefusal::NotFound | ChangeRefusal::StartNotOnParent => CommitReason::NotFound,
        ChangeRefusal::TokenRefused => CommitReason::TokenRefused,
        ChangeRefusal::NotAllowed => CommitReason::NotAllowed,
        ChangeRefusal::NotSetUp { .. } => CommitReason::NotSetUp,
        ChangeRefusal::Unreachable | ChangeRefusal::StartUnread => CommitReason::Unreachable,
    }))
}

async fn in_time<T>(within: Duration, read: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(within, read).await.unwrap_or_else(|_| {
        Err(Error::unavailable(
            "lorehub: a read took too long and nothing was changed",
        ))
    })
}

impl LorehubUser {
    pub(crate) async fn commit_as(&self, caller: Principal, commit: Commit) -> Result<CommitAnswer, Error> {
        if commit.files.iter().any(|file| file.stored.is_some()) {
            return Err(Error::invalid(STORED_CONTENT));
        }
        let mut push = PushChange {
            repository: commit.repository.clone(),
            person: caller.id.clone(),
            token: commit.token.clone(),
            branch: commit.branch.clone(),
            head: commit.head.clone(),
            revision: String::new(),
            start_by: 0,
        };
        let change = Checked::new(BuildChange {
            repository: commit.repository,
            person: caller.id.clone(),
            token: commit.token,
            branch: commit.branch,
            head: commit.head,
            parent: None,
            message: message(&commit.message)?,
            files: commit.files,
        })?;
        if change.too_large() {
            return Ok(refused(CommitReason::TooLarge));
        }
        let (_, held) = in_time(CHECKS_WITHIN, self.held_by_reader(&caller, &push.repository)).await?;
        if !holds(&held, WRITE_ACTION) {
            return Err(Error::forbidden(MAY_NOT_COMMIT));
        }
        push.revision = match self.merges.build_checked(change).await {
            ChangeOutcome::Built(built) => built.revision,
            ChangeOutcome::Refused(refusal) => return not_built(refusal),
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        push.start_by = u64::try_from((now + PUSH_STARTS_WITHIN).as_millis()).unwrap_or(0);
        let outcome = self.merges.push_change(push.clone()).await?;
        Ok(self.settled(&push, outcome).await)
    }

    /// What became of a push. After an answer that leaves it open, the branch's head and history tell.
    pub(crate) async fn settled(&self, push: &PushChange, outcome: PushOutcome) -> CommitAnswer {
        let refusal = match outcome {
            PushOutcome::Landed { .. } => return committed(&push.revision, &push.revision),
            PushOutcome::LandedAs { revision, .. } => {
                tracing::error!(pushed = %push.revision, landed = %revision,
                    "lorehub: loreserver holds a change as another revision than the one pushed");
                return committed(&revision, &revision);
            }
            PushOutcome::NotSent(PushRefusal::TargetMoved) => {
                let deadline = Instant::now() + LOOK_WITHIN;
                return head_moved(self.head_now(push, deadline).await.map(|(_, head)| to_hex(&head)));
            }
            PushOutcome::NotSent(refusal) => return self.not_pushed(refusal).await,
            PushOutcome::Refused(refusal) => Some(refusal),
            PushOutcome::Unanswered => None,
        };
        let deadline = Instant::now() + LOOK_WITHIN;
        let Some((repository, head)) = self.head_now(push, deadline).await else {
            return unknown(None);
        };
        let now = to_hex(&head);
        if now == push.revision {
            return committed(&push.revision, &now);
        }
        if now == push.head {
            return match refusal {
                Some(refusal) => self.not_pushed(refusal).await,
                None => unknown(Some(now)),
            };
        }
        // The branch moved on, over the change or without it; it can no longer land on the head it was built on.
        let landed = match (self.lore(), crate::service::hex_array(&push.revision)) {
            (Ok(lore), Some(revision)) => was_head(lore, &repository, head, revision, deadline).await,
            _ => None,
        };
        match landed {
            Some(true) => committed(&push.revision, &now),
            Some(false) => head_moved(Some(now)),
            None => unknown(Some(now)),
        }
    }

    /// The repository's id and the head of the branch pushed to, `None` when it was not read.
    async fn head_now(&self, push: &PushChange, deadline: Instant) -> Option<(RepositoryId, Signature)> {
        let repository = crate::service::from_hex(&push.repository)?;
        let branch: RepositoryId = crate::service::from_hex(&push.branch)?;
        let reading = self.lore().ok()?.branch_get(&repository, &branch);
        match tokio::time::timeout_at(deadline, reading).await {
            Ok(Ok(found)) => Some((repository, Signature::try_from(found?.head.as_slice()).ok()?)),
            Ok(Err(e)) => {
                tracing::warn!(error = %format!("{e:#}"), "lorehub: the head after a change was not read");
                None
            }
            Err(_) => None,
        }
    }

    fn lore(&self) -> Result<&crate::client::LoreClient, Error> {
        self.client.get(self.bridge.as_deref())
    }

    async fn not_pushed(&self, refusal: PushRefusal) -> CommitAnswer {
        refused(match refusal {
            PushRefusal::Locked { locks, total } => return self.locked(locks, total).await,
            PushRefusal::TargetMoved => CommitReason::HeadMoved,
            PushRefusal::TooLate => CommitReason::TooSlow,
            PushRefusal::NotFound => CommitReason::NotFound,
            PushRefusal::TokenRefused => CommitReason::TokenRefused,
            PushRefusal::NotAllowed => CommitReason::NotAllowed,
            PushRefusal::NotSetUp { .. } => CommitReason::NotSetUp,
            PushRefusal::NotTheMerge | PushRefusal::Unreachable => CommitReason::Unreachable,
        })
    }

    async fn locked(&self, locks: Vec<MergeLock>, total: u64) -> CommitAnswer {
        let mut owners: Vec<String> = locks.iter().map(|lock| lock.owner_id.clone()).collect();
        owners.sort();
        owners.dedup();
        // The refusal stands without accounts: a failed lookup leaves every handle empty.
        let handles = in_time(LOOK_WITHIN, self.handles(owners))
            .await
            .inspect_err(|e| tracing::warn!(error = ?e, "lorehub: locks in the way without the owners' handles"))
            .unwrap_or_default();
        let mut answer = refused(CommitReason::Locked);
        if let Some(refusal) = &mut answer.refusal {
            refusal.locks_total = total;
            refusal.locks = locks
                .into_iter()
                .map(|lock| LockInWay {
                    owner_handle: handles.get(&lock.owner_id).cloned().unwrap_or_default(),
                    path: lock.path,
                    owner_id: lock.owner_id,
                })
                .collect();
        }
        answer
    }
}
