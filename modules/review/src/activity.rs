//! `reviewapi::User::activity`: the lifecycle events of merge requests in the repositories the
//! caller reads now, newest first, each actor labelled from accounts once per page (agent with its
//! owner, person, or unknown).

use std::collections::{HashMap, HashSet};

use opsapi::Error;
use reviewapi::{
    ReviewActivityEvent, ReviewActivityPage, ACTOR_AGENT, ACTOR_PERSON, ACTOR_UNKNOWN, TIMELINE_CLOSED, TIMELINE_MERGED,
    TIMELINE_OPENED, TIMELINE_OVERRIDDEN, TIMELINE_READY, TIMELINE_REOPENED, TIMELINE_REVIEWED,
};
use sqlx::Row;

use crate::checks::{check_activity_limit, decode_cursor, page};
use crate::internal;
use crate::store::{at_micros, rfc3339, Position};
use crate::Service;

/// The prefix of a service client actor, which accounts' user lookups never name.
const CLIENT_ACTOR: &str = "client:";

/// The kinds the feed shows; `edited`, `reviewers`, `resolved` and `pushed` are left out (pushes come from lorehub).
const SHOWN_KINDS: [&str; 7] = [
    TIMELINE_OPENED,
    TIMELINE_READY,
    TIMELINE_REVIEWED,
    TIMELINE_MERGED,
    TIMELINE_CLOSED,
    TIMELINE_REOPENED,
    TIMELINE_OVERRIDDEN,
];

/// One `review.timeline_events` row with its merge request.
struct ActivityRow {
    merge_request_id: String,
    number: i64,
    title: String,
    repository: String,
    kind: String,
    detail: String,
    actor_id: Option<String>,
    actor_handle: String,
    at: String,
}

/// accounts' answers for one page: each lookup `None` when it failed.
struct Labels {
    parents: Option<HashMap<String, String>>,
    handles: Option<HashMap<String, String>>,
}

impl Labels {
    /// `(actor_handle, actor_kind, agent_of_handle)` of `row`'s actor; the stored handle wins over accounts'.
    fn of(&self, row: &ActivityRow) -> (String, &'static str, Option<String>) {
        let Some(actor) = row.actor_id.as_deref().filter(|a| !a.starts_with(CLIENT_ACTOR)) else {
            return (row.actor_handle.clone(), ACTOR_UNKNOWN, None);
        };
        let found = self.handles.as_ref().and_then(|h| h.get(actor).cloned());
        let handle = if row.actor_handle.is_empty() { found.clone().unwrap_or_default() } else { row.actor_handle.clone() };
        let (Some(parents), Some(handles), Some(_)) = (&self.parents, &self.handles, &found) else {
            return (handle, ACTOR_UNKNOWN, None);
        };
        match parents.get(actor) {
            Some(parent) => (handle, ACTOR_AGENT, handles.get(parent).cloned()),
            None => (handle, ACTOR_PERSON, None),
        }
    }
}

impl Service {
    pub(crate) async fn activity_for(&self, caller: &str, cursor: String, limit: i64) -> Result<ReviewActivityPage, Error> {
        let before = decode_cursor(&cursor)?;
        let limit = check_activity_limit(limit)?;
        let readable = self.readable_repositories(caller).await?;
        if readable.as_ref().is_some_and(Vec::is_empty) {
            return Ok(ReviewActivityPage::default());
        }
        let rows = self.activity_rows(readable.as_deref(), before.as_ref(), limit + 1).await.map_err(internal)?;
        let (rows, next_cursor) = page(rows, limit);
        let labels = self.labels(&rows).await;
        let items = rows
            .into_iter()
            .map(|row| {
                let (actor_handle, actor_kind, agent_of_handle) = labels.of(&row);
                ReviewActivityEvent {
                    verdict: if row.kind == TIMELINE_REVIEWED { row.detail } else { String::new() },
                    merge_request_id: row.merge_request_id,
                    number: row.number,
                    title: row.title,
                    repository: row.repository,
                    kind: row.kind,
                    actor_id: row.actor_id.unwrap_or_default(),
                    actor_handle,
                    actor_kind: actor_kind.to_string(),
                    agent_of_handle,
                    at: row.at,
                }
            })
            .collect();
        Ok(ReviewActivityPage { items, next_cursor })
    }

    /// Up to `limit` shown events of merge requests in `readable` (every repository for `None`)
    /// before `before`, newest first, walking `timeline_events_activity_idx` backwards. A repository
    /// with a purge tombstone is left out: its rows wait for the `user-purge` fire.
    async fn activity_rows(
        &self,
        readable: Option<&[String]>,
        before: Option<&Position>,
        limit: i64,
    ) -> Result<Vec<(ActivityRow, Position)>, sqlx::Error> {
        let sql = format!(
            "SELECT t.id::text AS id, t.kind, t.actor_id, t.actor_handle, t.detail, {} AS at, \
               (extract(epoch FROM t.created_at) * 1000000)::int8 AS micros, \
               m.id::text AS merge_request_id, m.number, m.title, m.repository \
             FROM review.timeline_events t \
             JOIN review.merge_requests m ON m.id = t.merge_request_id \
             WHERE t.kind = ANY($1) AND ($2::text[] IS NULL OR m.repository = ANY($2)) \
               AND NOT EXISTS (SELECT 1 FROM review.purged_repositories p WHERE p.repository = m.repository) \
               AND ($3::int8 IS NULL OR (t.created_at, t.id) < ({}, $4::uuid)) \
             ORDER BY t.created_at DESC, t.id DESC \
             LIMIT $5",
            rfc3339("t.created_at"),
            at_micros(3),
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(SHOWN_KINDS.as_slice())
            .bind(readable)
            .bind(before.map(|p| p.0))
            .bind(before.map(|p| p.1.as_str()))
            .bind(limit)
            .fetch_all(&self.store.pool)
            .await?;
        rows.iter()
            .map(|row| {
                let item = ActivityRow {
                    merge_request_id: row.try_get("merge_request_id")?,
                    number: row.try_get("number")?,
                    title: row.try_get("title")?,
                    repository: row.try_get("repository")?,
                    kind: row.try_get("kind")?,
                    detail: row.try_get("detail")?,
                    actor_id: row.try_get("actor_id")?,
                    actor_handle: row.try_get("actor_handle")?,
                    at: row.try_get("at")?,
                };
                Ok((item, (row.try_get("micros")?, row.try_get("id")?)))
            })
            .collect()
    }

    /// One `parents_of` for the page's user actors, then one `users_by_id` for them and their
    /// parents; a failed lookup is `None`, never the page's error.
    async fn labels(&self, rows: &[ActivityRow]) -> Labels {
        let mut actors: Vec<String> = rows
            .iter()
            .filter_map(|row| row.actor_id.clone())
            .filter(|actor| !actor.starts_with(CLIENT_ACTOR))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if actors.is_empty() {
            return Labels { parents: Some(HashMap::new()), handles: Some(HashMap::new()) };
        }
        actors.sort();
        let parents: Option<HashMap<String, String>> = self
            .agents()
            .parents_of(actors.clone())
            .await
            .inspect_err(|e| tracing::warn!(error = ?e, "review: activity without the agents' parents"))
            .ok()
            .map(|found| found.into_iter().map(|p| (p.agent_id, p.parent_id)).collect());
        let mut ids = actors;
        ids.extend(parents.iter().flat_map(|p| p.values().cloned()));
        ids.sort();
        ids.dedup();
        let handles = self
            .directory()
            .users_by_id(ids)
            .await
            .inspect_err(|e| tracing::warn!(error = ?e, "review: activity without the actors' handles"))
            .ok()
            .map(|found| found.into_iter().map(|u| (u.user_id, u.handle)).collect());
        Labels { parents, handles }
    }
}
