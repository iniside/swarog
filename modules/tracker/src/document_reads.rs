//! The document reads (`trackerapi::Items::get_document`, `list_documents`, `document_revisions`): every
//! input is checked before any I/O, the project is read by its id or key as the commit read reads it
//! (`Projects::project_by_id_or_key`, `commits.rs`), and each part of an answer is one statement. A
//! document's commits are the project's `tracker.commits` rows naming its slug as their plan or whose
//! `Task:` item is one of its steps' tasks, read with the commit read's columns.

use std::collections::HashMap;

use authzapi::{Actions, Principal};
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Transaction;
use planmarkdown::{render, trim_blank, Plan, Section, Step};
use trackerapi::{
    DocSection, Document, DocumentAddress, DocumentDetail, DocumentPage, DocumentRevision, DocumentStatusChange,
    DocumentStep, DocumentSummary, ItemPlanStep, RevisionPage, MAX_DOC_COMMITS, MAX_DOC_TYPE_BYTES, MAX_REVISION_PAGE,
    MAX_SHOWN,
};

use crate::commits::{commit_columns, commit_of, hydrate_commit_handles};
use crate::decision_store;
use crate::decisions::{decision_of, decision_users};
use crate::documents::{is_slug, MALFORMED_SLUG};
use crate::items::shown;
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{
    check_cursor_cap, decode_cursor, decode_text_cursor, encode_cursor, encode_text_cursor, page_limit, tokens,
};
use crate::service::{internal, Projects, MALFORMED_CURSOR, REGISTRATION_PENDING};
use crate::store::ProjectRow;

pub(crate) const UNKNOWN_DOCUMENT: &str = "tracker: unknown document";

/// The tag of a [`trackerapi::Items::list_documents`] cursor, so another op's cursor is malformed there.
const LIST_CURSOR_TAG: &str = "documents";

/// The body of a structured plan, composed from its parts: the header and sections of `plan_prose`, and each step in its
/// position with the title, key and text of its task, so a text edit of a task shows without a new version. A step
/// gone from the plan (no position) is not rendered. `steps` are the rows of `STEPS_SQL`; `edit` renders one step task
/// with the title and text a write is about to store.
fn composed_plan(
    title: &str,
    version: i64,
    prose: &pgpipe::tokio_postgres::Row,
    steps: &[pgpipe::tokio_postgres::Row],
    edit: Option<&StepEdit<'_>>,
) -> Result<Plan, Error> {
    let sections: Vec<DocSection> = serde_json::from_str(&prose.get::<_, String>(2))
        .map_err(|e| Error::internal(format!("tracker: stored plan sections: {e}")))?;
    let steps = steps
        .iter()
        .filter(|s| s.get::<_, Option<i64>>(5).is_some())
        .map(|s| {
            let id: String = s.get(0);
            let key: String = s.get(1);
            let task_title: String = s.get(2);
            let (task_title, task_body) = match edit.filter(|e| e.key == key) {
                Some(e) => (
                    e.title.map_or(task_title, str::to_string),
                    e.body.map_or_else(|| s.get::<_, String>(7), str::to_string),
                ),
                None => (task_title, s.get::<_, String>(7)),
            };
            let title = task_title
                .strip_prefix(&format!("{id}: "))
                .unwrap_or(&task_title)
                .to_string();
            Step {
                id,
                key: Some(key),
                title,
                tags: s.get::<_, Option<Vec<String>>>(6).unwrap_or_default(),
                body: trim_blank(&task_body).to_string(),
            }
        })
        .collect();
    Ok(Plan {
        title: title.to_string(),
        priority: prose.get(0),
        area: prose.get(1),
        version,
        sections: sections
            .into_iter()
            .map(|s| Section {
                title: s.title,
                body: s.body,
            })
            .collect(),
        steps,
    })
}

fn composed_body(
    title: &str,
    version: i64,
    prose: &pgpipe::tokio_postgres::Row,
    steps: &[pgpipe::tokio_postgres::Row],
    edit: Option<&StepEdit<'_>>,
) -> Result<String, Error> {
    Ok(render(&composed_plan(title, version, prose, steps, edit)?))
}

/// The title and text a write is about to store for the step task `key`; none keeps the stored one.
pub(crate) struct StepEdit<'a> {
    pub(crate) key: &'a str,
    pub(crate) title: Option<&'a str>,
    pub(crate) body: Option<&'a str>,
}

/// The title, version, `PLAN_PROSE_SQL` row and `STEPS_SQL` rows of the structured plan `document`, read on `tx`
/// (which holds the document's lock); none for a document that is no structured plan.
async fn plan_parts(
    tx: &Transaction<'_>,
    document: &str,
) -> Result<
    Option<(
        String,
        i64,
        pgpipe::tokio_postgres::Row,
        Vec<pgpipe::tokio_postgres::Row>,
    )>,
    Error,
> {
    let db = |e| internal(pgpipe::Error::Db(e));
    let one = [Type::TEXT];
    let args: [&(dyn pgpipe::tokio_postgres::types::ToSql + Sync); 1] = [&document];
    let head = tx
        .prepare_typed(
            "SELECT title, version::bigint FROM tracker.documents WHERE id = $1::uuid",
            &one,
        )
        .await
        .map_err(db)?;
    let Some(head) = tx.query_opt(&head, &args).await.map_err(db)? else {
        return Ok(None);
    };
    let prose = tx.prepare_typed(PLAN_PROSE_SQL, &one).await.map_err(db)?;
    let Some(prose) = tx.query_opt(&prose, &args).await.map_err(db)? else {
        return Ok(None);
    };
    let steps = tx.prepare_typed(STEPS_SQL, &one).await.map_err(db)?;
    let steps = tx.query(&steps, &args).await.map_err(db)?;
    Ok(Some((head.get(0), head.get(1), prose, steps)))
}

/// The structured plan `document` composed with `edit` applied, read on `tx` (which holds the document's
/// lock); none for a plan whose step `edit.key` is not in the plan, or a document that is no structured plan.
pub(crate) async fn composed_with(
    tx: &Transaction<'_>,
    document: &str,
    edit: &StepEdit<'_>,
) -> Result<Option<Plan>, Error> {
    let Some((title, version, prose, steps)) = plan_parts(tx, document).await? else {
        return Ok(None);
    };
    if !steps
        .iter()
        .any(|s| s.get::<_, String>(1) == edit.key && s.get::<_, Option<i64>>(5).is_some())
    {
        return Ok(None);
    }
    Ok(Some(composed_plan(&title, version, &prose, &steps, Some(edit))?))
}

/// The structured plan `document` as it reads now, on `tx` (which holds the document's lock); none for a document
/// that is no structured plan.
pub(crate) async fn composed(tx: &Transaction<'_>, document: &str) -> Result<Option<Plan>, Error> {
    let Some((title, version, prose, steps)) = plan_parts(tx, document).await? else {
        return Ok(None);
    };
    Ok(Some(composed_plan(&title, version, &prose, &steps, None)?))
}

/// The arguments of [`trackerapi::Items::list_documents`] after the identity.
pub(crate) struct ListDocuments {
    pub(crate) project: String,
    pub(crate) doc_type: String,
    pub(crate) query: String,
    pub(crate) cursor: String,
    pub(crate) limit: i64,
}

const DOCUMENT_SQL: &str = "SELECT d.id::text, d.slug, d.doc_type, d.status, d.title, d.body, d.version, \
         d.created_by::text, d.updated_by::text, d.on_behalf_of::text, d.on_behalf_of_deleted, d.model, \
         tracker.utc_text(d.created_at), tracker.utc_text(d.updated_at), \
         c.id, c.from_status, c.to_status, c.actor::text, c.on_behalf_of::text, c.on_behalf_of_deleted, c.model, \
         tracker.utc_text(c.at) \
       FROM tracker.documents d \
       LEFT JOIN LATERAL (SELECT x.* FROM tracker.document_status_changes x WHERE x.document_id = d.id \
                          ORDER BY x.id DESC LIMIT 1) c ON true \
       WHERE d.project_id = $1::uuid AND d.slug = $2";

/// Whether the step's task `i` (joined as `s` of its document) had its text or title changed by `set-fields` after the document
/// last moved to `in progress`: false before that move (no row to compare with), and for a `sync` change.
macro_rules! edited_after_approval {
    () => {
        "EXISTS (SELECT 1 FROM tracker.item_history h WHERE h.item_id = i.id AND h.reason = 'set-fields' \
                   AND (h.changes ? 'body' OR h.changes ? 'title') \
                   AND h.at > (SELECT max(c.at) FROM tracker.document_status_changes c \
                               WHERE c.document_id = s.document_id AND c.to_status = 'in progress'))"
    };
}

/// The steps in plan order (a step gone from a structured plan has no position and comes last, as a legacy plan's
/// steps all do): then by the number, then the letter (none first).
const STEPS_SQL: &str = concat!(
    "SELECT s.step_id, p.key || '-' || i.n, i.title, i.state, i.claimed_for::text, ps.position::bigint, ps.tags, i.body, ",
    edited_after_approval!(),
    " FROM tracker.document_steps s \
       JOIN tracker.items i ON i.id = s.item_id \
       JOIN tracker.projects p ON p.id = i.project_id \
       LEFT JOIN tracker.plan_steps ps ON ps.document_id = s.document_id AND ps.step_id = s.step_id \
       WHERE s.document_id = $1::uuid \
       ORDER BY ps.position NULLS LAST, substring(s.step_id FROM '^[0-9]+')::bigint, s.step_id"
);

/// The header and sections of a structured plan; no row for any other document.
const PLAN_PROSE_SQL: &str =
    "SELECT priority, area, sections::text FROM tracker.plan_prose WHERE document_id = $1::uuid";

/// The plan place of the step task $1.
const PLAN_STEP_SQL: &str = concat!(
    "SELECT d.slug, s.step_id, d.version::bigint, ps.position::bigint, ps.tags, ",
    edited_after_approval!(),
    " FROM tracker.document_steps s \
       JOIN tracker.documents d ON d.id = s.document_id \
       JOIN tracker.items i ON i.id = s.item_id \
       LEFT JOIN tracker.plan_steps ps ON ps.document_id = s.document_id AND ps.step_id = s.step_id \
       WHERE s.item_id = $1::uuid"
);

const DOCUMENT_COMMITS_SQL: &str = concat!(commit_columns!(), "\
       FROM tracker.commits c \
       WHERE c.project_id = $1::uuid \
         AND (c.plan = $2 OR c.task_item IN (SELECT s.item_id FROM tracker.document_steps s WHERE s.document_id = $3::uuid)) \
       ORDER BY c.seq DESC LIMIT $4");

const ADDRESSES_SQL: &str = "SELECT p.key || '-' || i.n, i.title, i.state \
       FROM tracker.links l \
       JOIN tracker.items i ON i.id = CASE WHEN l.to_kind = 'item' THEN l.to_id::uuid END \
       JOIN tracker.projects p ON p.id = i.project_id \
       WHERE l.from_kind = 'document' AND l.from_id = $1 AND l.kind = 'addresses' AND l.to_kind = 'item' \
         AND tracker.project_readable(p.granted, p.public, p.id, $2, $3::text[]::uuid[]) \
       ORDER BY p.key COLLATE \"C\", i.n";

const LIST_SQL: &str = "SELECT d.slug, d.doc_type, d.status, d.title, d.version, tracker.utc_text(d.updated_at), \
         count(s.step_id)::bigint, count(s.step_id) FILTER (WHERE i.state = 'done')::bigint \
       FROM tracker.documents d \
       LEFT JOIN tracker.document_steps s ON s.document_id = d.id \
       LEFT JOIN tracker.items i ON i.id = s.item_id \
       WHERE d.project_id = $1::uuid \
         AND ($2 = '' OR d.doc_type = $2) \
         AND ($3 = '' OR d.search @@ plainto_tsquery('simple'::regconfig, $3)) \
         AND d.slug > $4 \
       GROUP BY d.id \
       ORDER BY d.slug LIMIT $5";

const REVISIONS_SQL: &str =
    "SELECT r.version, r.title, r.body, r.author::text, r.on_behalf_of::text, r.on_behalf_of_deleted, \
         r.model, tracker.utc_text(r.at) \
       FROM tracker.document_revisions r \
       WHERE r.document_id = $1::uuid AND ($2 = 0 OR r.version < $2) \
       ORDER BY r.version DESC LIMIT $3";

/// A user column: a NULL author is a purged user.
fn author(handles: &HashMap<String, String>, id: &Option<String>) -> String {
    match id {
        None => UNKNOWN_USER_NAME.to_string(),
        some => shown(handles, some),
    }
}

/// An `on_behalf_of` column: empty for none, the purged name once its user is deleted.
fn for_whom(handles: &HashMap<String, String>, id: &Option<String>, deleted: bool) -> String {
    if deleted {
        return UNKNOWN_USER_NAME.to_string();
    }
    shown(handles, id)
}

/// The users of `ids`, each once.
fn distinct(ids: impl IntoIterator<Item = Option<String>>) -> Vec<String> {
    let mut ids: Vec<String> = ids.into_iter().flatten().collect();
    ids.sort();
    ids.dedup();
    ids
}

impl Projects {
    /// The project the caller reads, by its id or key, once its grant landed.
    async fn granted_project(&self, caller: Option<&Principal>, project: &str) -> Result<(ProjectRow, Actions), Error> {
        let (row, held) = self.visible_to(caller, project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        Ok((row, held))
    }

    /// The id of the document `slug` of `project`; NotFound for none.
    async fn document_id(&self, project: &str, slug: &str) -> Result<String, Error> {
        let row = self
            .pipe
            .query_opt(
                "SELECT id::text FROM tracker.documents WHERE project_id = $1::uuid AND slug = $2",
                &[(&project, Type::TEXT), (&slug, Type::TEXT)],
            )
            .await
            .map_err(internal)?;
        row.map(|r| r.get(0)).ok_or_else(|| Error::not_found(UNKNOWN_DOCUMENT))
    }

    pub(crate) async fn document_get(
        &self,
        caller: Option<&Principal>,
        project: String,
        slug: String,
    ) -> Result<DocumentDetail, Error> {
        if !is_slug(&slug) {
            return Err(Error::invalid(MALFORMED_SLUG));
        }
        let (row, held) = self.granted_project(caller, &project).await?;
        let Some(d) = self
            .pipe
            .query_opt(DOCUMENT_SQL, &[(&row.id, Type::TEXT), (&slug, Type::TEXT)])
            .await
            .map_err(internal)?
        else {
            return Err(Error::not_found(UNKNOWN_DOCUMENT));
        };
        let id: String = d.get(0);
        let scope = self.read_scope_to(caller, &held, &row.id).await?;
        let fetch = MAX_DOC_COMMITS as i64 + 1;
        let step_args = [(&id as &(dyn pgpipe::tokio_postgres::types::ToSql + Sync), Type::TEXT)];
        let commit_args = [
            (
                &row.id as &(dyn pgpipe::tokio_postgres::types::ToSql + Sync),
                Type::TEXT,
            ),
            (&slug, Type::TEXT),
            (&id, Type::TEXT),
            (&fetch, Type::INT8),
        ];
        let addr_args = [
            (&id as &(dyn pgpipe::tokio_postgres::types::ToSql + Sync), Type::TEXT),
            (&scope.all, Type::BOOL),
            (&scope.readable, Type::TEXT_ARRAY),
        ];
        let (steps, prose, commits, addr_rows, (decision_rows, more_decisions)) = tokio::try_join!(
            self.pipe.query(STEPS_SQL, &step_args),
            self.pipe.query_opt(PLAN_PROSE_SQL, &step_args),
            self.pipe.query(DOCUMENT_COMMITS_SQL, &commit_args),
            self.pipe.query(ADDRESSES_SQL, &addr_args),
            decision_store::of_document(&self.pipe, &id),
        )
        .map_err(internal)?;
        let more_commits = commits.len() > MAX_DOC_COMMITS;
        let mut commits: Vec<_> = commits
            .iter()
            .take(MAX_DOC_COMMITS)
            .map(|r| commit_of(r).map(|(c, _)| c))
            .collect::<Result<_, _>>()?;
        let users = [d.get::<_, Option<String>>(7), d.get(8), d.get(9), d.get(17), d.get(18)]
            .into_iter()
            .chain(steps.iter().map(|s| s.get(4)))
            .chain(decision_users(&decision_rows).map(Some))
            .chain(commits.iter().map(|c| c.pushed_by.clone()));
        let handles = self.handles(distinct(users)).await?;
        hydrate_commit_handles(&mut commits, &handles);
        let title: String = d.get(4);
        let version: i64 = d.get(6);
        let body = match &prose {
            Some(prose) => composed_body(&title, version, prose, &steps, None)?,
            None => d.get(5),
        };
        let document = Document {
            id,
            slug: d.get(1),
            doc_type: d.get(2),
            status: d.get(3),
            title,
            body,
            version,
            created_by: author(&handles, &d.get(7)),
            updated_by: author(&handles, &d.get(8)),
            on_behalf_of: for_whom(&handles, &d.get(9), d.get(10)),
            model: d.get(11),
            created_at: d.get(12),
            updated_at: d.get(13),
            status_change: d.get::<_, Option<i64>>(14).map(|_| DocumentStatusChange {
                from_status: d.get(15),
                status: d.get(16),
                changed_by: author(&handles, &d.get(17)),
                on_behalf_of: for_whom(&handles, &d.get(18), d.get(19)),
                model: d.get(20),
                changed_at: d.get(21),
            }),
            structured: prose.is_some(),
        };
        let steps = steps
            .iter()
            .map(|s| {
                let claimed_for: Option<String> = s.get(4);
                DocumentStep {
                    id: s.get(0),
                    key: s.get(1),
                    title: s.get(2),
                    state: s.get(3),
                    claimed_for: claimed_for.is_some().then(|| shown(&handles, &claimed_for)),
                    position: s.get(5),
                    tags: s.get::<_, Option<Vec<String>>>(6).unwrap_or_default(),
                    edited_after_approval: s.get(8),
                }
            })
            .collect();
        let addresses = addr_rows
            .iter()
            .map(|a| DocumentAddress {
                key: a.get(0),
                title: a.get(1),
                state: a.get(2),
            })
            .collect();
        let decisions = decision_rows
            .into_iter()
            .take(MAX_SHOWN)
            .map(|dec| decision_of(dec, &row.key, &handles))
            .collect();
        Ok(DocumentDetail {
            document,
            steps,
            commits,
            more_commits,
            addresses,
            decisions,
            more_decisions,
        })
    }

    /// Where the task `item_id` sits in its plan; none for a task that is no plan step.
    pub(crate) async fn plan_step_of(&self, item_id: &str) -> Result<Option<ItemPlanStep>, Error> {
        let row = self
            .pipe
            .query_opt(PLAN_STEP_SQL, &[(&item_id, Type::TEXT)])
            .await
            .map_err(internal)?;
        Ok(row.map(|r| ItemPlanStep {
            document: r.get(0),
            step_id: r.get(1),
            version: r.get(2),
            position: r.get(3),
            tags: r.get::<_, Option<Vec<String>>>(4).unwrap_or_default(),
            edited_after_approval: r.get(5),
        }))
    }

    pub(crate) async fn document_list(
        &self,
        caller: Option<&Principal>,
        list: ListDocuments,
    ) -> Result<DocumentPage, Error> {
        if list.doc_type.len() > MAX_DOC_TYPE_BYTES {
            return Err(Error::invalid(format!("doc_type: at most {MAX_DOC_TYPE_BYTES} bytes")));
        }
        let words = tokens(&list.query)?.join(" ");
        check_cursor_cap(&list.cursor)?;
        let limit = page_limit(list.limit)?;
        let (row, _) = self.granted_project(caller, &list.project).await?;
        let after = match decode_text_cursor(&list.cursor, &row.id, LIST_CURSOR_TAG)? {
            Some(slug) if is_slug(&slug) => slug,
            Some(_) => return Err(Error::invalid(MALFORMED_CURSOR)),
            None => String::new(),
        };
        let fetch = limit + 1;
        let rows = self
            .pipe
            .query(
                LIST_SQL,
                &[
                    (&row.id, Type::TEXT),
                    (&list.doc_type, Type::TEXT),
                    (&words, Type::TEXT),
                    (&after, Type::TEXT),
                    (&fetch, Type::INT8),
                ],
            )
            .await
            .map_err(internal)?;
        let documents: Vec<DocumentSummary> = rows
            .iter()
            .take(limit as usize)
            .map(|r| DocumentSummary {
                slug: r.get(0),
                doc_type: r.get(1),
                status: r.get(2),
                title: r.get(3),
                version: r.get(4),
                updated_at: r.get(5),
                steps_total: r.get(6),
                steps_done: r.get(7),
            })
            .collect();
        let next = match documents.last() {
            Some(last) if rows.len() as i64 > limit => encode_text_cursor(&row.id, LIST_CURSOR_TAG, &last.slug),
            _ => String::new(),
        };
        Ok(DocumentPage { documents, next })
    }

    pub(crate) async fn revision_page(
        &self,
        caller: Option<&Principal>,
        project: String,
        slug: String,
        cursor: String,
        limit: i64,
    ) -> Result<RevisionPage, Error> {
        if !is_slug(&slug) {
            return Err(Error::invalid(MALFORMED_SLUG));
        }
        check_cursor_cap(&cursor)?;
        let limit = page_limit(limit)?.min(MAX_REVISION_PAGE);
        let (row, _) = self.granted_project(caller, &project).await?;
        let id = self.document_id(&row.id, &slug).await?;
        let before = decode_cursor(&cursor, &id)?.unwrap_or(0);
        let fetch = limit + 1;
        let rows = self
            .pipe
            .query(
                REVISIONS_SQL,
                &[(&id, Type::TEXT), (&before, Type::INT8), (&fetch, Type::INT8)],
            )
            .await
            .map_err(internal)?;
        let page = &rows[..rows.len().min(limit as usize)];
        let handles = self
            .handles(distinct(
                page.iter().flat_map(|r| [r.get::<_, Option<String>>(3), r.get(4)]),
            ))
            .await?;
        let revisions: Vec<DocumentRevision> = page
            .iter()
            .map(|r| DocumentRevision {
                version: r.get(0),
                title: r.get(1),
                body: r.get(2),
                author: author(&handles, &r.get(3)),
                on_behalf_of: for_whom(&handles, &r.get(4), r.get(5)),
                model: r.get(6),
                at: r.get(7),
            })
            .collect();
        let next = match revisions.last() {
            Some(last) if rows.len() as i64 > limit => encode_cursor(&id, last.version),
            _ => String::new(),
        };
        Ok(RevisionPage { revisions, next })
    }
}
