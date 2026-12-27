//! Building a revision that undoes another revision on a branch head or repeats it there, as `lore revision revert` and
//! `lore revision cherry-pick` do in a working copy. As for a merge, the revision and what is new in it are on
//! loreserver when it is answered, and no branch holds it yet.

use lore_base::runtime::LORE_CONTEXT;
use lore_base::types::Hash;
use lore_revision::metadata;
use lore_revision::revision::{self, DiffItem, DiffResult, LinkSettlement, MergesAcross};
use lore_revision::state::{State, StateError};
use lore_revision::util::collect_stream::collect_stream_with_summary;

use crate::merge::{clashes, forget_revision, paths, revision_metadata};
use crate::{compare, failure, Branch, BuildError, Built, Clash, ClashKind, Error, Repository};

/// A revision to undo or to repeat. The head is taken as given, not read again.
#[derive(Clone, Debug)]
pub struct Replay {
    pub direction: Direction,
    /// What it changed is taken against its first parent, also for a merge.
    pub revision: [u8; 32],
    /// The branch the new revision is for, with the head to build it on.
    pub onto: Branch,
    /// The id loreserver knows the person by, recorded as author and committer.
    pub person: String,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Revert,
    CherryPick,
}

/// A revision loreserver holds and no branch does, to push with [`Repository::push_change`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replayed {
    pub built: Built,
    pub original: Original,
}

/// The undone or repeated revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Original {
    pub number: u64,
    /// The id loreserver knows its author by, where it records one.
    pub author: Option<String>,
    pub message: String,
}

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    /// The head already is as the new revision would make it.
    #[error("there is nothing to change")]
    NothingToChange,
    /// Nothing is before the revision, so it changed nothing that could be undone or repeated.
    #[error("the first revision of a repository")]
    FirstRevision,
    /// This repository holds no such revision.
    #[error("no such revision")]
    UnknownRevision,
    /// This process builds as many revisions, or compares as many texts, as it may at once; the same call may succeed a
    /// moment later.
    #[error("too many revisions are being built")]
    Busy,
    /// What has to be settled in a working copy, sorted by path and never empty.
    #[error("{} paths cannot be changed here", .0.len())]
    Clashes(Vec<Clash>),
    #[error(transparent)]
    Failed(#[from] Error),
}

impl From<BuildError> for ReplayError {
    fn from(e: BuildError) -> ReplayError {
        match e {
            BuildError::NothingToMerge => ReplayError::NothingToChange,
            BuildError::Busy => ReplayError::Busy,
            BuildError::Clashes(clashes) => ReplayError::Clashes(clashes),
            BuildError::Failed(e) => ReplayError::Failed(e),
            BuildError::NoCommonHistory => ReplayError::Failed(Error::Unavailable(e.to_string())),
        }
    }
}

impl Repository {
    /// What a message about `revision` can name, read before one is built.
    pub async fn original(&self, revision: [u8; 32]) -> Result<Original, ReplayError> {
        let reading = async { self.original_of(&*self.replayed(revision).await?).await };
        LORE_CONTEXT.scope(self.context.clone(), Box::pin(reading)).await
    }

    /// Builds and uploads a revision on `replay.onto.head`, its one parent. Dropping the future stops it, but for a
    /// comparison of texts that runs; what was uploaded by then stays on loreserver, held by no branch.
    pub async fn build_replay(&self, replay: &Replay) -> Result<Replayed, ReplayError> {
        let _permit = compare::permit(&compare::BUILDING).await?;
        // Boxed: Lore's futures are large, and the caller's would carry them.
        LORE_CONTEXT
            .scope(self.context.clone(), Box::pin(self.replay(replay)))
            .await
    }

    async fn replay(&self, replay: &Replay) -> Result<Replayed, ReplayError> {
        let replayed = self.replayed(replay.revision).await?;
        let original = self.original_of(&replayed).await?;
        let (after, before) = (replayed.revision(), replayed.parent_self());
        if before.is_zero() {
            return Err(ReplayError::FirstRevision);
        }
        let (base, source, origin) = match replay.direction {
            Direction::Revert => (after, before, metadata::REVERTED_FROM),
            Direction::CherryPick => (before, after, metadata::CHERRY_PICKED_FROM),
        };
        let head = Hash::from(replay.onto.head);
        if source == head {
            return Err(ReplayError::NothingToChange);
        }
        // Before the comparison, which holds no moved pin of a link.
        let linked = self.changed_links(base, source).await?;
        if !linked.is_empty() {
            return Err(ReplayError::Clashes(clashes(linked, ClashKind::Link)));
        }
        let changes = self.settled(self.compared(base, source, head).await?).await?;

        let source = self.state(source).await?;
        forget_revision(&source, &changes);
        let mut metadata = revision_metadata(&replay.onto, &replay.person, &replay.message)
            .map_err(|e| failure!(self, "the revision's metadata", e))?;
        metadata
            .set_hash(origin, after)
            .map_err(|e| failure!(self, "the revision's metadata", e))?;
        let (onto, tree) = self.merged_tree(head, &source, changes, &metadata).await?;
        // The head may hold a part of the changes already, or all of them.
        let paths = paths(&self.changes(&onto, &tree).await?);
        if paths.is_empty() {
            return Err(ReplayError::NothingToChange);
        }
        self.upload(onto, tree.clone()).await?;
        Ok(Replayed {
            built: Built {
                revision: tree.revision().into(),
                number: tree.revision_number(),
                onto: replay.onto.head,
                paths,
            },
            original,
        })
    }

    async fn replayed(&self, revision: [u8; 32]) -> Result<std::sync::Arc<State>, ReplayError> {
        if revision == [0; 32] {
            return Err(ReplayError::UnknownRevision);
        }
        self.state(revision.into()).await.map_err(|e| match e {
            Error::NotFound(_) => ReplayError::UnknownRevision,
            e => e.into(),
        })
    }

    async fn original_of(&self, revision: &State) -> Result<Original, ReplayError> {
        let metadata = revision.revision_metadata(self.lore.clone()).await;
        let metadata = metadata.map_err(|e| failure!(self, "the revision's metadata", e))?;
        Ok(Original {
            number: revision.revision_number(),
            author: metadata.created_by,
            message: metadata.message,
        })
    }

    /// The changes from `base` to `source` against those from `base` to `onto`.
    async fn compared(&self, base: Hash, source: Hash, onto: Hash) -> Result<DiffResult, Error> {
        let lore = self.lore.clone();
        let comparing = collect_stream_with_summary::<_, _, StateError, _>(move |found| {
            revision::diff3_with_source_cap(
                lore,
                base,
                source,
                onto,
                None,
                true,
                None,
                None,
                None,
                // Otherwise Lore drops a conflict where a merge brought the other side's branch in since. That is right
                // for a merge, but here that merge brought the very change this undoes or repeats.
                MergesAcross::NoneAboveBase,
                LinkSettlement::Tree,
                found,
            )
        });
        let (_, items) = comparing.await.map_err(|e| failure!(self, "the comparison", e))?;
        let mut diff = DiffResult::default();
        for item in items {
            match item {
                DiffItem::Change(change) => diff.changes.push(change),
                DiffItem::Conflict(pair) => diff.conflicts.push(*pair),
                DiffItem::CarriedFolder(folder) => diff.carried_folders.push(*folder),
                // Only a comparison of branches merges texts itself.
                DiffItem::Resolved(pair) => diff.changes.push(pair.1),
            }
        }
        Ok(diff)
    }
}
