//! The decision records: `trackerapi::Items::record_decision`, the decision `set_state` records
//! when an item leaves `needs-decision` (`item_writes.rs`) and the `decisions` list. Table and
//! writes: `decision_schema.rs`; reads: `decision_store.rs`. The list's cursor scope is the project
//! id and `|decisions`, so a `list_items` cursor is malformed here.

use std::collections::HashMap;

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::Pipe;
use trackerapi::{Decision, DecisionPage, MAX_DECISION_BYTES, MAX_HANDLE_BYTES, WRITE};

use crate::decision_store::{self, DecisionFilter, DecisionRow};
use crate::document_reads::UNKNOWN_DOCUMENT;
use crate::documents::{is_slug, MALFORMED_SLUG};
use crate::items::{check_handles, check_model, id_of, parse_key, purged, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::link_store::{link_written, LinkWritten, Writer};
use crate::links::person;
use crate::members::UNKNOWN_USER_NAME;
use crate::query::{check_cursor_cap, decode_scoped, encode_cursor, page_limit, tokens, FOREIGN_CURSOR};
use crate::service::{holds, internal, Projects, MALFORMED_CURSOR, REGISTRATION_PENDING};

pub(crate) const DECISION_NEEDED: &str = "what: leaving needs-decision needs the decision";
pub(crate) const DECISION_UNUSED: &str = "what: only when leaving needs-decision";
pub(crate) const DECISION_PARTS: &str = "decided_by, quote: only with what";

/// The arguments of [`trackerapi::Items::record_decision`] after the identity.
pub(crate) struct RecordDecision {
    pub(crate) key: String,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::Items::document_decision`] after the identity.
pub(crate) struct DocumentDecision {
    pub(crate) project: String,
    pub(crate) slug: String,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

pub(crate) const NOT_AN_ITEM: &str = "item: not an item key";
pub(crate) const FOREIGN_ITEM: &str = "item: not an item of the project";
pub(crate) const UNKNOWN_TOKEN: &str = "query: only item:KEY-n, doc:slug and decided_by:handle";

/// The arguments of [`trackerapi::Items::decisions`] after the identity.
pub(crate) struct ListDecisions {
    pub(crate) project: String,
    pub(crate) query: String,
    pub(crate) cursor: String,
    pub(crate) limit: i64,
}

/// A parsed `decisions` query: item keys as project keys and numbers, document slugs, deciders as handles.
#[derive(Debug, Default, PartialEq, Eq)]
struct DecisionQuery {
    items: Vec<(String, i64)>,
    docs: Vec<String>,
    deciders: Vec<String>,
}

fn parse_query(query: &str) -> Result<DecisionQuery, Error> {
    let mut parsed = DecisionQuery::default();
    for token in tokens(query)? {
        match token.split_once(':') {
            Some(("item", value)) => {
                let (project, n) = parse_key(value).ok_or_else(|| Error::invalid(NOT_AN_ITEM))?;
                parsed.items.push((project.to_string(), n));
            }
            Some(("doc", value)) => {
                if !is_slug(value) {
                    return Err(Error::invalid(MALFORMED_SLUG));
                }
                parsed.docs.push(value.to_string());
            }
            Some(("decided_by", "")) => return Err(Error::invalid("decided_by: a value is needed")),
            Some(("decided_by", value)) if value.len() > MAX_HANDLE_BYTES => {
                return Err(Error::invalid(format!("decided_by: at most {MAX_HANDLE_BYTES} bytes")));
            }
            Some(("decided_by", value)) => parsed.deciders.push(value.to_string()),
            _ => return Err(Error::invalid(UNKNOWN_TOKEN)),
        }
    }
    Ok(parsed)
}

fn cursor_scope(project: &str) -> String {
    format!("{project}|decisions")
}

/// The `n` the page after `cursor` starts below, `i64::MAX` for the first page.
fn decode(cursor: &str, project: &str) -> Result<i64, Error> {
    let Some((scope, n)) = decode_scoped(cursor)? else {
        return Ok(i64::MAX);
    };
    if scope == cursor_scope(project) {
        return Ok(n);
    }
    match scope.strip_suffix("|decisions") {
        Some(_) => Err(Error::invalid(FOREIGN_CURSOR)),
        None => Err(Error::invalid(MALFORMED_CURSOR)),
    }
}

pub(crate) fn decision_of(row: DecisionRow, project_key: &str, handles: &HashMap<String, String>) -> Decision {
    Decision {
        item: row.item_n.map(|n| format!("{project_key}-{n}")).unwrap_or_default(),
        document: row.document.unwrap_or_default(),
        recorded_by: person(handles, &row.recorded_by, true, false),
        on_behalf_of: person(handles, &row.on_behalf_of, false, row.on_behalf_of_deleted),
        decided_by: person(handles, &row.decided_by, true, false),
        id: row.id,
        model: row.model,
        decided_at: row.decided_at,
        what: row.what,
        quote: row.quote,
    }
}

/// The ids of every user `rows` name.
pub(crate) fn decision_users(rows: &[DecisionRow]) -> impl Iterator<Item = String> + '_ {
    rows.iter()
        .flat_map(|d| [d.recorded_by.clone(), d.on_behalf_of.clone(), d.decided_by.clone()])
        .flatten()
}

fn what_needed() -> Error {
    Error::invalid(format!("what: 1 to {MAX_DECISION_BYTES} bytes"))
}

/// The caps of a decision, checked before any pool, authz or directory call; an empty `what` is no decision.
pub(crate) fn check_decision(decided_by: &str, what: &str, quote: &str) -> Result<(), Error> {
    if what.len() > MAX_DECISION_BYTES {
        return Err(what_needed());
    }
    if quote.len() > MAX_DECISION_BYTES {
        return Err(Error::invalid(format!("quote: at most {MAX_DECISION_BYTES} bytes")));
    }
    if what.is_empty() && !(decided_by.is_empty() && quote.is_empty()) {
        return Err(Error::invalid(DECISION_PARTS));
    }
    check_handles(&[("decided_by", decided_by)])
}

async fn record_document(
    pipe: &Pipe,
    project: &str,
    slug: &str,
    by: &Writer<'_>,
    decided_by: &str,
    what: &str,
    quote: &str,
) -> Result<LinkWritten, pgpipe::Error> {
    let sql =
        "SELECT out_status, out_detail, out_id, out_at FROM tracker.record_document_decision($1::uuid, $2, $3::uuid, \
               NULLIF($4, '')::uuid, $5, $6::uuid, $7, $8)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&project, Type::TEXT),
                (&slug, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
                (&decided_by, Type::TEXT),
                (&what, Type::TEXT),
                (&quote, Type::TEXT),
            ],
        )
        .await?;
    let status: String = row.get(0);
    Ok(link_written(&status, row.get(1), row.get(2), row.get(3)))
}

async fn record(
    pipe: &Pipe,
    item: &str,
    project: &str,
    by: &Writer<'_>,
    decided_by: &str,
    what: &str,
    quote: &str,
) -> Result<LinkWritten, pgpipe::Error> {
    let sql =
        "SELECT out_status, out_detail, out_id, out_at FROM tracker.record_decision($1::uuid, $2::uuid, $3::uuid, \
               NULLIF($4, '')::uuid, $5, $6::uuid, $7, $8)";
    let row = pipe
        .query_one(
            sql,
            &[
                (&item, Type::TEXT),
                (&project, Type::TEXT),
                (&by.actor, Type::TEXT),
                (&by.on_behalf_of, Type::TEXT),
                (&by.model, Type::TEXT),
                (&decided_by, Type::TEXT),
                (&what, Type::TEXT),
                (&quote, Type::TEXT),
            ],
        )
        .await?;
    let status: String = row.get(0);
    Ok(link_written(&status, row.get(1), row.get(2), row.get(3)))
}

impl Projects {
    /// The id of the user `decided_by` names (holding a role on `project`), else the caller's; for an
    /// agent caller the parent's ([`Self::effective_member`]).
    pub(crate) async fn decider(&self, caller: &Principal, project: &str, decided_by: String) -> Result<String, Error> {
        Ok(
            match self.effective_member("decided_by", project, caller, decided_by).await? {
                Some(named) => named.id,
                None => caller.id.clone(),
            },
        )
    }

    pub(crate) async fn item_decisions(
        &self,
        caller: Option<&Principal>,
        list: ListDecisions,
    ) -> Result<DecisionPage, Error> {
        let parsed = parse_query(&list.query)?;
        check_cursor_cap(&list.cursor)?;
        let limit = page_limit(list.limit)?;
        let (row, _) = self.visible_to(caller, &list.project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let before = decode(&list.cursor, &row.id)?;
        let mut items = Vec::with_capacity(parsed.items.len());
        for (project, n) in parsed.items {
            if project != row.key {
                return Err(Error::invalid(FOREIGN_ITEM));
            }
            items.push(n);
        }
        let filter = DecisionFilter {
            items,
            docs: parsed.docs,
            deciders: self.user_ids("decided_by", parsed.deciders).await?,
        };
        let mut rows = decision_store::of_project(&self.pipe, &row.id, &filter, before, limit + 1)
            .await
            .map_err(internal)?;
        let next = if rows.len() as i64 > limit {
            rows.truncate(limit as usize);
            rows.last()
                .map(|d| encode_cursor(&cursor_scope(&row.id), d.n))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mut ids: Vec<String> = decision_users(&rows).collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        let decisions = rows.into_iter().map(|d| decision_of(d, &row.key, &handles)).collect();
        Ok(DecisionPage { decisions, next })
    }

    pub(crate) async fn doc_record_decision(
        &self,
        caller: Principal,
        write: DocumentDecision,
    ) -> Result<Decision, Error> {
        if write.what.is_empty() {
            return Err(what_needed());
        }
        check_decision(&write.decided_by, &write.what, &write.quote)?;
        check_model(&write.model)?;
        check_handles(&[("on_behalf_of", &write.on_behalf_of)])?;
        if !is_slug(&write.slug) {
            return Err(Error::invalid(MALFORMED_SLUG));
        }
        let (project, held) = self.visible(&caller, &write.project).await?;
        if !project.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of)
            .await?;
        let decided_by = self.decider(&caller, &project.id, write.decided_by).await?;
        let handles = self.handles(vec![caller.id.clone(), decided_by.clone()]).await?;
        let obo = id_of(&on_behalf_of);
        let by = Writer {
            actor: &caller.id,
            on_behalf_of: &obo,
            model: &write.model,
        };
        let written = record_document(
            &self.pipe,
            &project.id,
            &write.slug,
            &by,
            &decided_by,
            &write.what,
            &write.quote,
        )
        .await
        .map_err(internal)?;
        let (id, at) = match written {
            LinkWritten::Done { id, at } => (id, at),
            LinkWritten::Purged(user) => {
                return Err(purged(
                    &user,
                    &caller,
                    &[("on_behalf_of", &obo), ("decided_by", &decided_by)],
                ));
            }
            LinkWritten::Gone => return Err(Error::not_found(UNKNOWN_DOCUMENT)),
            other => {
                tracing::error!(answer = ?other, "tracker: a document decision write answered an unknown status");
                return Err(Error::internal(
                    "tracker: a document decision write answered an unknown status",
                ));
            }
        };
        tracing::info!(document = %write.slug, by = %caller.id, decision = %id, "tracker: document decision recorded");
        let shown = |id: &str| {
            handles
                .get(id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string())
        };
        Ok(Decision {
            id,
            item: String::new(),
            document: write.slug,
            recorded_by: shown(&caller.id),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model: write.model,
            decided_by: shown(&decided_by),
            decided_at: at,
            what: write.what,
            quote: write.quote,
        })
    }

    pub(crate) async fn item_record_decision(
        &self,
        caller: Principal,
        write: RecordDecision,
    ) -> Result<Decision, Error> {
        if write.what.is_empty() {
            return Err(what_needed());
        }
        check_decision(&write.decided_by, &write.what, &write.quote)?;
        check_model(&write.model)?;
        check_handles(&[("on_behalf_of", &write.on_behalf_of)])?;
        let (project, held, item) = self.readable_item(&caller, &write.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of)
            .await?;
        let decided_by = self.decider(&caller, &project.id, write.decided_by).await?;
        let handles = self.handles(vec![caller.id.clone(), decided_by.clone()]).await?;
        let obo = id_of(&on_behalf_of);
        let by = Writer {
            actor: &caller.id,
            on_behalf_of: &obo,
            model: &write.model,
        };
        let written = record(
            &self.pipe,
            &item.id,
            &project.id,
            &by,
            &decided_by,
            &write.what,
            &write.quote,
        )
        .await
        .map_err(internal)?;
        let (id, at) = match written {
            LinkWritten::Done { id, at } => (id, at),
            LinkWritten::Purged(user) => {
                return Err(purged(
                    &user,
                    &caller,
                    &[("on_behalf_of", &obo), ("decided_by", &decided_by)],
                ));
            }
            LinkWritten::Gone => return Err(Error::not_found(UNKNOWN_ITEM)),
            other => {
                tracing::error!(answer = ?other, "tracker: a decision write answered an unknown status");
                return Err(Error::internal("tracker: a decision write answered an unknown status"));
            }
        };
        tracing::info!(item = %item.key, by = %caller.id, decision = %id, "tracker: decision recorded");
        let shown = |id: &str| {
            handles
                .get(id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER_NAME.to_string())
        };
        Ok(Decision {
            id,
            item: item.key,
            document: String::new(),
            recorded_by: shown(&caller.id),
            on_behalf_of: on_behalf_of.map(|n| n.handle).unwrap_or_default(),
            model: write.model,
            decided_by: shown(&decided_by),
            decided_at: at,
            what: write.what,
            quote: write.quote,
        })
    }
}
