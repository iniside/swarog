//! The link vocabulary: the kinds a link has, what its ends may be, the pairs allowed and what wrote it.

pub const LINK_DUPLICATES: &str = "duplicates";
pub const LINK_BLOCKS: &str = "blocks";
pub const LINK_MENTIONS: &str = "mentions";
pub const LINK_DISCOVERED_FROM: &str = "discovered-from";
pub const LINK_ORIGINATES_FROM: &str = "originates-from";
/// A link from an item to the revision or merge request that names it, written only from a push
/// ([`SOURCE_COMMIT`]) or a merge request ([`SOURCE_REVIEW`]); [`crate::Items::link`] refuses it, [`crate::Items::unlink`]
/// removes one.
pub const LINK_IMPLEMENTED_BY: &str = "implemented-by";
/// A link from a plan step's task item to its document, written by a document sync ([`SOURCE_SYNC`]) only.
pub const LINK_PART_OF: &str = "part-of";
/// A link from a document to an item its body names ([`SOURCE_MENTION`]), written by a document sync only.
pub const LINK_ADDRESSES: &str = "addresses";
/// A link from an item to the milestone it is on ([`OBJECT_MILESTONE`]), at most one per item, written only by
/// [`crate::Items::create_item`], [`crate::Items::set_item_milestone`] and [`crate::Items::merge_items`].
pub const LINK_MILESTONE: &str = "milestone";
/// Every link kind.
pub const LINK_KINDS: [&str; 9] = [
    LINK_DUPLICATES,
    LINK_BLOCKS,
    LINK_MENTIONS,
    LINK_DISCOVERED_FROM,
    LINK_ORIGINATES_FROM,
    LINK_IMPLEMENTED_BY,
    LINK_PART_OF,
    LINK_ADDRESSES,
    LINK_MILESTONE,
];

/// An item of the tracker, named by its key.
pub const OBJECT_ITEM: &str = "item";
pub const OBJECT_LORE_REVISION: &str = "lore-revision";
pub const OBJECT_LORE_REVIEW: &str = "lore-review";
pub const OBJECT_GIT_COMMIT: &str = "git-commit";
/// A document of the tracker, stored by id and shown by its slug.
pub const OBJECT_DOCUMENT: &str = "document";
/// A milestone of the item's project, stored by id ([`crate::Milestone`]).
pub const OBJECT_MILESTONE: &str = "milestone";
/// Every kind a link end may be: an item, a document, a milestone, or an external value stored as given and
/// never resolved.
pub const OBJECT_KINDS: [&str; 6] = [
    OBJECT_ITEM,
    OBJECT_LORE_REVISION,
    OBJECT_LORE_REVIEW,
    OBJECT_GIT_COMMIT,
    OBJECT_DOCUMENT,
    OBJECT_MILESTONE,
];
/// Every (from kind, link kind, to kind) a link with a document end takes. A document sync writes them;
/// [`crate::Items::link`] and [`crate::Items::unlink`] refuse their kinds, which no pair of [`LINK_PAIRS`] names.
pub const DOC_LINK_PAIRS: [(&str, &str, &str); 2] = [
    (OBJECT_ITEM, LINK_PART_OF, OBJECT_DOCUMENT),
    (OBJECT_DOCUMENT, LINK_ADDRESSES, OBJECT_ITEM),
];
/// Every (link kind, `to` kind) a link from an item may take.
pub const LINK_PAIRS: [(&str, &str); 13] = [
    (LINK_DUPLICATES, OBJECT_ITEM),
    (LINK_BLOCKS, OBJECT_ITEM),
    (LINK_MENTIONS, OBJECT_ITEM),
    (LINK_DISCOVERED_FROM, OBJECT_ITEM),
    (LINK_ORIGINATES_FROM, OBJECT_LORE_REVISION),
    (LINK_ORIGINATES_FROM, OBJECT_LORE_REVIEW),
    (LINK_ORIGINATES_FROM, OBJECT_GIT_COMMIT),
    (LINK_MENTIONS, OBJECT_LORE_REVISION),
    (LINK_MENTIONS, OBJECT_LORE_REVIEW),
    (LINK_MENTIONS, OBJECT_GIT_COMMIT),
    (LINK_IMPLEMENTED_BY, OBJECT_LORE_REVISION),
    (LINK_IMPLEMENTED_BY, OBJECT_LORE_REVIEW),
    (LINK_MILESTONE, OBJECT_MILESTONE),
];

/// A link written by [`crate::Items::link`].
pub const SOURCE_MANUAL: &str = "manual";
/// A link written for an item key in an item body or a comment.
pub const SOURCE_MENTION: &str = "mention";
/// A link written by the tracker for what it discovered.
pub const SOURCE_DISCOVERED: &str = "discovered";
/// A link written for an item key in the message of a pushed revision.
pub const SOURCE_COMMIT: &str = "commit";
/// A link written for an item key in a merge request's title or description.
pub const SOURCE_REVIEW: &str = "review";
/// A part-of link written by a document sync.
pub const SOURCE_SYNC: &str = "sync";
