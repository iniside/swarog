//! What the portal makes of an entry in a linked repository (D11 Q16). `RevisionTree` and
//! `RevisionDiff` announce each repository a link reaches with a `DiffPartition`: its stream index
//! and the partition bytes, which are that repository's 16-byte id (loreserver's `PartitionTable`
//! sends `Bytes::from(RepositoryId)`, and Lore's `RepositoryId` is its `Partition`). A node,
//! tree revision, diff change or conflict half names that index in `link_repository_index`; 0 is
//! the request's own repository and is never announced.
//!
//! The portal never shows content from a linked repository and never calls with a linked partition:
//! a LINK-typed entry (the mount itself) becomes a [`Link`] to the repository it names, and any
//! other entry that [`is_linked`] is dropped.

use std::collections::HashMap;

use lore_wire::lore::thin_client::v1::{DiffConflict, DiffPartition, NodeType};

use super::RepositoryId;

/// Whether an entry whose `link_repository_index` is `index` lives in a linked repository: the
/// one test every stream applies.
pub(crate) fn is_linked(index: u32) -> bool {
    index != 0
}

/// Whether either half of `conflict` lives in a linked repository.
pub(crate) fn conflict_is_linked(conflict: &DiffConflict) -> bool {
    conflict.change_from.iter().chain(&conflict.change_to).any(|change| is_linked(change.link_repository_index))
}

/// A link mount, shown as a link and never read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Link {
    /// The mount's path in this repository.
    pub(crate) path: String,
    /// The repository the link names; the view links to its page and names it from the user's
    /// `RepositoryList` when it is there. `None` when the stream announced no 16-byte id for the
    /// index: the view shows the folder name with a "linked from another repository" note.
    pub(crate) repository: Option<RepositoryId>,
    /// The link follows its parent's branch rather than a pinned revision.
    pub(crate) tracking: bool,
}

/// What one streamed entry is to the portal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// An entry of this repository, read like any other.
    Own,
    /// A link mount: shown as a [`Link`].
    Link,
    /// Content of a linked repository: dropped.
    Hidden,
}

/// The kind of an entry of `node_type` (a `NodeType` value) whose `link_repository_index` is
/// `index`.
pub(crate) fn kind(node_type: i32, index: u32) -> Kind {
    if node_type == NodeType::Link as i32 {
        Kind::Link
    } else if is_linked(index) {
        Kind::Hidden
    } else {
        Kind::Own
    }
}

/// One stream's partition table: each announced index and the repository it names.
pub(crate) struct Partitions {
    own: RepositoryId,
    linked: HashMap<u32, RepositoryId>,
}

impl Partitions {
    /// The table of a stream on `own`, the repository the request named (index 0).
    pub(crate) fn new(own: RepositoryId) -> Partitions {
        Partitions { own, linked: HashMap::new() }
    }

    /// Records `announcement`; partition bytes that are no 16-byte id leave its index unnamed.
    pub(crate) fn announce(&mut self, announcement: &DiffPartition) {
        match <[u8; 16]>::try_from(announcement.link_partition.as_ref()) {
            Ok(id) => {
                self.linked.insert(announcement.index, RepositoryId(id));
            }
            Err(_) => tracing::warn!(index = announcement.index, "loreserver announced a partition that is no id"),
        }
    }

    /// The link mounted at `path` whose `link_repository_index` is `index`.
    pub(crate) fn link(&self, path: String, index: u32, tracking: bool) -> Link {
        let repository = if is_linked(index) { self.linked.get(&index).copied() } else { Some(self.own) };
        Link { path, repository, tracking }
    }
}
