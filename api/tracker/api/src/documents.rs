use serde::{Deserialize, Serialize};

/// The largest document body, in bytes (512 KiB).
pub const MAX_DOC_BODY_BYTES: usize = 524288;

/// Item keys a document body links as [`crate::LINK_ADDRESSES`]; later ones are not linked.
pub const MAX_DOC_MENTIONS: usize = 200;

/// The most steps one [`crate::Items::sync_document`] takes.
pub const MAX_DOC_STEPS: usize = 200;

/// The document types the tracker seeds, in position order.
pub const DOC_TYPES: [&str; 3] = ["plan", "research", "reference"];

/// The statuses a document's file declares.
pub const DOC_STATUSES: [&str; 4] = ["draft", "waiting for approval", "in progress", "done"];

/// Bytes of a document slug: a lowercase ASCII letter or digit, then lowercase letters, digits or dashes.
pub const MAX_SLUG_BYTES: usize = 256;

/// A step of a document as [`crate::Items::sync_document`] takes it. `id` is digits without a leading zero and at
/// most one lowercase letter (`3`, `3a`); `key` is the item key the file names for the step's task, empty for none. `start` and
/// `end` are the byte offsets of the step's text in the body.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocStep {
    pub id: String,
    pub key: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
}

/// A step and the key of its task.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepTask {
    pub id: String,
    pub key: String,
}

/// What [`crate::Items::sync_document`] answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentSynced {
    /// The document version the file now matches.
    pub version: i64,
    /// Every step of the request, in its order.
    pub steps: Vec<StepTask>,
    /// The keys of the tasks of steps gone from the file, now obsolete.
    pub obsoleted: Vec<String>,
    /// The keys of the tasks of steps gone from the file left in needs-decision.
    pub kept: Vec<String>,
}
