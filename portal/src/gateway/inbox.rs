//! The notification inbox ops (`api/notifications/api/src/lib.rs`, `notifications.User`) as the signed-in user, on
//! [`Gateway`]'s call path: `list`, `markRead` and `markAllRead`. There is no delete: the portal's policy has none.
//! None is retried, though the ops are `#[retry_safe]`: the portal sends each call once.

use serde::Deserialize;

use super::{encode_segment, Gateway, OpError};

/// One inbox row (`notificationsapi::Notification`). `read_at` is empty while unread; `actor_handle`, `repository`,
/// `subject` and `file` are empty and `line` and `number` are 0 when the kind has no such value; `number` is the
/// merge request's number when `subject` names one.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(crate) struct Notification {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) created_at: String,
    pub(crate) read_at: String,
    pub(crate) actor_handle: String,
    pub(crate) repository: String,
    pub(crate) subject: String,
    pub(crate) number: i64,
    pub(crate) file: String,
    pub(crate) line: i64,
}

/// One page of `notifications.list` (`notificationsapi::Page`), newest first. `next_cursor` is empty on the last
/// page; `newest` is the position of `items[0]` (empty when `items` is) that `mark_all_read` takes as `up_to`;
/// `unread` counts the caller's unread rows in the whole inbox, whatever the filters.
#[derive(Debug, Deserialize)]
pub(crate) struct NotificationPage {
    pub(crate) items: Vec<Notification>,
    pub(crate) next_cursor: String,
    pub(crate) newest: String,
    pub(crate) unread: i64,
}

/// The filters of `notifications.list` and `notifications.markAllRead`; each empty one filters nothing.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct InboxFilter<'a> {
    /// Unread rows only (`list` only; `mark_all_read` stamps unread rows whatever this says).
    pub(crate) unread_only: bool,
    /// An opaque repository id.
    pub(crate) repository: &'a str,
    pub(crate) kind: &'a str,
}

/// The inbox ops as the user whose access token is `bearer`.
pub(crate) struct Inbox<'a> {
    gateway: &'a Gateway,
    bearer: &'a str,
}

impl Gateway {
    /// The inbox ops as the user whose access token is `bearer`.
    pub(crate) fn inbox<'a>(&'a self, bearer: &'a str) -> Inbox<'a> {
        Inbox { gateway: self, bearer }
    }
}

impl Inbox<'_> {
    /// The page after `cursor` (empty: the first) of the caller's notifications `filter` keeps (`notifications.list`).
    pub(crate) async fn list(
        &self,
        filter: &InboxFilter<'_>,
        cursor: &str,
        limit: i64,
    ) -> Result<NotificationPage, OpError> {
        let body = serde_json::json!({
            "cursor": cursor,
            "limit": limit,
            "unread_only": i64::from(filter.unread_only),
            "repository": filter.repository,
            "kind": filter.kind,
        });
        self.gateway.call("notifications/list", Some(self.bearer), &body).await
    }

    /// Stamps notification `id` read (`notifications.markRead`); another user's row is NotFound.
    pub(crate) async fn mark_read(&self, id: &str) -> Result<(), OpError> {
        let path = format!("notifications/{}/read", encode_segment(id)?);
        self.gateway
            .send(&path, Some(self.bearer), &serde_json::json!({}))
            .await
            .map(drop)
    }

    /// Stamps read every unread row of the caller at or below `up_to` (the `newest` of the first page listed) that
    /// `filter`'s repository and kind keep (`notifications.markAllRead`). An empty `up_to` is Invalid.
    pub(crate) async fn mark_all_read(&self, up_to: &str, filter: &InboxFilter<'_>) -> Result<(), OpError> {
        let body = serde_json::json!({ "up_to": up_to, "repository": filter.repository, "kind": filter.kind });
        self.gateway
            .send("notifications/read", Some(self.bearer), &body)
            .await
            .map(drop)
    }
}
