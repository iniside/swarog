//! The `lorehub.watch_notified` fan-in: one inbox row per watcher the event names, through
//! [`deliver_fan`]. lorehub checked each one's `read` right before it emitted, so nobody is called
//! here. A row carries parts, not a sentence, as the review rows do: a push has the branch name as
//! its title and the new head as its subject, a merge request its title, id and `!number`. A reader
//! of a row with no `actor_handle` says "New push to <branch>" or "New merge request !<number>
//! <title>".

use std::sync::Arc;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use lorehubevents::{WatchNotified, WATCH_MERGE_REQUEST_OPENED, WATCH_PUSHED};

use crate::review::{deliver_fan, Fan};
use crate::service::Service;

pub(crate) const KIND_REPOSITORY_PUSHED: &str = "repository.pushed";
pub(crate) const KIND_REPOSITORY_MERGE_REQUEST_OPENED: &str = "repository.merge_request_opened";

/// `AfterRegistration` for the reason `REVIEW_OPENED_SUB` gives.
pub(crate) const WATCH_NOTIFIED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.lorehub-watch-notified.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// Nobody for a kind this module does not know. The dedup key names the notice, not the event, so a
/// merge request lorehub announces again gives no second row.
pub(crate) fn watch_fan(e: WatchNotified) -> Fan {
    let (kind, title) = match e.kind.as_str() {
        WATCH_PUSHED => (KIND_REPOSITORY_PUSHED, e.branch_name),
        WATCH_MERGE_REQUEST_OPENED => (KIND_REPOSITORY_MERGE_REQUEST_OPENED, e.title),
        other => {
            tracing::warn!(
                kind = other,
                "notifications: lorehub.watch_notified of an unknown kind, no inbox row"
            );
            return Fan::default();
        }
    };
    Fan {
        roles: vec![(kind, e.recipient_ids)],
        actor_handle: e.actor_handle,
        repository: e.repository,
        subject: e.subject,
        number: e.number,
        title,
        dedup: format!("{kind}:{}", e.notice_id),
        ..Fan::default()
    }
}

pub(crate) fn on_watch_notified<'a>(
    svc: Arc<Service>,
    delivery: Delivery<'a>,
    e: WatchNotified,
) -> BoxFuture<'a, Result<(), BusError>> {
    deliver_fan(svc, delivery, watch_fan(e))
}
