//! The commit read (`trackerapi::Items::commits`): the rows of `tracker.commits` (`commit_schema.rs`)
//! of one project the caller reads, newest first by `seq` (the order the rows were first seen). Every
//! filter is checked before any I/O, the project is read as `list_items` reads it, and one statement
//! reads the page. `commit_columns` and [`commit_of`] are shared with the document read (`document_reads.rs`). The cursor carries the project and the last commit's `seq`.

use std::collections::HashMap;

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use trackerapi::{CommitPage, CommitSummary, LINK_IMPLEMENTED_BY, MAX_TRAILER_VALUE_BYTES, OBJECT_LORE_REVISION};

use crate::documents::is_slug;
use crate::items::{check_model, parse_key, shown};
use crate::query::{check_cursor_cap, decode_cursor, encode_cursor, page_limit};
use crate::service::{internal, is_repository_or_empty, is_uuid, Projects, REGISTRATION_PENDING};
use crate::store::ProjectRow;

pub(crate) const MALFORMED_PUSHED_BY: &str = "pushed_by: a canonical lowercase uuid, or empty";
pub(crate) const MALFORMED_REPOSITORY_FILTER: &str = "repository: 32 lowercase hex digits, or empty";
pub(crate) const NOT_A_TASK_KEY: &str = "task: not an item key";
pub(crate) const NOT_AN_ITEM_FILTER: &str = "item: not an item key";
pub(crate) const MALFORMED_PLAN_FILTER: &str = "plan: a document slug, or empty";

/// The filters of one [`Projects::commit_page`] call, as the op takes them.
pub(crate) struct CommitFilter {
    pub(crate) pushed_by: String,
    pub(crate) model: String,
    pub(crate) agent_type: String,
    pub(crate) kind: String,
    pub(crate) task: String,
    pub(crate) item: String,
    pub(crate) repository: String,
    pub(crate) plan: String,
}

/// An item key filter: `None` when empty, else the project key and number; a non-key is Invalid.
fn key_filter<'a>(key: &'a str, malformed: &str) -> Result<Option<(&'a str, i64)>, Error> {
    if key.is_empty() {
        return Ok(None);
    }
    parse_key(key).map(Some).ok_or_else(|| Error::invalid(malformed))
}

fn check_value(field: &str, value: &str) -> Result<(), Error> {
    if value.len() > MAX_TRAILER_VALUE_BYTES {
        return Err(Error::invalid(format!(
            "{field}: at most {MAX_TRAILER_VALUE_BYTES} bytes"
        )));
    }
    Ok(())
}

/// The number the filter's key names in `row`: 0 for no filter, `None` for a key of another project.
fn number_in(row: &ProjectRow, key: Option<(&str, i64)>) -> Option<i64> {
    match key {
        None => Some(0),
        Some((project_key, n)) if project_key == row.key => Some(n),
        Some(_) => None,
    }
}

/// The columns [`commit_of`] reads, of `tracker.commits c`; `seq` is the twentieth.
macro_rules! commit_columns {
    () => {
        "SELECT c.repository, c.signature, c.branch, c.pushed_by::text, c.committed_by, c.created_by, \
         tracker.utc_text(c.committed_at), c.subject, c.model, c.agent_type, c.session, c.kind, c.task_key, \
         c.task_item::text, c.plan, c.step, c.trailers::text, c.metadata_read, tracker.utc_text(c.seen_at), \
         c.seq "
    };
}
pub(crate) use commit_columns;

const PAGE_SQL: &str = concat!(commit_columns!(), "\
       FROM tracker.commits c \
       WHERE c.project_id = $1::uuid \
         AND ($2 = '' OR c.pushed_by = NULLIF($2, '')::uuid) \
         AND ($3 = '' OR c.model = $3) \
         AND ($4 = '' OR c.agent_type = $4) \
         AND ($5 = '' OR c.kind = $5) \
         AND ($6 = 0 OR c.task_item = (SELECT i.id FROM tracker.items i WHERE i.project_id = $1::uuid AND i.n = $6)) \
         AND ($7 = 0 OR EXISTS (SELECT 1 FROM tracker.items i JOIN tracker.links l \
               ON l.from_kind = 'item' AND l.from_id = i.id::text AND l.kind = $11 AND l.to_kind = $12 AND l.to_id = c.ref \
               WHERE i.project_id = $1::uuid AND i.n = $7)) \
         AND ($8 = '' OR c.repository = $8) \
         AND ($9 = 0 OR c.seq < $9) \
         AND ($13 = '' OR c.plan = $13 OR c.task_item IN ( \
               SELECT s.item_id FROM tracker.documents d \
               JOIN tracker.document_steps s ON s.document_id = d.id \
               WHERE d.project_id = $1::uuid AND d.slug = $13)) \
       ORDER BY c.seq DESC LIMIT $10");

/// A row of [`commit_columns`] and its `seq` (`pushed_by_handle` stays empty until hydrated).
pub(crate) fn commit_of(r: &Row) -> Result<(CommitSummary, i64), Error> {
    let trailers: String = r.get(16);
    let trailers: Vec<(String, String)> = serde_json::from_str(&trailers)
        .map_err(|e| Error::internal(format!("tracker: a stored trailer block does not parse: {e}")))?;
    let commit = CommitSummary {
        repository: r.get(0),
        signature: r.get(1),
        branch: r.get(2),
        pushed_by: r.get(3),
        committed_by: r.get(4),
        created_by: r.get(5),
        committed_at: r.get(6),
        subject: r.get(7),
        model: r.get(8),
        agent_type: r.get(9),
        session: r.get(10),
        kind: r.get(11),
        task_key: r.get(12),
        task_item: r.get(13),
        plan: r.get(14),
        step: r.get(15),
        trailers,
        metadata_read: r.get(17),
        seen_at: r.get(18),
        pushed_by_handle: String::new(),
    };
    Ok((commit, r.get(19)))
}

/// Fills [`CommitSummary::pushed_by_handle`] from `handles`.
pub(crate) fn hydrate_commit_handles(commits: &mut [CommitSummary], handles: &HashMap<String, String>) {
    for c in commits {
        c.pushed_by_handle = shown(handles, &c.pushed_by);
    }
}

impl Projects {
    pub(crate) async fn commit_page(
        &self,
        caller: Option<&Principal>,
        project: String,
        filter: CommitFilter,
        cursor: String,
        limit: i64,
    ) -> Result<CommitPage, Error> {
        if !filter.pushed_by.is_empty() && !is_uuid(&filter.pushed_by) {
            return Err(Error::invalid(MALFORMED_PUSHED_BY));
        }
        check_model(&filter.model)?;
        check_value("agent_type", &filter.agent_type)?;
        check_value("kind", &filter.kind)?;
        let task = key_filter(&filter.task, NOT_A_TASK_KEY)?;
        let item = key_filter(&filter.item, NOT_AN_ITEM_FILTER)?;
        if !is_repository_or_empty(&filter.repository) {
            return Err(Error::invalid(MALFORMED_REPOSITORY_FILTER));
        }
        if !filter.plan.is_empty() && !is_slug(&filter.plan) {
            return Err(Error::invalid(MALFORMED_PLAN_FILTER));
        }
        // Only the cursor's cap is checked before I/O, as at list_items.
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?;
        let (row, _) = self.visible_to(caller, &project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let after = decode_cursor(&cursor, &row.id)?.unwrap_or(0);
        let (Some(task_n), Some(item_n)) = (number_in(&row, task), number_in(&row, item)) else {
            return Ok(CommitPage::default());
        };
        let fetch = limit + 1;
        let rows = self
            .pipe
            .query(
                PAGE_SQL,
                &[
                    (&row.id, Type::TEXT),
                    (&filter.pushed_by, Type::TEXT),
                    (&filter.model, Type::TEXT),
                    (&filter.agent_type, Type::TEXT),
                    (&filter.kind, Type::TEXT),
                    (&task_n, Type::INT8),
                    (&item_n, Type::INT8),
                    (&filter.repository, Type::TEXT),
                    (&after, Type::INT8),
                    (&fetch, Type::INT8),
                    (&LINK_IMPLEMENTED_BY, Type::TEXT),
                    (&OBJECT_LORE_REVISION, Type::TEXT),
                    (&filter.plan, Type::TEXT),
                ],
            )
            .await
            .map_err(internal)?;
        let mut commits = Vec::with_capacity(rows.len());
        let mut last = None;
        for r in rows.iter().take(limit as usize) {
            let (commit, seq) = commit_of(r)?;
            last = Some(seq);
            commits.push(commit);
        }
        let mut ids: Vec<String> = commits.iter().filter_map(|c| c.pushed_by.clone()).collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        hydrate_commit_handles(&mut commits, &handles);
        let next = match last {
            Some(seq) if rows.len() as i64 > limit => encode_cursor(&row.id, seq),
            _ => String::new(),
        };
        Ok(CommitPage { commits, next })
    }
}
