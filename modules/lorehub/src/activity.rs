//! `lorehubapi::User::activity`: the branch events of `lorehub.events` in the repositories the caller
//! reads now, newest first, each actor labelled from accounts once per page (agent with its owner,
//! person, or unknown).

use std::collections::{HashMap, HashSet};

use lorehubapi::{
    ActivityEvent, ActivityPage, ACTIVITY_BRANCH_CREATED, ACTIVITY_BRANCH_DELETED, ACTIVITY_PUSHED, ACTOR_AGENT,
    ACTOR_PERSON, ACTOR_UNKNOWN, MAX_ACTIVITY_LIMIT, MAX_CURSOR_BYTES,
};
use lorehubevents::{BranchCreated, BranchDeleted, BranchPushed, PushedRevision, BRANCH_CREATED, BRANCH_DELETED, BRANCH_PUSHED};
use opsapi::Error;
use sqlx::Row;

use crate::admin_reads::EventBefore;
use crate::service::{internal, to_hex, MALFORMED_CURSOR, ZERO_LIMIT};
use crate::store::RepositoryId;
use crate::user::LorehubUser;
use authzapi::Principal;

/// The prefix of a service client actor, which accounts' user lookups never name.
const CLIENT_ACTOR: &str = "client:";

/// An activity page's cursor: empty starts at the newest event; else `<at_us>.<id>` of the last
/// event of the previous page.
fn before(cursor: &str) -> Result<Option<EventBefore>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    if cursor.len() > MAX_CURSOR_BYTES {
        return Err(malformed());
    }
    let (at_us, id) = cursor.split_once('.').ok_or_else(malformed)?;
    Ok(Some(EventBefore { at_us: at_us.parse().map_err(|_| malformed())?, id: id.parse().map_err(|_| malformed())? }))
}

fn cursor_of(before: &EventBefore) -> String {
    format!("{}.{}", before.at_us, before.id)
}

/// `limit` 0 is Invalid, over [`MAX_ACTIVITY_LIMIT`] is clamped.
fn page_limit(limit: u32) -> Result<i64, Error> {
    if limit == 0 {
        return Err(Error::invalid(ZERO_LIMIT));
    }
    Ok(i64::from(limit.min(MAX_ACTIVITY_LIMIT)))
}

/// One `lorehub.events` row of a branch topic, with its repository's name.
struct EventRow {
    key: EventBefore,
    at: String,
    repository: Vec<u8>,
    repository_name: String,
    topic: String,
    actor: Option<String>,
    summary: String,
}

/// What an event's summary shows, never the summary itself.
struct Shown {
    kind: &'static str,
    branch_name: String,
    revision_number: Option<u64>,
    revisions: Vec<PushedRevision>,
    revisions_truncated: bool,
}

/// `None` for a topic that is not a branch event.
fn shown(topic: &str, summary: &str) -> Result<Option<Shown>, serde_json::Error> {
    Ok(Some(if topic == BRANCH_PUSHED.topic() {
        let e: BranchPushed = serde_json::from_str(summary)?;
        Shown {
            kind: ACTIVITY_PUSHED,
            branch_name: e.branch_name,
            revision_number: e.revision_number,
            revisions: e.revisions,
            revisions_truncated: e.revisions_truncated,
        }
    } else if topic == BRANCH_CREATED.topic() {
        let e: BranchCreated = serde_json::from_str(summary)?;
        Shown {
            kind: ACTIVITY_BRANCH_CREATED,
            branch_name: e.branch_name,
            revision_number: None,
            revisions: e.revisions,
            revisions_truncated: e.revisions_truncated,
        }
    } else if topic == BRANCH_DELETED.topic() {
        let e: BranchDeleted = serde_json::from_str(summary)?;
        Shown {
            kind: ACTIVITY_BRANCH_DELETED,
            branch_name: e.branch_name,
            revision_number: None,
            revisions: Vec::new(),
            revisions_truncated: false,
        }
    } else {
        return Ok(None);
    }))
}

/// accounts' answers for one page: each lookup `None` when it failed.
struct Labels {
    parents: Option<HashMap<String, String>>,
    handles: Option<HashMap<String, String>>,
}

impl Labels {
    /// `(actor_handle, actor_kind, agent_of_handle)` of `actor`.
    fn of(&self, actor: Option<&str>) -> (Option<String>, &'static str, Option<String>) {
        let Some(actor) = actor.filter(|a| !a.starts_with(CLIENT_ACTOR)) else {
            return (None, ACTOR_UNKNOWN, None);
        };
        let handle = self.handles.as_ref().and_then(|h| h.get(actor).cloned());
        let (Some(parents), Some(handles), Some(_)) = (&self.parents, &self.handles, &handle) else {
            return (handle, ACTOR_UNKNOWN, None);
        };
        match parents.get(actor) {
            Some(parent) => (handle, ACTOR_AGENT, handles.get(parent).cloned()),
            None => (handle, ACTOR_PERSON, None),
        }
    }
}

impl LorehubUser {
    pub(crate) async fn activity_for(&self, caller: Principal, cursor: String, limit: u32) -> Result<ActivityPage, Error> {
        let before = before(&cursor)?;
        let limit = page_limit(limit)?;
        let readable = self.readable_repositories(&caller).await?;
        if readable.as_ref().is_some_and(Vec::is_empty) {
            return Ok(ActivityPage::default());
        }
        let mut rows = self.event_rows(readable.as_deref(), before.as_ref(), limit + 1).await?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last().map(|row| cursor_of(&row.key)).unwrap_or_default()
        } else {
            String::new()
        };
        let labels = self.labels(&rows).await;
        let items = rows
            .into_iter()
            .filter_map(|row| {
                let shown = shown(&row.topic, &row.summary)
                    .inspect_err(|e| tracing::warn!(error = %e, id = row.key.id, "lorehub: an activity summary does not parse"))
                    .ok()
                    .flatten()?;
                // The actor is the pusher loreserver verified; a revision's committed_by and created_by are declared by the client.
                let (actor_handle, actor_kind, agent_of_handle) = labels.of(row.actor.as_deref());
                let message =
                    shown.revisions.first().map(|r| r.message.lines().next().unwrap_or_default().to_string());
                Some(ActivityEvent {
                    repository: to_hex(&row.repository),
                    repository_name: row.repository_name,
                    kind: shown.kind.to_string(),
                    branch_name: shown.branch_name,
                    at: row.at,
                    actor_id: row.actor,
                    actor_handle,
                    actor_kind: actor_kind.to_string(),
                    agent_of_handle,
                    revision_number: shown.revision_number,
                    revision_count: u32::try_from(shown.revisions.len()).unwrap_or(u32::MAX),
                    revisions_truncated: shown.revisions_truncated,
                    message,
                })
            })
            .collect();
        Ok(ActivityPage { items, next })
    }

    /// Up to `limit` branch events of granted repositories in `readable` (every one for `None`)
    /// before `before`, newest first, walking `events_at_idx` backwards. A seeded creation is a
    /// first reconcile listing branches that already existed, nobody's action, so it is left out here,
    /// where the limit and the cursor see it.
    async fn event_rows(
        &self,
        readable: Option<&[RepositoryId]>,
        before: Option<&EventBefore>,
        limit: i64,
    ) -> Result<Vec<EventRow>, Error> {
        let topics = vec![BRANCH_PUSHED.topic(), BRANCH_CREATED.topic(), BRANCH_DELETED.topic()];
        let readable: Option<Vec<Vec<u8>>> = readable.map(|ids| ids.iter().map(|id| id.to_vec()).collect());
        let rows = sqlx::query(
            "SELECT e.id, (EXTRACT(EPOCH FROM e.at) * 1000000)::bigint AS at_us, \
               to_char(e.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') AS at, \
               e.repository, r.name, e.topic, e.actor, e.summary::text AS summary \
             FROM lorehub.events e \
             JOIN lorehub.repositories r ON r.id = e.repository AND r.granted \
             WHERE e.topic = ANY($1) AND ($2::bytea[] IS NULL OR e.repository = ANY($2)) \
               AND NOT (e.topic = $6 AND COALESCE((e.summary->>'seeded')::boolean, false)) \
               AND ($3::bigint IS NULL \
                 OR (e.at, e.id) < ('epoch'::timestamptz + $3::bigint * interval '1 microsecond', $4::bigint)) \
             ORDER BY e.at DESC, e.id DESC \
             LIMIT $5",
        )
        .bind(topics)
        .bind(readable)
        .bind(before.map(|b| b.at_us))
        .bind(before.map(|b| b.id))
        .bind(limit)
        .bind(BRANCH_CREATED.topic())
        .fetch_all(&self.store.pool)
        .await
        .map_err(internal)?;
        rows.iter()
            .map(|row| {
                Ok(EventRow {
                    key: EventBefore { at_us: row.try_get("at_us")?, id: row.try_get("id")? },
                    at: row.try_get("at")?,
                    repository: row.try_get("repository")?,
                    repository_name: row.try_get("name")?,
                    topic: row.try_get("topic")?,
                    actor: row.try_get("actor")?,
                    summary: row.try_get("summary")?,
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(internal)
    }

    /// One `parents_of` for the page's user actors, then one `users_by_id` for them and their
    /// parents; a failed lookup is `None`, never the page's error.
    async fn labels(&self, rows: &[EventRow]) -> Labels {
        let mut actors: Vec<String> = rows
            .iter()
            .filter_map(|row| row.actor.clone())
            .filter(|actor| !actor.starts_with(CLIENT_ACTOR))
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        if actors.is_empty() {
            return Labels { parents: Some(HashMap::new()), handles: Some(HashMap::new()) };
        }
        actors.sort();
        let parents: Option<HashMap<String, String>> = self
            .agents
            .parents_of(actors.clone())
            .await
            .inspect_err(|e| tracing::warn!(error = ?e, "lorehub: activity without the agents' parents"))
            .ok()
            .map(|found| found.into_iter().map(|p| (p.agent_id, p.parent_id)).collect());
        let mut ids = actors;
        ids.extend(parents.iter().flat_map(|p| p.values().cloned()));
        ids.sort();
        ids.dedup();
        let handles = self
            .handles(ids)
            .await
            .inspect_err(|e| tracing::warn!(error = ?e, "lorehub: activity without the actors' handles"))
            .ok();
        Labels { parents, handles }
    }
}
