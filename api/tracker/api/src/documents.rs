use serde::{Deserialize, Serialize};

/// The largest document body, in bytes (512 KiB).
pub const MAX_DOC_BODY_BYTES: usize = 524288;

/// Item keys a document body links as [`crate::LINK_ADDRESSES`]; later ones are not linked.
pub const MAX_DOC_MENTIONS: usize = 200;

/// The most steps one [`crate::Items::sync_document`] takes.
pub const MAX_DOC_STEPS: usize = 200;

/// The document types the tracker seeds, in position order.
pub const DOC_TYPES: [&str; 3] = ["plan", "research", "reference"];

/// The statuses a document holds; [`crate::Items::sync_document`] creates one as `draft` and never writes it,
/// [`crate::Items::set_document_status`] sets it.
pub const DOC_STATUSES: [&str; 4] = ["draft", "waiting for approval", "in progress", "done"];

/// Bytes of a document slug: a lowercase ASCII letter or digit, then lowercase letters, digits or dashes.
pub const MAX_SLUG_BYTES: usize = 256;

/// A step of a document as [`crate::Items::sync_document`] takes it. `id` is digits without a leading zero and at
/// most one lowercase letter (`3`, `3a`); `key` is the item key the file names for the step's task, empty for none. `start` and
/// `end` are the byte offsets of the step's text in the body. `tags` are the tags of the step's heading, at most
/// [`MAX_STEP_TAGS`], each 1 to [`MAX_TAG_BYTES`] ASCII letters, digits, `.`, `_` or `-`; a plan step has at least one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocStep {
    pub id: String,
    pub key: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// The most tags of one step.
pub const MAX_STEP_TAGS: usize = 8;

/// Bytes of one step tag.
pub const MAX_TAG_BYTES: usize = 32;

/// The most `##` sections one [`crate::Items::sync_document`] takes, the `Steps` section included.
pub const MAX_DOC_SECTIONS: usize = 64;

/// A `##` section of a plan as [`crate::Items::sync_document`] takes it: its title and its body without the blank
/// lines around it. The section titled `Steps` holds the text before the first step and marks where the steps go.
/// Titles are unique, 1 to [`crate::MAX_TITLE_BYTES`]; the bodies of a plan's sections are at most
/// [`MAX_DOC_BODY_BYTES`] together (titles do not count).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocSection {
    pub title: String,
    pub body: String,
}

/// The most commits [`crate::Items::get_document`] answers.
pub const MAX_DOC_COMMITS: usize = 50;

/// The most revisions one [`crate::Items::document_revisions`] page holds; each carries a whole body. The budget:
/// 4 bodies of at most 512 KiB, each byte at most 6 once JSON-escaped (a control character as `\u00XX`), are 12 MiB,
/// under the edge's 16 MiB frame (`edge::MAX_FRAME`), so a page crosses the split.
pub const MAX_REVISION_PAGE: i64 = 4;

/// Bytes of a [`crate::Items::list_documents`] `doc_type` filter, the `tracker.doc_types` name cap.
pub const MAX_DOC_TYPE_BYTES: usize = 64;

/// A document as [`crate::Items::get_document`] answers it. Users are handles, a purged one shown as at
/// [`crate::Item`]. Times are UTC RFC 3339 with microseconds.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub slug: String,
    pub doc_type: String,
    pub status: String,
    pub title: String,
    /// The current body.
    pub body: String,
    pub version: i64,
    pub created_by: String,
    /// Who synced the current version.
    pub updated_by: String,
    /// Empty when the current version was synced for no one else.
    pub on_behalf_of: String,
    pub model: String,
    pub created_at: String,
    pub updated_at: String,
    /// The newest status change; none while the document holds the status it was created with.
    #[serde(default)]
    pub status_change: Option<DocumentStatusChange>,
    /// The plan is stored structured: `body` is composed from its parts, so a text edit of a step task shows in it
    /// without a new `version`. False for a legacy plan and for any other document, whose `body` is the stored one.
    #[serde(default)]
    pub structured: bool,
}

/// A change of a document's status by [`crate::Items::set_document_status`]. Users are handles as at [`Document`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentStatusChange {
    pub from_status: String,
    pub status: String,
    pub changed_by: String,
    /// Empty when the change was made for no one else.
    pub on_behalf_of: String,
    pub model: String,
    pub changed_at: String,
}

/// A step of a document and its `task` item, as [`crate::Items::get_document`] answers it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentStep {
    pub id: String,
    /// The key of the step's task.
    pub key: String,
    /// The task's title, `<id>: <title>`.
    pub title: String,
    pub state: String,
    /// The handle the task is claimed for, if any.
    pub claimed_for: Option<String>,
    /// The step's place in the plan, from 1; none for a step gone from the plan and for a legacy plan's steps.
    #[serde(default)]
    pub position: Option<i64>,
    /// The tags of the step's heading; none for a step gone from the plan and for a legacy plan's steps.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The task's text was changed by `set_fields` after the plan last moved to `in progress`.
    #[serde(default)]
    pub edited_after_approval: bool,
}

/// What [`crate::ItemDetail::plan_step`] says of a plan step's task: where it sits in its plan.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemPlanStep {
    /// The slug of the plan.
    pub document: String,
    /// The step id (`3`, `3a`).
    pub step_id: String,
    /// The plan's current version.
    #[serde(default)]
    pub version: i64,
    /// As [`DocumentStep::position`].
    #[serde(default)]
    pub position: Option<i64>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// As [`DocumentStep::edited_after_approval`].
    #[serde(default)]
    pub edited_after_approval: bool,
}

/// An item addressed by a document (`addresses` link), as [`crate::Items::get_document`] answers it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentAddress {
    pub key: String,
    pub title: String,
    pub state: String,
}

/// What [`crate::Items::get_document`] answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentDetail {
    pub document: Document,
    /// Every step, in step order.
    pub steps: Vec<DocumentStep>,
    /// The newest [`MAX_DOC_COMMITS`] commits of the document, newest first.
    pub commits: Vec<crate::CommitSummary>,
    /// Older commits exist.
    pub more_commits: bool,
    /// Readable items this document links to with `addresses`.
    #[serde(default)]
    pub addresses: Vec<DocumentAddress>,
    /// The newest [`crate::MAX_SHOWN`] decisions recorded on this document, oldest first.
    #[serde(default)]
    pub decisions: Vec<crate::Decision>,
    /// Older decisions exist.
    #[serde(default)]
    pub more_decisions: bool,
}

/// A document as [`crate::Items::list_documents`] lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentSummary {
    pub slug: String,
    pub doc_type: String,
    pub status: String,
    pub title: String,
    pub version: i64,
    pub updated_at: String,
    #[serde(default)]
    pub steps_total: i64,
    #[serde(default)]
    pub steps_done: i64,
}

/// One page of [`crate::Items::list_documents`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentPage {
    pub documents: Vec<DocumentSummary>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
}

/// A stored revision of a document. Users are shown as in [`Document`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentRevision {
    pub version: i64,
    pub title: String,
    pub body: String,
    pub author: String,
    pub on_behalf_of: String,
    pub model: String,
    pub at: String,
}

/// One page of [`crate::Items::document_revisions`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevisionPage {
    pub revisions: Vec<DocumentRevision>,
    /// The cursor of the next page; empty on the last.
    pub next: String,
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
