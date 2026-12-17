//! `notificationsapi` — the notifications module's PURE, transport-free contract for the
//! in-app inbox. The edge-dependent glue (`Client`, `register_server`, `provide_remote`)
//! lives in the sibling `notificationsrpc`, which expands this crate's metadata-callback
//! macro, so THIS crate never depends on `edge`.
//!
//! The inbox is user-owned state: every op takes its caller `Identity` as the leading
//! param (injected by the gateway after bearer verification) and never a `user_id` body
//! field, so a client can only ever reach its own rows.
//!
//! **Scalars here are `i64` and `String` only.** `tools/csharp-client-gen`'s type lattice
//! does not model `u32` or `bool` (`UNMODELLED_SCALARS`), and every `#[http]`-reachable DTO
//! field is mapped through it, so either type fails the blocking codegen-freshness stage.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on [`Notification::title`] — a BYTE count (`str::len()`), matching the
/// `octet_length` CHECK on the column.
pub const MAX_TITLE_BYTES: usize = 200;

/// Byte cap on [`Notification::body`].
pub const MAX_BODY_BYTES: usize = 4000;

/// Byte cap on [`Notification::kind`].
pub const MAX_KIND_BYTES: usize = 64;

/// Byte cap on [`Notification::actor_handle`].
pub const MAX_ACTOR_HANDLE_BYTES: usize = 256;

/// Byte cap on [`Notification::repository`].
pub const MAX_REPOSITORY_BYTES: usize = 64;

/// Byte cap on [`Notification::subject`].
pub const MAX_SUBJECT_BYTES: usize = 64;

/// Byte cap on [`Notification::file`].
pub const MAX_FILE_BYTES: usize = 1024;

/// Byte cap on the opaque paging cursor accepted by [`User::list`]. A longer cursor is
/// `Status::Invalid` (400) before it is decoded.
pub const MAX_CURSOR_BYTES: usize = 128;

/// Upper bound on [`User::list`]'s `limit`; a larger value is clamped to this, not
/// rejected.
pub const MAX_PAGE_LIMIT: i64 = 100;

/// The page size [`User::list`] uses when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 25;

/// The `topic` of the server->client push frame this module sends when a row lands in a
/// user's inbox. Its meaning is exactly "your inbox changed, call [`User::list`]": the
/// frame carries no row id, and a client that receives it may still read an unchanged list
/// (the durable write path sends before its transaction commits).
///
/// It lives in the contract crate, not the impl, because the string reaches a client as the
/// frame's dispatch key. A rename on one side alone is silent — the frame still arrives and
/// is simply ignored — so both sides spell it from here.
pub const PUSH_NEW_TOPIC: &str = "notifications.new";

/// One inbox row, addressed to exactly one user.
///
/// `kind` is the classifier the client renders on (`"wallet.credit"`,
/// `"account.promoted"`, `"review.mentioned"`, operator mail); `created_at` is RFC3339.
/// `title` is the one-line summary; `body` is the quoted text, empty when the kind has none.
/// The structured fields are EMPTY (or `line` 0) when the kind has no such value:
/// `actor_handle` is the acting user's handle as it was when the event happened,
/// `repository` an opaque repository id, `subject` the id of the thing acted on (a merge
/// request id for `review.*`), `number` its short number in the repository (a merge request's
/// `!number` for `review.*`), `file` and `line` the commented location.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub created_at: String,
    /// RFC3339 read timestamp; the EMPTY STRING means unread. Not a `bool`:
    /// `csharp-client-gen`'s type lattice does not model `bool` on a client-facing
    /// surface, and the column is a nullable timestamp anyway.
    pub read_at: String,
    pub actor_handle: String,
    pub repository: String,
    pub subject: String,
    pub number: i64,
    pub file: String,
    pub line: i64,
}

/// One page of [`User::list`], newest first.
///
/// `next_cursor` is opaque and EMPTY when the page is the last one — a caller pages until
/// it is empty, never on a short page. `newest` is the position of `items[0]`, opaque in the
/// same encoding, and EMPTY when `items` is: a screen hands the `newest` of the first page it
/// showed to [`User::mark_all_read`], with the filters it listed that page with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub items: Vec<Notification>,
    pub next_cursor: String,
    pub newest: String,
    /// The caller's unread rows in the whole inbox, whatever the filters.
    pub unread: i64,
}

/// The client-facing inbox capability. No wire-only face exists: nothing else in the repo
/// reads or writes another user's inbox synchronously — the fan-in arrives over durable
/// events instead.
#[rpc(prefix = "notifications")]
#[async_trait]
pub trait User: Send + Sync {
    /// The caller's own notifications, newest first. An empty `cursor` starts at the
    /// newest row; `limit == 0` means [`DEFAULT_PAGE_LIMIT`] and a `limit` above
    /// [`MAX_PAGE_LIMIT`] is clamped to it. A negative `limit`, or a cursor that is
    /// malformed or longer than [`MAX_CURSOR_BYTES`], is `Status::Invalid` (400) — never a
    /// silent reset to the first page.
    ///
    /// Filters: `unread_only` 1 keeps unread rows only (any value but 0 or 1 is
    /// `Status::Invalid`); a non-empty `repository` or `kind` keeps rows with exactly that
    /// value. A body that omits a filter key reads it as 0 or empty, so it filters nothing.
    /// A cursor is only meaningful with the filters of the page that minted it.
    #[http(verb = "POST", path = "/notifications/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn list(
        &self,
        identity: Identity,
        cursor: String,
        limit: i64,
        unread_only: i64,
        repository: String,
        kind: String,
    ) -> Result<Page, Error>;

    /// Stamps read every unread row of the caller that matches `repository` and `kind`
    /// and sorts at or below `up_to`. A screen passes the filters it listed with (empty
    /// filters nothing, as in [`User::list`]) and the [`Page::newest`] of its first page,
    /// so a row it did not show — another repository's, or one that arrives later — stays
    /// unread. A user's rows are stamped `created_at` in commit order, so a row committed
    /// after the page was listed sorts above `up_to`, also when a reconnect replays the
    /// request later. A row already read keeps its FIRST read timestamp, so a replay with the
    /// same arguments changes nothing — which licenses `#[retry_safe]`.
    ///
    /// An EMPTY `up_to` is `Status::Invalid` (400), never "everything": a body that omits
    /// the key reads it as empty, and so does a screen whose filtered page was empty and has
    /// nothing to mark. A malformed one, or one longer than [`MAX_CURSOR_BYTES`], is
    /// `Status::Invalid` too.
    #[http(verb = "POST", path = "/notifications/read", auth = "user", success = 204)]
    #[retry_safe]
    async fn mark_all_read(
        &self,
        identity: Identity,
        up_to: String,
        repository: String,
        kind: String,
    ) -> Result<(), Error>;

    /// Stamps the row read, keeping the FIRST read timestamp, so a replay returns the same
    /// state — which is what licenses `#[retry_safe]`. A row belonging to another user is
    /// `Status::NotFound` (404), indistinguishable from an absent one.
    #[http(
        verb = "POST",
        path = "/notifications/{id}/read",
        auth = "user",
        success = 204,
        path_args(notification_id = "id")
    )]
    #[retry_safe]
    async fn mark_read(&self, identity: Identity, notification_id: String) -> Result<(), Error>;

    /// Removes one of the caller's rows. NOT `#[retry_safe]`: a replay after a successful
    /// delete is a `Status::NotFound` (404), exactly like `charactersapi::User::delete`.
    #[http(
        verb = "DELETE",
        path = "/notifications/{id}",
        auth = "user",
        success = 204,
        path_args(notification_id = "id")
    )]
    async fn delete(&self, identity: Identity, notification_id: String) -> Result<(), Error>;
}
