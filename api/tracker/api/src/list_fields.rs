//! The item list's vocabulary: the caps of a query, the fields it filters and sorts on and the fields a page answers.

/// Bytes of a list query.
pub const MAX_QUERY_BYTES: usize = 512;
/// Whitespace-separated tokens of a list query.
pub const MAX_QUERY_TOKENS: usize = 16;
/// Bytes of a list cursor.
pub const MAX_CURSOR_BYTES: usize = 256;
/// The fields a list query filters on as `field:value`; `owner`, `delegate`, `claimed_for` and
/// `on_behalf_of` take a handle, `area` an area id or name, `milestone` a milestone title, `plan` the slug
/// of a plan document.
pub const QUERY_FIELDS: [&str; 12] = [
    "state",
    "type",
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];
/// The fields a list query excludes a value of as `-field:value`.
pub const NEGATABLE_FIELDS: [&str; 12] = QUERY_FIELDS;
/// The orders a list query names in `sort:`: newest first (the default), last updated first, and by priority
/// position with the items of no priority last. Ties run newest first.
pub const SORTS: [&str; 3] = ["new", "updated", "priority"];
/// The fields a list query names in `no:field` and `has:field`.
pub const PRESENCE_FIELDS: [&str; 10] = [
    "priority",
    "flag",
    "area",
    "owner",
    "delegate",
    "claimed_for",
    "on_behalf_of",
    "model",
    "milestone",
    "plan",
];
/// The fields of [`crate::ItemSummary`] a list may select, beside `key`, which is always there.
pub const SUMMARY_FIELDS: [&str; 23] = [
    "id",
    "title",
    "body",
    "item_type",
    "priority",
    "flags",
    "area",
    "state",
    "decision_subject",
    "owner",
    "delegate",
    "version",
    "created_by",
    "on_behalf_of",
    "model",
    "created_at",
    "updated_at",
    "claimed_by",
    "claimed_for",
    "claim_model",
    "claim_expires_at",
    "milestone",
    "plan",
];
/// The fields a list that selects none answers.
pub const DEFAULT_SUMMARY_FIELDS: [&str; 7] = [
    "title",
    "item_type",
    "priority",
    "state",
    "owner",
    "delegate",
    "updated_at",
];
/// The fields [`crate::Items::ready`] and [`crate::Items::my_claims`] answer.
pub const CLAIM_SUMMARY_FIELDS: [&str; 12] = [
    "title",
    "item_type",
    "priority",
    "state",
    "owner",
    "delegate",
    "version",
    "updated_at",
    "claimed_by",
    "claimed_for",
    "claim_model",
    "claim_expires_at",
];
