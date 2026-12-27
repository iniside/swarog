//! The bounds of paging and of the ids one read asks about.

/// Byte cap on the opaque paging cursor of [`crate::User::list`] and [`crate::User::get`]; a longer
/// one is Invalid before it is decoded.
pub const MAX_CURSOR_BYTES: usize = 256;

/// Byte cap on the [`crate::User::viewed_files`] cursor, which is the base64url encoding,
/// without padding, of the last file of the previous page; a longer one is Invalid before
/// it is decoded. It is the padded length of a [`crate::MAX_FILE_BYTES`] path, so the cursor for
/// any path a mark can hold fits.
pub const MAX_VIEWED_CURSOR_BYTES: usize = crate::MAX_FILE_BYTES.div_ceil(3) * 4;

/// Upper bound on a page `limit`; a larger value is clamped to it, not rejected.
pub const MAX_PAGE_LIMIT: i64 = 100;

/// The page size when `limit == 0`; a negative `limit` is Invalid.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;

/// Most repository ids one [`crate::User::open_counts`] asks about; more is Invalid.
pub const MAX_COUNTED_REPOSITORIES: usize = 1_000;

/// Most revision signatures one [`crate::User::by_merge_revisions`] asks about; more is Invalid.
pub const MAX_MERGE_REVISIONS: usize = 50;

/// Upper bound on a [`crate::User::timeline`] `limit`; a larger value is clamped to it.
pub const MAX_TIMELINE_LIMIT: i64 = 100;

/// Upper bound on a [`crate::User::revision_comments`] `limit`; a larger value is clamped to it.
pub const MAX_REVISION_COMMENTS_LIMIT: i64 = 100;

/// The most events one [`crate::User::activity`] page carries; `limit == 0` uses [`DEFAULT_PAGE_LIMIT`].
pub const MAX_ACTIVITY_LIMIT: i64 = 50;
