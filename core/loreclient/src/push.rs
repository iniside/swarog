//! Pushing a built revision, with the checks loreserver does not make itself.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use lore_base::runtime::LORE_CONTEXT;
use lore_base::types::{Context, Hash};
use lore_revision::branch;
use lore_revision::change::NodeChange;
use lore_revision::filter::FilterMode;
use lore_revision::state::{self, State};
use lore_revision::util::path::RelativePath;
use lore_transport::error::BranchPushError;
use tokio::time::{timeout, timeout_at, Instant};

use crate::{error, failure, without, Error, Repository};

/// A built revision to put on its target branch, by [`Repository::push_merge`] or [`Repository::push_change`].
#[derive(Clone, Debug)]
pub struct Push {
    /// The branch whose foreign locks stand against the push beside the target's: a merge's source. None checks
    /// the target's alone, as an update of a branch does, which leaves the branch it takes from as it was. A change
    /// has none.
    pub source_branch: Option<[u8; 16]>,
    pub target_branch: [u8; 16],
    pub revision: [u8; 32],
    /// The target head it was built on.
    pub onto: [u8; 32],
    /// The source head a squash was built from. None for a merge, whose second parent names it, and for a change.
    pub squash_of: Option<[u8; 32]>,
    /// The id loreserver knows the person by, whose own locks do not stand against the push.
    pub person: String,
    /// No push is started after it.
    pub start_by: Instant,
    /// How long an answer is waited for once the push was sent.
    pub answer_within: Duration,
}

/// What a revision has to be.
#[derive(Clone, Copy, Debug)]
enum Kind {
    /// Two parents, the second of them the source head.
    Merge,
    /// One parent, built from this source head.
    Squash(Hash),
    /// One parent and no source.
    Change,
}

impl Kind {
    fn of_merge(push: &Push) -> Kind {
        push.squash_of.map_or(Kind::Merge, |source| Kind::Squash(source.into()))
    }
}

/// The revision the target branch holds after a push: the pushed one, unless loreserver renumbered it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landed {
    pub revision: [u8; 32],
    pub number: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum PushError {
    /// Nothing was sent, so this push cannot have landed.
    #[error("not pushed: {0}")]
    NotSent(PushRefusal),
    /// loreserver refused the push by name. A lost connection sends a push again, and this may be the
    /// answer to the second: the first may have landed, which the branch's history tells, or may still
    /// land for as long as the branch's head is the one the revision was built on.
    #[error("loreserver refused the push: {0}")]
    Refused(PushRefusal),
    /// The push may have landed or may still land.
    #[error("no clear answer to the push: {0}")]
    Unanswered(Error),
}

#[derive(Debug, thiserror::Error)]
pub enum PushRefusal {
    /// Paths the revision changes, in any spelling of their case, locked by somebody else on a branch the push checks.
    #[error("{} paths are locked", .0.len())]
    Locked(Vec<Lock>),
    /// The target's head is no longer the one the revision was built on.
    #[error("the target branch has moved")]
    Moved,
    /// The token does not carry the right to push this branch.
    #[error("no right to push: {0}")]
    NotAllowed(String),
    /// `start_by` passed before the push could be sent.
    #[error("too late to start a push")]
    TooLate,
    /// The revision is not of the kind pushed, a merge, a squash or a change, or was not built for the target branch
    /// onto `onto` with the number loreserver would take it under.
    #[error("{0}")]
    NotAMerge(String),
    #[error(transparent)]
    Failed(#[from] Error),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Lock {
    /// As its holder spelled it.
    pub path: String,
    /// The id loreserver knows the holder by.
    pub owner: String,
    pub branch: [u8; 16],
}

impl Repository {
    /// Pushes a merge, an update or a squash: exactly `push.revision`, never forced and never merged by loreserver. Pushing a revision
    /// that is the head already succeeds. Dropping the future after the push was sent leaves it open
    /// whether it lands.
    pub async fn push_merge(&self, push: &Push) -> Result<Landed, PushError> {
        self.push(push, Kind::of_merge(push)).await
    }

    /// [`Repository::push_merge`] for a revision of [`Repository::build_change`] or [`Repository::build_replay`].
    pub async fn push_change(&self, push: &Push) -> Result<Landed, PushError> {
        self.push(push, Kind::Change).await
    }

    async fn push(&self, push: &Push, kind: Kind) -> Result<Landed, PushError> {
        LORE_CONTEXT
            .scope(
                self.context.clone(),
                Box::pin(async {
                    match timeout_at(push.start_by, self.check_push(push, kind)).await {
                        Ok(checked) => checked.map_err(PushError::NotSent)?,
                        Err(_) => return Err(PushError::NotSent(PushRefusal::TooLate)),
                    }
                    if Instant::now() >= push.start_by {
                        return Err(PushError::NotSent(PushRefusal::TooLate));
                    }
                    self.send_push(push).await
                }),
            )
            .await
    }

    /// Everything that can refuse the push before it is sent.
    async fn check_push(&self, push: &Push, kind: Kind) -> Result<(), PushRefusal> {
        if matches!(kind, Kind::Change) && (push.source_branch.is_some() || push.squash_of.is_some()) {
            return Err(PushRefusal::NotAMerge("a change has no source".to_owned()));
        }
        let remote = self.remote_revisions().await?;
        let target = remote
            .branch_query(Some(push.target_branch.into()), None)
            .await
            .map_err(|e| error(e, &self.token))?;
        if target.deleted {
            return Err(Error::NotFound(format!("{} is deleted", target.id)).into());
        }
        let head = target.latest;
        let revision = Hash::from(push.revision);
        if head == revision {
            return Ok(());
        }
        if head != Hash::from(push.onto) {
            return Err(PushRefusal::Moved);
        }
        let built = self.state(revision).await?;
        let [first, second] = built.parents();
        let (name, source_head, shaped) = match kind {
            Kind::Merge => ("merge", second, !second.is_zero()),
            Kind::Squash(source) => ("squash", source, second.is_zero() && !source.is_zero()),
            Kind::Change => ("change", Hash::default(), second.is_zero()),
        };
        let (first, source) = tokio::try_join!(self.state(first), self.state(source_head))?;
        // loreserver numbers a revision above its parents, and stores one numbered otherwise as another revision.
        let above = match kind {
            Kind::Merge => source.revision_number(),
            Kind::Squash(_) | Kind::Change => 0,
        };
        let number = first.revision_number().max(above) + 1;
        if first.revision() != head || !shaped || source.revision() != source_head || built.revision_number() != number
        {
            return Err(PushRefusal::NotAMerge(format!(
                "{revision} is no {name} onto {head} with the number {number}"
            )));
        }
        // Two branches can have one head, a new branch and its parent above all, which the checks above cannot tell.
        let made_for = built.recorded_branch(self.lore.clone()).await;
        let made_for = made_for.map_err(|e| failure!(self, "the branch of the revision", e))?;
        if made_for != push.target_branch.into() {
            return Err(PushRefusal::NotAMerge(format!(
                "{revision} was built for the branch {made_for}"
            )));
        }
        let locks = self.foreign_locks(push).await?;
        if locks.is_empty() {
            return Ok(());
        }
        let pushed = Touched::by(&self.changes(&first, &built).await?);
        let (mut held, others): (Vec<Lock>, Vec<Lock>) = locks.into_iter().partition(|lock| pushed.has(&lock.path));
        // A lock on the source names a file as the source does, which the target may have moved.
        let mut others = others
            .into_iter()
            .filter(|lock| Some(lock.branch) == push.source_branch)
            .peekable();
        if let (Some(source_branch), Some(_)) = (push.source_branch, others.peek()) {
            let base = branch::resolve_diff3_base(
                self.lore.clone(),
                source_branch.into(),
                source.revision(),
                push.target_branch.into(),
                first.revision(),
            )
            .await
            .map_err(|e| failure!(self, "the common revision", e))?;
            let mut changes = self.changes(&self.state(base).await?, &source).await?;
            changes.retain(|change| files(change).any(|file| pushed.files.contains(&file)));
            let on_source = Touched::by(&changes);
            held.extend(others.filter(|lock| on_source.has(&lock.path)));
        }
        if held.is_empty() {
            return Ok(());
        }
        held.sort();
        Err(PushRefusal::Locked(held))
    }

    pub(crate) async fn changes(&self, from: &Arc<State>, to: &Arc<State>) -> Result<Vec<NodeChange>, Error> {
        let (from, to) = (from.clone(), to.clone());
        state::diff_collect(self.lore.clone(), from, self.lore.clone(), to, None, FilterMode::View)
            .await
            .map_err(|e| failure!(self, "the changes of the revision", e))
    }

    /// The locks somebody else holds on the target and, when the push names it, the source branch.
    async fn foreign_locks(&self, push: &Push) -> Result<Vec<Lock>, Error> {
        let reading = async {
            let locks = self.lore.remote().await?.lock(self.lore.id).await?;
            let of_source = async {
                match push.source_branch {
                    Some(branch) => locks.query(Some(branch.into()), None, None).await,
                    None => Ok(Vec::new()),
                }
            };
            tokio::try_join!(locks.query(Some(push.target_branch.into()), None, None), of_source)
        };
        let (target, source) = reading.await.map_err(|e| error(e, &self.token))?;
        Ok(target
            .into_iter()
            .chain(source)
            .filter(|lock| lock.owner != push.person)
            .map(|lock| Lock {
                path: lock.resource.description,
                owner: lock.owner,
                branch: lock.resource.branch.into(),
            })
            .collect())
    }

    pub(crate) async fn send_push(&self, push: &Push) -> Result<Landed, PushError> {
        let sending = async {
            let remote = match self.remote_revisions().await {
                Ok(remote) => remote,
                Err(e) => return Err(PushError::NotSent(e.into())),
            };
            remote
                .branch_push(push.target_branch.into(), push.revision.into(), false, false)
                .await
                .map_err(|e| self.push_error(e))
        };
        let Ok(answer) = timeout(push.answer_within, sending).await else {
            return Err(PushError::Unanswered(Error::Unavailable(
                "no answer in time".to_owned(),
            )));
        };
        let answer = answer?;
        // loreserver declines with the number 0 when the head is no parent of the revision.
        if answer.revision_number == 0 {
            return Err(PushError::Refused(PushRefusal::Moved));
        }
        Ok(Landed {
            revision: answer.revision.into(),
            number: answer.revision_number,
        })
    }

    #[cfg(test)]
    pub(crate) async fn check_push_scoped(&self, push: &Push) -> Result<(), PushRefusal> {
        let checking = Box::pin(self.check_push(push, Kind::of_merge(push)));
        LORE_CONTEXT.scope(self.context.clone(), checking).await
    }

    #[cfg(test)]
    pub(crate) async fn send_push_scoped(&self, push: &Push) -> Result<Landed, PushError> {
        let sending = Box::pin(self.send_push(push));
        LORE_CONTEXT.scope(self.context.clone(), sending).await
    }

    /// Only an answer loreserver gives before it moves the branch is a refusal. Lore's crates hand on
    /// a hook's refusal and an internal failure alike, so both leave the push unanswered.
    fn push_error(&self, e: BranchPushError) -> PushError {
        let text = without(&self.token, &e.to_string());
        if e.is_branch_advanced() {
            PushError::Refused(PushRefusal::Moved)
        } else if e.is_not_authorized() || e.is_not_authenticated() {
            PushError::Refused(PushRefusal::NotAllowed(text))
        } else if e.is_not_found() || e.is_address_not_found() {
            PushError::Refused(Error::NotFound(text).into())
        } else {
            PushError::Unanswered(Error::Unavailable(text))
        }
    }
}

/// What changes touch, with the paths folded as Lore folds them to find a file: a lock is kept as its
/// holder typed it, which finds the file in any case.
struct Touched {
    /// Of a folder added, moved or deleted whole, every file is a change of its own.
    paths: HashSet<String>,
    files: HashSet<Context>,
}

impl Touched {
    fn by(changes: &[NodeChange]) -> Touched {
        let mut touched = Touched {
            paths: HashSet::new(),
            files: changes.iter().flat_map(files).collect(),
        };
        for path in changes
            .iter()
            .flat_map(|change| [Some(change.path()), change.relocated_from()])
        {
            touched
                .paths
                .extend(path.map(|path| path.as_lowercase_str().to_owned()));
        }
        touched
    }

    /// Whether `path` is touched. As in Lore a lock on a folder is one on that path alone: it does not
    /// stand for the files below.
    fn has(&self, path: &str) -> bool {
        let folded = RelativePath::new_from_initial_path(path)
            .map_or_else(|_| path.to_lowercase(), |path| path.as_lowercase_str().to_owned());
        self.paths.contains(&folded)
    }
}

/// The ids of the file `change` is of, which a move keeps.
fn files(change: &NodeChange) -> impl Iterator<Item = Context> {
    [change.from.address.context, change.to.address.context]
        .into_iter()
        .filter(|file| !file.is_zero())
}
