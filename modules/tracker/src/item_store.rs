//! The item rows, one statement per function on the pgpipe handle. Every project, area and user id
//! is a canonical uuid.

use pgpipe::tokio_postgres::types::{ToSql, Type};
use pgpipe::tokio_postgres::{Row, Transaction};
use pgpipe::{Error, Param, Pipe};

use trackerapi::{Candidate, ItemMilestone, ItemPlan, CLOSED_STATES, MAX_CANDIDATES, SIMILARITY_THRESHOLD};

use crate::link_store::{Mentions, Scope};
use crate::query::{Filters, Position, Sort};
use crate::store::ProjectRow;

/// What a create stores; an empty `priority`, `area`, `delegate` or `on_behalf_of` is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewItem {
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    /// Empty runs the duplicate check.
    pub(crate) distinct_because: String,
    /// The item keys of `body`, linked as mentions.
    pub(crate) mentions: Mentions,
    /// The token of a claim the actor holds, whose item the new one is discovered from; empty for none.
    pub(crate) claim_token: String,
    /// The milestone the item is created on; empty for none.
    pub(crate) milestone: String,
}

/// What [`create`] answers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Created {
    Item {
        id: String,
        key: String,
        at: String,
        /// The title of its milestone.
        milestone: Option<String>,
    },
    /// Open items the new one may duplicate; nothing was written.
    Similar(Vec<Candidate>),
    /// A user of the write is deleted.
    Purged(String),
    /// The project is gone.
    Gone,
    /// The project's registration is pending.
    Pending,
    /// The claim token names no unlapsed claim of the actor on an item it reads.
    NoClaim,
    /// The project has no such milestone.
    NoMilestone,
    MilestoneClosed,
    /// `what` is no live row; `live` lists the live ones, empty when there are none.
    Refused {
        what: Refusal,
        live: String,
    },
    /// A status `tracker.create_item` does not answer.
    Unexpected(String),
}

/// The live-row check a write failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    Type,
    Priority,
    Flags,
    Area,
    AreaArchived,
}

/// An item row with its users as ids, `None` for none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ItemRow {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) state: String,
    pub(crate) owner: Option<String>,
    pub(crate) delegate: Option<String>,
    pub(crate) created_by: Option<String>,
    pub(crate) on_behalf_of: Option<String>,
    /// The sweep cleared `on_behalf_of`.
    pub(crate) on_behalf_of_deleted: bool,
    pub(crate) model: String,
    pub(crate) version: i64,
    pub(crate) created_at: String,
    pub(crate) updated_at: String,
    /// Empty unless the state is `needs-decision`.
    pub(crate) decision_subject: String,
    pub(crate) claimed_by: Option<String>,
    pub(crate) claimed_for: Option<String>,
    pub(crate) claim_model: String,
    /// Empty without a claim.
    pub(crate) claim_expires_at: String,
    /// Read only by [`ItemRow::with_milestone`]; `None` from [`ItemRow::from_row`].
    pub(crate) milestone: Option<ItemMilestone>,
}

/// `$call`, a write function answering a status, a detail and the `tracker.item_columns`, with the item's
/// `tracker.item_milestone` after them, as [`written`] reads it.
macro_rules! with_milestone {
    ($call:literal) => {
        concat!(
            "SELECT w.*, m.* FROM ",
            $call,
            " w LEFT JOIN LATERAL tracker.item_milestone(w.out_id::uuid) m ON true"
        )
    };
}
pub(crate) use with_milestone;

impl ItemRow {
    /// The `tracker.item_columns` of `row` from column `at` on.
    pub(crate) fn from_row(row: &Row, at: usize, key: String, project: String) -> ItemRow {
        ItemRow {
            id: row.get(at),
            key,
            project,
            title: row.get(at + 1),
            body: row.get(at + 2),
            item_type: row.get(at + 3),
            priority: row.get(at + 4),
            flags: row.get(at + 5),
            area: row.get(at + 6),
            state: row.get(at + 7),
            owner: row.get(at + 8),
            delegate: row.get(at + 9),
            created_by: row.get(at + 10),
            on_behalf_of: row.get(at + 11),
            on_behalf_of_deleted: row.get(at + 12),
            model: row.get(at + 13),
            version: row.get(at + 14),
            created_at: row.get(at + 15),
            updated_at: row.get(at + 16),
            decision_subject: row.get(at + 17),
            claimed_by: row.get(at + 18),
            claimed_for: row.get(at + 19),
            claim_model: row.get(at + 20),
            claim_expires_at: row.get(at + 21),
            milestone: None,
        }
    }

    /// [`Self::from_row`] with the item's milestone, the `tracker.item_milestone` columns after the item's.
    pub(crate) fn with_milestone(row: &Row, at: usize, key: String, project: String) -> ItemRow {
        let id: Option<String> = row.get(at + 22);
        let title: Option<String> = row.get(at + 23);
        ItemRow {
            milestone: id.map(|id| ItemMilestone {
                id,
                title: title.unwrap_or_default(),
            }),
            ..ItemRow::from_row(row, at, key, project)
        }
    }
}

/// What [`set_fields`] stores; an empty field is not given, `clear` names the fields to clear.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldsWrite {
    pub(crate) item: String,
    pub(crate) project: String,
    pub(crate) expected_version: i64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) item_type: String,
    pub(crate) priority: String,
    pub(crate) flags: Vec<String>,
    pub(crate) area: String,
    pub(crate) owner: String,
    pub(crate) delegate: String,
    pub(crate) clear: Vec<String>,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    /// The item keys of a given `body`, linked as mentions when the body changes.
    pub(crate) mentions: Mentions,
}

/// What [`set_state`] stores; an empty `subject`, `on_behalf_of`, `decided_by` or `what` is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StateWrite {
    pub(crate) item: String,
    pub(crate) project: String,
    pub(crate) expected_version: i64,
    pub(crate) state: String,
    pub(crate) subject: String,
    /// The actor holds `decide` on the project.
    pub(crate) may_decide: bool,
    pub(crate) actor: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
    /// The projects whose items' `blocks` links count for [`trackerapi::STATE_BLOCKED`].
    pub(crate) scope: Scope,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
}

/// What an item write answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Written {
    Item(Box<ItemRow>),
    /// A user of the write is deleted.
    Purged(String),
    /// The item is gone.
    Gone,
    /// The item is at this version, not the expected one.
    Stale(i64),
    /// The write changes nothing.
    Unchanged,
    /// The item is `needs-decision` and the actor may not decide.
    MayNotDecide,
    /// The item leaves `needs-decision` with no decision.
    NoDecision,
    /// A decision with a move that does not leave `needs-decision`.
    DecisionUnused,
    /// Entering this state needs a link the item does not have.
    NeedsLink(String),
    /// A claim's item is in this state, neither open nor in progress.
    NotClaimable(String),
    /// The item holds an unlapsed claim lease.
    Claimed,
    /// The token is not the item's claim token.
    StaleToken,
    /// The item holds no claim.
    NoClaim,
    /// A release without the token by neither the `claimed_for` user nor a project admin.
    NotYours,
    /// The item's project has no such milestone.
    NoMilestone,
    MilestoneClosed,
    Refused {
        what: Refusal,
        live: String,
    },
    Unexpected(String),
}

pub(crate) fn refusal(status: &str) -> Option<Refusal> {
    Some(match status {
        "type" => Refusal::Type,
        "priority" => Refusal::Priority,
        "flags" => Refusal::Flags,
        "area" => Refusal::Area,
        "area-archived" => Refusal::AreaArchived,
        _ => return None,
    })
}

pub(crate) fn written(row: &Row, key: &str, project: &str) -> Written {
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    let detail = detail.unwrap_or_default();
    match status.as_str() {
        "ok" => Written::Item(Box::new(ItemRow::with_milestone(
            row,
            2,
            key.to_string(),
            project.to_string(),
        ))),
        "purged" => Written::Purged(detail),
        "gone" => Written::Gone,
        "stale" => match detail.parse() {
            Ok(version) => Written::Stale(version),
            Err(_) => Written::Unexpected(format!("stale {detail}")),
        },
        "unchanged" => Written::Unchanged,
        "decide" => Written::MayNotDecide,
        "no-decision" => Written::NoDecision,
        "decision-unused" => Written::DecisionUnused,
        "link" => Written::NeedsLink(detail),
        "state" => Written::NotClaimable(detail),
        "claimed" => Written::Claimed,
        "stale-token" => Written::StaleToken,
        "no-claim" => Written::NoClaim,
        "not-yours" => Written::NotYours,
        "gone-milestone" => Written::NoMilestone,
        "closed-milestone" => Written::MilestoneClosed,
        other => match refusal(other) {
            Some(what) => Written::Refused { what, live: detail },
            None => Written::Unexpected(status),
        },
    }
}

/// `tracker.set_item_fields`'s call (`item_write_schema.rs`).
const SET_FIELDS_SQL: &str = with_milestone!(
    "tracker.set_item_fields($1::uuid, $2::uuid, $3, NULLIF($4, ''), NULLIF($5, ''), \
     NULLIF($6, ''), NULLIF($7, ''), NULLIF($8::text[], '{}'), NULLIF($9, '')::uuid, NULLIF($10, '')::uuid, \
     NULLIF($11, '')::uuid, $12::text[], $13::uuid, NULLIF($14, '')::uuid, $15, $16::text[], $17::bigint[], \
     $18, $19::text[]::uuid[])"
);

fn fields_params(write: &FieldsWrite) -> [Param<'_>; 19] {
    [
        (&write.item, Type::TEXT),
        (&write.project, Type::TEXT),
        (&write.expected_version, Type::INT8),
        (&write.title, Type::TEXT),
        (&write.body, Type::TEXT),
        (&write.item_type, Type::TEXT),
        (&write.priority, Type::TEXT),
        (&write.flags, Type::TEXT_ARRAY),
        (&write.area, Type::TEXT),
        (&write.owner, Type::TEXT),
        (&write.delegate, Type::TEXT),
        (&write.clear, Type::TEXT_ARRAY),
        (&write.actor, Type::TEXT),
        (&write.on_behalf_of, Type::TEXT),
        (&write.model, Type::TEXT),
        (&write.mentions.keys, Type::TEXT_ARRAY),
        (&write.mentions.ns, Type::INT8_ARRAY),
        (&write.mentions.scope.all, Type::BOOL),
        (&write.mentions.scope.readable, Type::TEXT_ARRAY),
    ]
}

/// Changes the fields of the item `key` of `project` in `tracker.set_item_fields`'s one
/// transaction (`item_write_schema.rs`).
pub(crate) async fn set_fields(pipe: &Pipe, write: &FieldsWrite, key: &str, project: &str) -> Result<Written, Error> {
    let row = pipe.query_one(SET_FIELDS_SQL, &fields_params(write)).await?;
    Ok(written(&row, key, project))
}

/// [`set_fields`] inside the caller's transaction, after the locks it took (`plan_step_guard.rs`).
pub(crate) async fn set_fields_in(
    tx: &Transaction<'_>,
    write: &FieldsWrite,
    key: &str,
    project: &str,
) -> Result<Written, Error> {
    let params = fields_params(write);
    let types: Vec<Type> = params.iter().map(|(_, ty)| ty.clone()).collect();
    let statement = tx.prepare_typed(SET_FIELDS_SQL, &types).await.map_err(Error::Db)?;
    let values: Vec<&(dyn ToSql + Sync)> = params.iter().map(|(value, _)| *value).collect();
    let row = tx.query_one(&statement, &values).await.map_err(Error::Db)?;
    Ok(written(&row, key, project))
}

/// Moves the item `key` of `project` in `tracker.set_item_state`'s one transaction.
pub(crate) async fn set_state(pipe: &Pipe, write: &StateWrite, key: &str, project: &str) -> Result<Written, Error> {
    let sql = with_milestone!(
        "tracker.set_item_state($1::uuid, $2::uuid, $3, $4, NULLIF($5, ''), $6, $7::uuid, \
         NULLIF($8, '')::uuid, $9, $10, $11::text[]::uuid[], NULLIF($12, '')::uuid, NULLIF($13, ''), $14)"
    );
    let row = pipe
        .query_one(
            sql,
            &[
                (&write.item, Type::TEXT),
                (&write.project, Type::TEXT),
                (&write.expected_version, Type::INT8),
                (&write.state, Type::TEXT),
                (&write.subject, Type::TEXT),
                (&write.may_decide, Type::BOOL),
                (&write.actor, Type::TEXT),
                (&write.on_behalf_of, Type::TEXT),
                (&write.model, Type::TEXT),
                (&write.scope.all, Type::BOOL),
                (&write.scope.readable, Type::TEXT_ARRAY),
                (&write.decided_by, Type::TEXT),
                (&write.what, Type::TEXT),
                (&write.quote, Type::TEXT),
            ],
        )
        .await?;
    Ok(written(&row, key, project))
}

/// [`MAX_CANDIDATES`] as the SQL `LIMIT` of the duplicate check.
const CANDIDATE_LIMIT: i32 = MAX_CANDIDATES as i32;

/// Creates the item in `tracker.create_item`'s one transaction (`item_schema.rs`).
pub(crate) async fn create(pipe: &Pipe, new: &NewItem) -> Result<Created, Error> {
    let sql = "SELECT out_status, out_detail, out_id, out_key, out_at, out_title, out_state, out_score \
               FROM tracker.create_item($1::uuid, $2, $3, $4, NULLIF($5, ''), $6::text[], NULLIF($7, '')::uuid, \
               $8::uuid, NULLIF($9, '')::uuid, $10::uuid, NULLIF($11, '')::uuid, $12, NULLIF($13, ''), \
               $14::text[], $15::real, $16::integer, $17::text[], $18::bigint[], $19, $20::text[]::uuid[], NULLIF($21, '')::uuid, \
               NULLIF($22, '')::uuid)";
    let closed = CLOSED_STATES.to_vec();
    let rows = pipe
        .query(
            sql,
            &[
                (&new.project, Type::TEXT),
                (&new.title, Type::TEXT),
                (&new.body, Type::TEXT),
                (&new.item_type, Type::TEXT),
                (&new.priority, Type::TEXT),
                (&new.flags, Type::TEXT_ARRAY),
                (&new.area, Type::TEXT),
                (&new.owner, Type::TEXT),
                (&new.delegate, Type::TEXT),
                (&new.actor, Type::TEXT),
                (&new.on_behalf_of, Type::TEXT),
                (&new.model, Type::TEXT),
                (&new.distinct_because, Type::TEXT),
                (&closed, Type::TEXT_ARRAY),
                (&SIMILARITY_THRESHOLD, Type::FLOAT4),
                (&CANDIDATE_LIMIT, Type::INT4),
                (&new.mentions.keys, Type::TEXT_ARRAY),
                (&new.mentions.ns, Type::INT8_ARRAY),
                (&new.mentions.scope.all, Type::BOOL),
                (&new.mentions.scope.readable, Type::TEXT_ARRAY),
                (&new.claim_token, Type::TEXT),
                (&new.milestone, Type::TEXT),
            ],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(Created::Unexpected("no row".to_string()));
    };
    let status: String = row.get(0);
    let detail: Option<String> = row.get(1);
    Ok(match status.as_str() {
        "ok" => Created::Item {
            id: row.get(2),
            key: row.get(3),
            at: row.get(4),
            milestone: detail,
        },
        "similar" => Created::Similar(
            rows.iter()
                .map(|row| Candidate {
                    key: row.get(3),
                    title: row.get(5),
                    state: row.get(6),
                    score: row.get(7),
                })
                .collect(),
        ),
        "purged" => Created::Purged(detail.unwrap_or_default()),
        "gone" => Created::Gone,
        "pending" => Created::Pending,
        "claim" => Created::NoClaim,
        "gone-milestone" => Created::NoMilestone,
        "closed-milestone" => Created::MilestoneClosed,
        other => match refusal(other) {
            Some(what) => Created::Refused {
                what,
                live: detail.unwrap_or_default(),
            },
            None => Created::Unexpected(status),
        },
    })
}

/// What a list keeps; every list is ANDed, an empty one no filter. In both [`Filters`] every user is an id, every
/// milestone a title and every plan a slug of the project.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ListFilter {
    pub(crate) keep: Filters,
    pub(crate) exclude: Filters,
    pub(crate) has: Vec<String>,
    pub(crate) no: Vec<String>,
    pub(crate) linked_keys: Vec<String>,
    pub(crate) linked_ns: Vec<i64>,
    /// The words, space-separated; empty for none.
    pub(crate) words: String,
}

/// The page [`list`] reads: at most `limit` items after `after` in the order `sort`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ListPage {
    pub(crate) sort: Sort,
    pub(crate) after: Position,
    pub(crate) limit: i64,
    pub(crate) with_body: bool,
}

/// An item [`list`] answers.
#[derive(Clone, Debug)]
pub(crate) struct Listed {
    pub(crate) at: Position,
    pub(crate) item: ItemRow,
    pub(crate) plan: Option<ItemPlan>,
}

/// The `tracker.list_items` arguments of `filters`, in the function's order.
fn filter_params(filters: &Filters) -> [Param<'_>; 12] {
    [
        (&filters.states, Type::TEXT_ARRAY),
        (&filters.types, Type::TEXT_ARRAY),
        (&filters.priorities, Type::TEXT_ARRAY),
        (&filters.flags, Type::TEXT_ARRAY),
        (&filters.areas, Type::TEXT_ARRAY),
        (&filters.owners, Type::TEXT_ARRAY),
        (&filters.delegates, Type::TEXT_ARRAY),
        (&filters.claimed_for, Type::TEXT_ARRAY),
        (&filters.on_behalf_of, Type::TEXT_ARRAY),
        (&filters.models, Type::TEXT_ARRAY),
        (&filters.milestones, Type::TEXT_ARRAY),
        (&filters.plans, Type::TEXT_ARRAY),
    ]
}

/// The `page` of items of `project` that `filter` keeps; `body` empty unless the page is `with_body`. `scope` is what a
/// `linked:` far end must be read through.
pub(crate) async fn list(
    pipe: &Pipe,
    project: &ProjectRow,
    filter: &ListFilter,
    scope: &Scope,
    page: ListPage,
) -> Result<Vec<Listed>, Error> {
    let sql = "SELECT * FROM tracker.list_items($1::uuid, $2, $3, $4, $5, $6, \
               $7, $8, $9, $10, $11, $12::text[]::uuid[], $13::text[]::uuid[], $14::text[]::uuid[], \
               $15::text[]::uuid[], $16, $17, $18, \
               $19, $20, $21, $22, $23, $24::text[]::uuid[], $25::text[]::uuid[], $26::text[]::uuid[], \
               $27::text[]::uuid[], $28, $29, $30, \
               $31, $32, $33, $34, $35, $36, $37, $38::text[]::uuid[])";
    let sort = page.sort.name();
    let mut params: Vec<Param<'_>> = vec![
        (&project.id, Type::TEXT),
        (&sort, Type::TEXT),
        (&page.after.key, Type::INT8),
        (&page.after.n, Type::INT8),
        (&page.limit, Type::INT8),
        (&page.with_body, Type::BOOL),
    ];
    params.extend(filter_params(&filter.keep));
    params.extend(filter_params(&filter.exclude));
    let rest: [Param<'_>; 8] = [
        (&filter.has, Type::TEXT_ARRAY),
        (&filter.no, Type::TEXT_ARRAY),
        (&filter.linked_keys, Type::TEXT_ARRAY),
        (&filter.linked_ns, Type::INT8_ARRAY),
        (&filter.words, Type::TEXT),
        (&SIMILARITY_THRESHOLD, Type::FLOAT4),
        (&scope.all, Type::BOOL),
        (&scope.readable, Type::TEXT_ARRAY),
    ];
    params.extend(rest);
    let rows = pipe.query(sql, &params).await?;
    Ok(rows
        .iter()
        .map(|row| {
            let n: i64 = row.get(0);
            let slug: Option<String> = row.get("out_plan");
            let title: Option<String> = row.get("out_plan_title");
            Listed {
                at: Position { key: row.get(1), n },
                item: ItemRow::with_milestone(row, 2, format!("{}-{n}", project.key), project.id.clone()),
                plan: slug.map(|slug| ItemPlan {
                    slug,
                    title: title.unwrap_or_default(),
                }),
            }
        })
        .collect())
}

/// The item `n` of the project keyed `project_key`, with its project's row.
pub(crate) async fn by_key(pipe: &Pipe, project_key: &str, n: i64) -> Result<Option<(ProjectRow, ItemRow)>, Error> {
    let sql = "SELECT p.id::text, p.key, p.name, p.description, p.public, p.registered_by::text, p.granted, c.*, m.* \
               FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id \
               CROSS JOIN LATERAL tracker.item_columns(i.id) c \
               LEFT JOIN LATERAL tracker.item_milestone(i.id) m ON true WHERE p.key = $1 AND i.n = $2";
    let Some(row) = pipe
        .query_opt(sql, &[(&project_key, Type::TEXT), (&n, Type::INT8)])
        .await?
    else {
        return Ok(None);
    };
    let project = ProjectRow::from_row(&row);
    let item = ItemRow::with_milestone(&row, 7, format!("{}-{n}", project.key), project.id.clone());
    Ok(Some((project, item)))
}
