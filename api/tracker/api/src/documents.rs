/// The largest document body, in bytes (512 KiB).
pub const MAX_DOC_BODY_BYTES: usize = 524288;

/// Item keys a document body links as [`crate::LINK_ADDRESSES`]; later ones are not linked.
pub const MAX_DOC_MENTIONS: usize = 200;

/// The document types the tracker seeds, in position order.
pub const DOC_TYPES: [&str; 3] = ["plan", "research", "reference"];
