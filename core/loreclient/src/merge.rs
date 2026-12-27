//! Building the merge of one branch into another as `lore branch merge` builds it, but in memory and
//! with everything it cannot settle refused by name. The revision and what is new in it are on
//! loreserver when it is answered; no branch holds it yet. A squash is that revision with the target
//! head as its only parent.

use std::collections::BTreeSet;
use std::sync::Arc;

use futures::TryStreamExt as _;
use lore_base::runtime::LORE_CONTEXT;
use lore_base::types::{Address, Hash};
use lore_revision::change::{self, NodeChange};
use lore_revision::link::{link_pins_by_path, LinkAtPath};
use lore_revision::metadata::{self, Metadata};
use lore_revision::node::{Node, NodeFlags, NodeIDExt};
use lore_revision::repository::RepositoryContext;
use lore_revision::revision::DiffResult;
use lore_revision::state::{collect_new_fragments, Content, State};
use lore_revision::util::request_tracker::StoreRequestTracker;
use lore_revision::{branch, commit, immutable, infer};
use lore_transport::quic::storage_service::QueryStatus;

use crate::compare::{self, Compared};
use crate::{error, failure, Branch, Error, Repository};

/// The largest side of a file both branches changed that is merged as text. A larger one is left to
/// its author, as is one [`compare`] finds too costly.
const TEXT_SIDE_MAX: u64 = 1024 * 1024;

/// How many addresses one question to loreserver names, as a push of Lore's own asks.
const ASKED_AT_ONCE: usize = 1000;
const UPLOADS_AT_ONCE: usize = 16;

/// A merge to build. Both heads are taken as given, not read again.
#[derive(Clone, Debug)]
pub struct Merge {
    pub source: Branch,
    pub target: Branch,
    /// The id loreserver knows the person by, recorded as author, committer and merger.
    pub person: String,
    pub message: String,
    /// Builds the same tree as a plain commit on the target: the source is no parent and nobody its merger.
    pub squash: bool,
}

/// A merge or squash revision loreserver holds and no branch does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Built {
    pub revision: [u8; 32],
    /// The number loreserver gives it: one above the higher of its parents, for a squash above the target head.
    pub number: u64,
    /// The head of the target branch it was built on, its first parent.
    pub onto: [u8; 32],
    /// The paths it changes on the target, sorted; of a moved file or folder both the old and the new.
    pub paths: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// The target already holds everything of the source.
    #[error("the target already holds the source")]
    NothingToMerge,
    /// The branches share no revision a merge could start from.
    #[error("the branches have no common history")]
    NoCommonHistory,
    /// This process builds as many merges, or compares as many texts, as it may at once. Nothing is
    /// wrong with the merge: the same call may succeed a moment later.
    #[error("too many merges are being built")]
    Busy,
    /// What the author has to settle in a working copy, sorted by path and never empty.
    #[error("{} paths cannot be merged here", .0.len())]
    Clashes(Vec<Clash>),
    #[error(transparent)]
    Failed(#[from] Error),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Clash {
    pub path: String,
    pub kind: ClashKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClashKind {
    /// Both branches changed the same lines, or one changed what the other deleted, moved or replaced.
    Conflict,
    /// Both branches changed a file that is no text, or one too large or too different to merge as text.
    Binary,
    /// The source changes a link to another repository, or both branches meet at one.
    Link,
}

impl Repository {
    /// Builds and uploads the merge of `merge.source` into `merge.target`. Dropping the future stops
    /// it, but for a comparison of texts that runs; what was uploaded by then stays on loreserver, held
    /// by no branch.
    pub async fn build_merge(&self, merge: &Merge) -> Result<Built, BuildError> {
        let _permit = compare::permit(&compare::BUILDING).await?;
        // Boxed: Lore's futures are large, and the caller's would carry them.
        LORE_CONTEXT
            .scope(self.context.clone(), Box::pin(self.build(merge)))
            .await
    }

    async fn build(&self, merge: &Merge) -> Result<Built, BuildError> {
        let lore = &self.lore;
        let (source_head, target_head) = (Hash::from(merge.source.head), Hash::from(merge.target.head));
        let (source_branch, target_branch) = (merge.source.id.into(), merge.target.id.into());
        let base = branch::resolve_diff3_base(lore.clone(), source_branch, source_head, target_branch, target_head)
            .await
            .map_err(|e| {
                if e.is_divergent() || e.is_invalid_arguments() {
                    BuildError::NoCommonHistory
                } else {
                    failure!(self, "the common revision", e).into()
                }
            })?;
        if base == source_head {
            return Err(BuildError::NothingToMerge);
        }
        // Before the comparison, which holds no moved pin of a link.
        let linked = self.changed_links(base, source_head).await?;
        if !linked.is_empty() {
            return Err(BuildError::Clashes(clashes(linked, ClashKind::Link)));
        }

        let diff = branch::diff3_collect(
            lore.clone(),
            source_branch,
            source_head,
            target_branch,
            target_head,
            None,
            true,
            false,
        )
        .await
        .map_err(|e| failure!(self, "the comparison", e))?;
        let changes = self.settled(diff).await?;

        let paths = paths(&changes);
        let source = self.state(source_head).await?;
        if merge.squash {
            forget_revision(&source, &changes);
        }
        let mut metadata = revision_metadata(&merge.target, &merge.person, &merge.message)
            .map_err(|e| failure!(self, "the revision's metadata", e))?;
        if !merge.squash {
            metadata
                .set_string(metadata::MERGED_BY, &merge.person)
                .map_err(|e| failure!(self, "the revision's metadata", e))?;
        }
        let (target, tree) = self.merged_tree(target_head, &source, changes, &metadata).await?;
        self.upload(target, tree.clone()).await?;
        Ok(Built {
            revision: tree.revision().into(),
            number: tree.revision_number(),
            onto: merge.target.head,
            paths,
        })
    }

    /// The changes of `diff` with its conflicts merged as text, or everything in it that has to be settled in a
    /// working copy.
    pub(crate) async fn settled(&self, mut diff: DiffResult) -> Result<Vec<NodeChange>, BuildError> {
        let lore = &self.lore;
        let mut clashing = BTreeSet::new();
        for change in diff.changes.iter().filter(|change| touches_link(lore, change)) {
            clashing.insert(clash(change, ClashKind::Link));
        }
        for folder in &diff.carried_folders {
            clashing.insert(clash(&folder.conflict.0, ClashKind::Link));
        }
        let mut conflicts = std::mem::take(&mut diff.conflicts);
        // The steps go to the files in the same order each time.
        conflicts.sort_by(|(one, _), (other, _)| one.path().as_str().cmp(other.path().as_str()));
        let mut steps = compare::STEPS_MAX;
        for (mut source, target) in conflicts {
            match self.settle(&mut source, &target, &mut steps).await? {
                None => diff.changes.push(source),
                Some(kind) => {
                    clashing.insert(clash(&source, kind));
                }
            }
        }
        if !clashing.is_empty() {
            return Err(BuildError::Clashes(clashing.into_iter().collect()));
        }
        Ok(diff.changes)
    }

    /// Commits `changes`, taken from `source`, on `onto` in memory. Answers `onto` and the new revision.
    pub(crate) async fn merged_tree(
        &self,
        onto: Hash,
        source: &Arc<State>,
        mut changes: Vec<NodeChange>,
        metadata: &Metadata,
    ) -> Result<(Arc<State>, Arc<State>), Error> {
        let lore = &self.lore;
        let (onto, tree) = tokio::try_join!(self.state(onto), self.state(onto))?;
        commit::merge_tree_changes(lore.clone(), tree.clone(), source, &mut changes)
            .await
            .map_err(|e| failure!(self, "the merged tree", e))?;
        tree.set_metadata_hash(
            metadata
                .serialize(lore.clone())
                .await
                .map_err(|e| failure!(self, "the revision's metadata", e))?,
        );
        let token = lore
            .try_write_token()
            .ok_or_else(|| Error::Unavailable("no write token".to_owned()))?;
        tree.serialize(lore.clone(), token)
            .await
            .map_err(|e| failure!(self, "the merge revision", e))?;
        Ok((onto, tree))
    }

    /// Puts on loreserver whatever `built` holds, `onto` does not and loreserver lacks. Lore's own writes
    /// can upload too, but answer an upload that failed like one that did not.
    pub(crate) async fn upload(&self, onto: Arc<State>, built: Arc<State>) -> Result<(), Error> {
        let lore = &self.lore;
        let tracker = Arc::new(StoreRequestTracker::default());
        let new: Vec<Address> = collect_new_fragments(lore.clone(), onto, built, true, tracker)
            .await
            .map_err(|e| failure!(self, "what the revision adds", e))?;
        let caller = self.context.globals().correlation_id.as_str();
        let opening = async { lore.remote().await?.unpinned_session_pool(lore.id, caller).await };
        let sessions = opening.await.map_err(|e| error(e, &self.token))?;
        for asked in new.chunks(ASKED_AT_ONCE) {
            let held = sessions.pick().query(asked).await.map_err(|e| error(e, &self.token))?;
            let missing = asked
                .iter()
                .zip(held.iter())
                .filter(|(_, held)| QueryStatus::from(**held) != QueryStatus::ExistFullMatch)
                .map(|(address, _)| Ok(*address));
            futures::stream::iter(missing.collect::<Vec<_>>())
                .try_for_each_concurrent(UPLOADS_AT_ONCE, async |address| {
                    let (fragment, payload) = immutable::load_raw_store_retry(lore.immutable_store(), lore.id, address)
                        .await
                        .map_err(|e| failure!(self, "what the revision adds", e))?;
                    immutable::store_raw_remote_retry(sessions.pick(), address, fragment, Some(payload))
                        .await
                        .map_err(|e| failure!(self, "the upload", e))
                })
                .await?;
        }
        Ok(())
    }

    /// The paths of the links that differ between two revisions.
    pub(crate) async fn changed_links(&self, from: Hash, to: Hash) -> Result<Vec<String>, Error> {
        let links = async |revision: Hash| {
            let state = self.state(revision).await?;
            link_pins_by_path(&state, self.lore.clone())
                .await
                .map_err(|e| failure!(self, "the links", e))
        };
        let (from, to) = tokio::try_join!(links(from), links(to))?;
        let alone = |these: &[LinkAtPath], those: &[LinkAtPath]| -> Vec<String> {
            these
                .iter()
                .filter(|link| !those.iter().any(|other| other.same_link(link)))
                .map(|link| link.path.clone())
                .collect()
        };
        let mut paths = alone(&from, &to);
        paths.extend(alone(&to, &from));
        Ok(paths)
    }

    /// Merges a file both branches changed as text into the source's change, or says why not.
    async fn settle(
        &self,
        source: &mut NodeChange,
        target: &NodeChange,
        steps: &mut u64,
    ) -> Result<Option<ClashKind>, BuildError> {
        let lore = &self.lore;
        if touches_link(lore, source) || touches_link(lore, target) {
            return Ok(Some(ClashKind::Link));
        }
        let is_file = |side: &change::NodeChangeState| {
            side.mapping.node.is_valid_node_id() && side.flags.contains(NodeFlags::File)
        };
        if !is_file(&source.to) || !is_file(&target.to) {
            return Ok(Some(ClashKind::Conflict));
        }
        let mut sides = Vec::with_capacity(3);
        for side in [&source.from, &target.to, &source.to] {
            if !is_file(side) {
                sides.push(None);
                continue;
            }
            let node = side.get_node().await.map_err(|e| failure!(self, "a file", e))?;
            // The first bytes settle most binary files before any is read whole.
            let head = immutable::stored_content(lore, &node);
            if node.size > TEXT_SIDE_MAX
                || (node.size > 0 && !infer::infer_is_diffable(&head).await.map_err(|e| self.io(&e))?)
            {
                return Ok(Some(ClashKind::Binary));
            }
            sides.push(Some(node));
        }
        let Some(mode) = change::merged_mode(source, target).filter(|_| source.path() == target.path()) else {
            return Ok(Some(ClashKind::Conflict));
        };
        let read = async |node: Option<Node>| match node.filter(|node| node.size > 0) {
            None => Ok(Vec::new()),
            Some(node) => {
                let options = immutable::read_options_from_repository(lore).with_max_content_size(node.size);
                immutable::read(lore.clone(), node.address, None, options)
                    .await
                    .map(|content| content.to_vec())
                    .map_err(|e| failure!(self, "a file's content", e))
            }
        };
        let (base, ours, theirs) = tokio::try_join!(read(sides[0]), read(sides[1]), read(sides[2]))?;
        let texts = [base, ours, theirs].map(String::from_utf8);
        let [Ok(base), Ok(ours), Ok(theirs)] = texts else {
            return Ok(Some(ClashKind::Binary));
        };
        let mut left = *steps;
        let (compared, left) = compare::blocking(&compare::COMPARING, move || {
            (compare::compare(&base, &ours, &theirs, &mut left), left)
        })
        .await?;
        *steps = left;
        let merged = match compared {
            Compared::Merged(text) => text,
            Compared::Conflict => return Ok(Some(ClashKind::Conflict)),
            Compared::TooLarge => return Ok(Some(ClashKind::Binary)),
        };
        let content = Content {
            mode,
            size: merged.len() as u64,
            address: immutable::write(
                lore.clone(),
                source.to.address.context,
                merged.into_bytes().into(),
                immutable::write_options_from_repository(lore.clone()),
            )
            .await
            .map_err(|e| failure!(self, "a merged file", e))?,
        };
        let to = source.to.mapping.clone();
        to.state
            .node_modify_staged(lore, to.node, &content)
            .await
            .map_err(|e| failure!(self, "a merged file", e))?;
        // The mode is taken from the change, the content from its node.
        source.to.mode = mode;
        Ok(None)
    }

    pub(crate) fn io(&self, e: &dyn std::fmt::Display) -> Error {
        Error::Unavailable(crate::without(&self.token, &e.to_string()))
    }
}

pub(crate) fn revision_metadata(
    branch: &Branch,
    person: &str,
    message: &str,
) -> Result<Metadata, metadata::MetadataError> {
    let mut metadata = Metadata::new();
    metadata.set_branch(branch.id.into())?;
    metadata.set_u64(metadata::TIMESTAMP, lore_revision::util::time::timestamp())?;
    metadata.set_string(metadata::MESSAGE, message)?;
    for key in [metadata::CREATED_BY, metadata::COMMITTED_BY] {
        metadata.set_string(key, person)?;
    }
    Ok(metadata)
}

/// Lore's merge takes the revision of `source` for the second parent: zero, it records none, numbers above the first
/// parent alone and leaves the source out of the files' history. It finds the metadata of a changed file on the source by
/// that same revision, so the source's states in `changes` lose it too.
pub(crate) fn forget_revision(source: &State, changes: &[NodeChange]) {
    let head = source.revision();
    for change in changes {
        let state = &change.to.mapping.state;
        if state.revision() == head {
            state.set_revision(Hash::default());
        }
    }
    source.set_revision(Hash::default());
}

fn touches_link(lore: &Arc<RepositoryContext>, change: &NodeChange) -> bool {
    change.from.is_link() || change.to.is_link() || !change.belongs_to(lore.id)
}

fn clash(change: &NodeChange, kind: ClashKind) -> Clash {
    Clash {
        path: change.path().as_str().to_owned(),
        kind,
    }
}

pub(crate) fn clashes(paths: Vec<String>, kind: ClashKind) -> Vec<Clash> {
    let sorted: BTreeSet<_> = paths.into_iter().map(|path| Clash { path, kind }).collect();
    sorted.into_iter().collect()
}

/// The paths `changes` stand at or left, sorted, each once.
pub(crate) fn paths(changes: &[NodeChange]) -> Vec<String> {
    let paths: BTreeSet<&str> = changes
        .iter()
        .flat_map(|change| [Some(change.path()), change.relocated_from()])
        .flatten()
        .map(|path| path.as_str())
        .collect();
    paths.into_iter().map(str::to_owned).collect()
}
