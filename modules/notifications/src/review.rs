//! The `review.*` fan-in: one inbox row per user a merge request event names, in the
//! plane's handed delivery transaction (review-notifications plan, invariants 4-6).
//!
//! review names every recipient in its payload (reviewers, mentions, the author), so this
//! module never calls review or accounts while it delivers. Each event is first turned into
//! a [`Fan`] (who gets which kind, and the row's fields), a pure step the tests read
//! directly; [`deliver_fan`] then writes one row per recipient.

use std::collections::BTreeMap;
use std::sync::Arc;

use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use notificationsapi::{
    MAX_ACTOR_HANDLE_BYTES, MAX_BODY_BYTES, MAX_FILE_BYTES, MAX_REPOSITORY_BYTES, MAX_SUBJECT_BYTES, MAX_TITLE_BYTES,
};
use reviewevents::Change;
use sqlx::PgConnection;

use crate::projection::deliver_or_skip;
use crate::service::{NewNotification, Service};

/// A reviewer was asked to review: opened (not draft), marked ready, or added later.
pub(crate) const KIND_REVIEW_REQUESTED: &str = "review.requested";
/// A comment or review body named the user.
pub(crate) const KIND_REVIEW_MENTIONED: &str = "review.mentioned";
pub(crate) const KIND_REVIEW_COMMENTED: &str = "review.commented";
pub(crate) const KIND_REVIEW_APPROVED: &str = "review.approved";
pub(crate) const KIND_REVIEW_CHANGES_REQUESTED: &str = "review.changes_requested";
pub(crate) const KIND_REVIEW_MERGED: &str = "review.merged";
pub(crate) const KIND_REVIEW_CLOSED: &str = "review.closed";
pub(crate) const KIND_REVIEW_REOPENED: &str = "review.reopened";

/// `AfterRegistration` for the reason `WALLET_CHANGED_SUB` gives: `Genesis` would replay
/// every retained merge request event into every existing inbox on this module's first boot.
pub(crate) const REVIEW_OPENED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-opened.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_UPDATED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-updated.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_COMMENTED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-commented.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_REVIEWED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-reviewed.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_CLOSED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-closed.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_REOPENED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-reopened.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`REVIEW_OPENED_SUB`].
pub(crate) const REVIEW_MERGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "notifications.review-merged.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// One event's inbox rows before delivery: the recipients by role and the fields every row
/// of the event shares.
#[derive(Debug, Default)]
pub(crate) struct Fan {
    /// The user whose action this is; never a recipient. Empty when the event has none
    /// (`review.merged`).
    pub(crate) actor_id: String,
    /// `(kind, user ids)` per role, in the order of the invariant 4 table: a user in
    /// several roles gets the kind of the first one.
    pub(crate) roles: Vec<(&'static str, Vec<String>)>,
    pub(crate) actor_handle: String,
    pub(crate) repository: String,
    /// The merge request id.
    pub(crate) subject: String,
    /// The merge request's number, one sequence for every repository.
    pub(crate) number: i64,
    /// The merge request title.
    pub(crate) title: String,
    /// The comment or review text; empty for kinds without one.
    pub(crate) body: String,
    pub(crate) file: String,
    pub(crate) line: i64,
    /// What the dedup key names instead of the event, for a fact one user may be sent in more than
    /// one event; empty for the event id.
    pub(crate) dedup: String,
}

impl Fan {
    /// One `(lowercased user id, kind)` per recipient, ascending by id. Ids are lowercased
    /// first because review compares them case-insensitively and the inbox lock key folds
    /// case; the ascending order is the purge sweep's lock order, so a delivery taking
    /// several user locks cannot deadlock with the sweep or another delivery.
    pub(crate) fn recipients(&self) -> Vec<(String, &'static str)> {
        let actor = self.actor_id.to_ascii_lowercase();
        let mut out: BTreeMap<String, &'static str> = BTreeMap::new();
        for (kind, ids) in &self.roles {
            for id in ids {
                let id = id.to_ascii_lowercase();
                if !actor.is_empty() && id == actor {
                    continue;
                }
                out.entry(id).or_insert(kind);
            }
        }
        out.into_iter().collect()
    }
}

/// `s` cut to at most `cap` bytes on a UTF-8 character boundary, so the insert authority's
/// caps never refuse a review row: review's own caps are wider than the inbox's for the
/// body (8192 against 4000).
pub(crate) fn cut(s: &str, cap: usize) -> &str {
    if s.len() <= cap {
        return s;
    }
    let mut end = cap;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Only the requested reviewers hear about a merge request, and not while it is a draft.
pub(crate) fn opened_fan(e: reviewevents::Opened) -> Fan {
    let roles = if e.draft == 0 {
        vec![(KIND_REVIEW_REQUESTED, e.reviewer_ids)]
    } else {
        Vec::new()
    };
    Fan {
        actor_id: e.author_id,
        roles,
        actor_handle: e.author_handle,
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        ..Fan::default()
    }
}

/// `ready` asks every reviewer; `reviewers` asks only the added ones, and only on a merge
/// request that is not a draft; an edit names nobody.
pub(crate) fn updated_fan(e: reviewevents::Updated) -> Fan {
    let roles = match e.change {
        Change::Ready => vec![(KIND_REVIEW_REQUESTED, e.reviewer_ids)],
        Change::Reviewers if e.draft == 0 => vec![(KIND_REVIEW_REQUESTED, e.added_reviewer_ids)],
        Change::Reviewers | Change::Edited => Vec::new(),
    };
    Fan {
        actor_id: e.actor_id,
        roles,
        actor_handle: e.actor_handle,
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        ..Fan::default()
    }
}

/// The mentioned users first, then the author and, unless the merge request is a draft,
/// the reviewers. A comment sent with a review (`review_id` set) names nobody: the
/// review's own `review.reviewed` tells each of them once.
pub(crate) fn commented_fan(e: reviewevents::Commented) -> Fan {
    let roles = if e.review_id.is_empty() {
        let mut participants = vec![e.author_id];
        if e.draft == 0 {
            participants.extend(e.reviewer_ids);
        }
        vec![
            (KIND_REVIEW_MENTIONED, e.mentioned_ids),
            (KIND_REVIEW_COMMENTED, participants),
        ]
    } else {
        Vec::new()
    };
    Fan {
        actor_id: e.actor_id,
        roles,
        actor_handle: e.actor_handle,
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        body: e.body,
        file: e.file,
        line: e.line,
        ..Fan::default()
    }
}

/// The mentioned users first, then the author with the verdict's kind (a comment for the
/// verdict `comment`), then the reviewers the event names, as a comment. review names them
/// only for a review sent with drafts or with the verdict `comment`, never on a draft
/// request, and may include the actor. A verdict outside review's vocabulary gives the
/// author no row: the kind would be a guess.
pub(crate) fn reviewed_fan(e: reviewevents::Reviewed) -> Fan {
    let mut roles = vec![(KIND_REVIEW_MENTIONED, e.mentioned_ids)];
    match e.verdict.as_str() {
        reviewapi::VERDICT_APPROVE => roles.push((KIND_REVIEW_APPROVED, vec![e.author_id])),
        reviewapi::VERDICT_REQUEST_CHANGES => roles.push((KIND_REVIEW_CHANGES_REQUESTED, vec![e.author_id])),
        reviewapi::VERDICT_COMMENT => roles.push((KIND_REVIEW_COMMENTED, vec![e.author_id])),
        other => tracing::warn!(
            verdict = other,
            "notifications: review.reviewed carried an unknown verdict — no author row"
        ),
    }
    roles.push((KIND_REVIEW_COMMENTED, e.reviewer_ids));
    Fan {
        actor_id: e.actor_id,
        roles,
        actor_handle: e.actor_handle,
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        body: e.body,
        ..Fan::default()
    }
}

pub(crate) fn closed_fan(e: reviewevents::Closed) -> Fan {
    Fan {
        actor_id: e.actor_id,
        roles: vec![(KIND_REVIEW_CLOSED, vec![e.author_id])],
        actor_handle: e.actor_handle,
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        ..Fan::default()
    }
}

pub(crate) fn reopened_fan(e: reviewevents::Reopened) -> Fan {
    Fan {
        actor_id: e.actor_id,
        roles: vec![(KIND_REVIEW_REOPENED, vec![e.author_id])],
        actor_handle: e.actor_handle,
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        ..Fan::default()
    }
}

/// `review.merged` has no actor (a push merged it), so the author always gets the row.
pub(crate) fn merged_fan(e: reviewevents::Merged) -> Fan {
    Fan {
        roles: vec![(KIND_REVIEW_MERGED, vec![e.author_id])],
        repository: e.repository,
        subject: e.merge_request_id,
        number: e.number,
        title: e.title,
        ..Fan::default()
    }
}

/// One `deliver_or_skip` per recipient, in [`Fan::recipients`] order, all in the handed
/// transaction. The dedup key `"{event_id}:{user_id}"` ([`Fan::dedup`] first when set) makes a redelivery insert nothing,
/// and stays disjoint from the operator keys (`admin-send-mail-` prefix).
pub(crate) fn deliver_fan<'a>(
    svc: Arc<Service>,
    mut delivery: Delivery<'a>,
    fan: Fan,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let source = if fan.dedup.is_empty() {
            delivery.event_id
        } else {
            &fan.dedup
        };
        let conn = delivery.tx.downcast::<PgConnection>()?;
        for (user_id, kind) in fan.recipients() {
            let key = format!("{source}:{user_id}");
            deliver_or_skip(
                &svc,
                conn,
                &NewNotification {
                    user_id: &user_id,
                    kind,
                    title: cut(&fan.title, MAX_TITLE_BYTES),
                    body: cut(&fan.body, MAX_BODY_BYTES),
                    source_event_id: &key,
                    actor_handle: cut(&fan.actor_handle, MAX_ACTOR_HANDLE_BYTES),
                    repository: cut(&fan.repository, MAX_REPOSITORY_BYTES),
                    subject: cut(&fan.subject, MAX_SUBJECT_BYTES),
                    number: fan.number,
                    file: cut(&fan.file, MAX_FILE_BYTES),
                    line: fan.line,
                },
            )
            .await?;
        }
        Ok(())
    })
}
