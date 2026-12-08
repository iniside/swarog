//! What the portal makes of an entry in a linked repository (D11 Q16, D12 Q19). `RevisionTree` and
//! `RevisionDiff` announce each repository a link reaches with a `DiffPartition`: its stream index
//! and the partition bytes, which are that repository's 16-byte id (loreserver's `PartitionTable`
//! sends `Bytes::from(RepositoryId)`, and Lore's `RepositoryId` is its `Partition`). A node,
//! tree revision, diff change or conflict half names that index in `link_repository_index`; 0 is
//! the request's own repository and is never announced.
//!
//! The portal never shows content from a linked repository and never calls with a linked partition:
//! only a LINK-typed entry (a mount) of the browsed repository becomes a [`Link`] to the repository
//! it names. Any other entry that [`is_linked`], and every entry under a mount the stream already
//! showed, is dropped, so nothing is read across a mount and a link nested in a linked repository
//! never appears ([`Partitions::admit`]).

use std::collections::HashMap;

use lore_wire::lore::thin_client::v1::{DiffConflict, DiffPartition, NodeType};

use super::RepositoryId;

/// Whether an entry whose `link_repository_index` is `index` lives in a linked repository.
pub(crate) fn is_linked(index: u32) -> bool {
    index != 0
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
    /// A link mount of this repository: shown as a [`Link`].
    Link,
    /// Content of a linked repository, or anything under a mount: dropped.
    Hidden,
}

/// One stream's view of its links: each announced index with the repository it names, and the
/// mounts admitted so far.
#[derive(Default)]
pub(crate) struct Partitions {
    linked: HashMap<u32, RepositoryId>,
    mounts: Vec<String>,
}

impl Partitions {
    /// Records `announcement`; partition bytes that are no 16-byte id leave its index unnamed.
    pub(crate) fn announce(&mut self, announcement: &DiffPartition) {
        match <[u8; 16]>::try_from(announcement.link_partition.as_ref()) {
            Ok(id) => {
                self.linked.insert(announcement.index, RepositoryId(id));
            }
            Err(_) => tracing::warn!(index = announcement.index, "loreserver announced a partition that is no id"),
        }
    }

    /// The kind of the entry at `path` of `node_type` (a `NodeType` value) whose
    /// `link_repository_index` is `index`: the one test every stream applies. An entry under a mount
    /// already admitted is [`Kind::Hidden`] whatever it says of itself (D12 Q19); a mount admitted
    /// here is remembered, so what the stream sends under it later is dropped.
    pub(crate) fn admit(&mut self, path: &str, node_type: i32, index: u32) -> Kind {
        if self.mounts.iter().any(|mount| under(path, mount)) {
            Kind::Hidden
        } else if node_type == NodeType::Link as i32 {
            self.mounts.push(path.to_string());
            Kind::Link
        } else if is_linked(index) {
            Kind::Hidden
        } else {
            Kind::Own
        }
    }

    /// Whether `conflict` is dropped whole: either half lives in a linked repository or under a
    /// mount already admitted. Half a conflict is not one.
    pub(crate) fn hides(&self, conflict: &DiffConflict) -> bool {
        conflict.change_from.iter().chain(&conflict.change_to).any(|change| {
            is_linked(change.link_repository_index) || self.mounts.iter().any(|mount| under(&change.path, mount))
        })
    }

    /// The link mounted at `path` whose `link_repository_index` is `index`. An index the stream
    /// never announced names no repository, index 0 included: a mount is never its own repository.
    pub(crate) fn link(&self, path: String, index: u32, tracking: bool) -> Link {
        Link { path, repository: self.linked.get(&index).copied(), tracking }
    }
}

/// Whether `path` lies below `mount`.
fn under(path: &str, mount: &str) -> bool {
    path.strip_prefix(mount).is_some_and(|rest| rest.starts_with('/'))
}
