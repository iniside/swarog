//! The duplicate pair ops of `trackerapi::Items`: `duplicate_pairs` pages a project's pending pairs, `resolve_pair`
//! dismisses a pending pair or puts it off to the project's next scan, `merge_items` merges one item into another and
//! marks their pair merged. Each needs `admin` on the project, the arguments checked before any I/O, then one statement
//! (`dedupe_schema.rs`).

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::tokio_postgres::Row;
use trackerapi::{
    DuplicatePair, DuplicatePairs, ItemSummary, Merged, CLOSED_STATES, DECIDE, PAIR_DISMISSED, PAIR_LATER,
    RESOLVE_ACTIONS, RESOLVE_DISMISS, RESOLVE_LATER,
};

use crate::dedupe::SCAN_EVERY_DAYS;
use crate::item_store;
use crate::item_writes::landed;
use crate::items::{check_handles, check_model, id_of, item_of, purged, shown, Named};
use crate::query::page_limit;
use crate::service::{holds, internal, is_uuid, Projects, MALFORMED_CURSOR};

pub(crate) const UNKNOWN_PAIR: &str = "tracker: unknown duplicate pair";
pub(crate) const MALFORMED_PAIR: &str = "pair: not a pair id";

const PAIR_COLUMNS: &str = "out_id, out_project, out_similarity, out_state, out_resolved_by, out_found_at, \
                            out_lower_key, out_lower_id, out_lower_title, out_lower_state, out_lower_version, \
                            out_higher_key, out_higher_id, out_higher_title, out_higher_state, out_higher_version";

/// The arguments of [`trackerapi::Items::resolve_pair`] after the identity.
pub(crate) struct ResolvePair {
    pub(crate) project: String,
    pub(crate) pair: String,
    pub(crate) action: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

fn summary_at(row: &Row, at: usize) -> ItemSummary {
    ItemSummary {
        key: row.get(at),
        id: Some(row.get(at + 1)),
        title: Some(row.get(at + 2)),
        state: Some(row.get(at + 3)),
        version: Some(row.get(at + 4)),
        ..ItemSummary::default()
    }
}

/// The pair in the `tracker.pair_columns` columns of `row` from `at` on, its `resolved_by` left empty, and the id of
/// the user who resolved it.
fn pair_at(row: &Row, at: usize) -> (DuplicatePair, Option<String>) {
    let pair = DuplicatePair {
        id: row.get(at),
        project: row.get(at + 1),
        similarity: row.get(at + 2),
        state: row.get(at + 3),
        resolved_by: String::new(),
        found_at: row.get(at + 5),
        lower: summary_at(row, at + 6),
        higher: summary_at(row, at + 11),
    };
    (pair, row.get(at + 4))
}

fn encode_cursor(pair: &DuplicatePair) -> String {
    format!("{}:{}", pair.similarity, pair.id)
}

/// `similarity:id` of the last pair of the page before; `None` for an empty cursor.
fn decode_cursor(cursor: &str) -> Result<Option<(f32, String)>, Error> {
    if cursor.is_empty() {
        return Ok(None);
    }
    let malformed = || Error::invalid(MALFORMED_CURSOR);
    let (similarity, id) = cursor.split_once(':').ok_or_else(malformed)?;
    if similarity.len() > 16 || !is_uuid(id) {
        return Err(malformed());
    }
    let similarity: f32 = similarity.parse().map_err(|_| malformed())?;
    if !(0.0..=1.0).contains(&similarity) {
        return Err(malformed());
    }
    Ok(Some((similarity, id.to_owned())))
}

impl Projects {
    pub(crate) async fn pairs_page(
        &self,
        caller: Principal,
        project: String,
        cursor: String,
        limit: i64,
    ) -> Result<DuplicatePairs, Error> {
        let after = decode_cursor(&cursor)?;
        let limit = page_limit(limit)?;
        let (row, _) = self.administered(&caller, &project).await?;
        let (after_similarity, after_id) = match after {
            Some((similarity, id)) => (Some(similarity), id),
            None => (None, String::new()),
        };
        let sql = format!(
            "SELECT out_last_scan, out_next_scan, {PAIR_COLUMNS} FROM tracker.duplicate_pairs_page($1::uuid, \
             $2::text[], make_interval(days => $3), $4::real, NULLIF($5, '')::uuid, $6)"
        );
        let closed = CLOSED_STATES.to_vec();
        let fetch = (limit + 1) as i32;
        let rows = self
            .pipe
            .query(
                &sql,
                &[
                    (&row.id, Type::TEXT),
                    (&closed, Type::TEXT_ARRAY),
                    (&SCAN_EVERY_DAYS, Type::INT4),
                    (&after_similarity, Type::FLOAT4),
                    (&after_id, Type::TEXT),
                    (&fetch, Type::INT4),
                ],
            )
            .await
            .map_err(internal)?;
        let first = rows
            .first()
            .ok_or_else(|| Error::internal("tracker: the duplicate pair page answered no row"))?;
        let last_scan: Option<String> = first.get(0);
        let next_scan: String = first.get(1);
        let mut pairs: Vec<DuplicatePair> = rows
            .iter()
            .filter(|r| r.get::<_, Option<String>>(2).is_some())
            .map(|r| pair_at(r, 2).0)
            .collect();
        let next = if pairs.len() as i64 > limit {
            pairs.truncate(limit as usize);
            pairs.last().map(encode_cursor).unwrap_or_default()
        } else {
            String::new()
        };
        Ok(DuplicatePairs {
            pairs,
            last_scan: last_scan.unwrap_or_default(),
            next_scan,
            next,
        })
    }

    pub(crate) async fn pair_resolve(&self, caller: Principal, resolve: ResolvePair) -> Result<DuplicatePair, Error> {
        let state = match resolve.action.as_str() {
            RESOLVE_DISMISS => PAIR_DISMISSED,
            RESOLVE_LATER => PAIR_LATER,
            _ => {
                return Err(Error::invalid(format!(
                    "action: one of {}",
                    RESOLVE_ACTIONS.join(", ")
                )))
            }
        };
        if !is_uuid(&resolve.pair) {
            return Err(Error::invalid(MALFORMED_PAIR));
        }
        check_model(&resolve.model)?;
        check_handles(&[("on_behalf_of", &resolve.on_behalf_of)])?;
        let (row, _) = self.administered(&caller, &resolve.project).await?;
        // As every tracker write: an agent acts only for its owner (AGENT_FOR_OWNER), and the pair records both.
        let on_behalf_of = id_of(
            &self
                .effective_member("on_behalf_of", &row.id, &caller, resolve.on_behalf_of)
                .await?,
        );
        let sql = format!(
            "SELECT out_status, out_detail, {PAIR_COLUMNS} \
             FROM tracker.resolve_pair($1::uuid, $2::uuid, $3, $4::uuid, NULLIF($5, '')::uuid, $6)"
        );
        let found = self
            .pipe
            .query_one(
                &sql,
                &[
                    (&row.id, Type::TEXT),
                    (&resolve.pair, Type::TEXT),
                    (&state, Type::TEXT),
                    (&caller.id, Type::TEXT),
                    (&on_behalf_of, Type::TEXT),
                    (&resolve.model, Type::TEXT),
                ],
            )
            .await
            .map_err(internal)?;
        let status: String = found.get(0);
        let detail: Option<String> = found.get(1);
        match status.as_str() {
            "ok" => {}
            "purged" => {
                return Err(purged(
                    &detail.unwrap_or_default(),
                    &caller,
                    &[("on_behalf_of", &on_behalf_of)],
                ))
            }
            "gone" => return Err(Error::not_found(UNKNOWN_PAIR)),
            "state" => {
                return Err(Error::conflict(format!(
                    "pair: the pair is {}, not pending",
                    detail.unwrap_or_default()
                )))
            }
            _ => {
                tracing::error!(status = %status, "tracker: a pair resolve answered an unknown status");
                return Err(Error::internal(format!("tracker: a pair resolve answered {status}")));
            }
        }
        let (mut pair, resolved_by) = pair_at(&found, 2);
        let handles = self.handles(resolved_by.iter().cloned().collect()).await?;
        pair.resolved_by = shown(&handles, &resolved_by);
        tracing::info!(
            project = %row.id,
            by = %caller.id,
            on_behalf_of = %on_behalf_of,
            model = %resolve.model,
            pair = %pair.id,
            state = %pair.state,
            "tracker: duplicate pair resolved"
        );
        Ok(pair)
    }
}

pub(crate) const SAME_ITEM: &str = "into: an item other than from";
pub(crate) const TWO_PROJECTS: &str = "into: an item of the project of from";
pub(crate) const STEP_TASK: &str = "from: a plan step's task is never the merged item; merge the other way";

/// The arguments of [`trackerapi::Items::merge_items`] after the identity.
pub(crate) struct MergeItems {
    pub(crate) from: String,
    pub(crate) into: String,
    pub(crate) expected_from_version: i64,
    pub(crate) expected_into_version: i64,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

fn stale_version(field: &str, version: i64) -> Error {
    Error::conflict(format!("{field}: the item is at version {version}"))
}

/// Every cap of a merge, checked before any I/O.
fn check_merge(merge: &MergeItems) -> Result<(), Error> {
    for (field, version) in [
        ("expected_from_version", merge.expected_from_version),
        ("expected_into_version", merge.expected_into_version),
    ] {
        if version < 1 {
            return Err(Error::invalid(format!("{field}: at least 1")));
        }
    }
    if merge.from == merge.into {
        return Err(Error::invalid(SAME_ITEM));
    }
    check_model(&merge.model)?;
    check_handles(&[("on_behalf_of", &merge.on_behalf_of)])
}

impl Projects {
    pub(crate) async fn items_merge(&self, caller: Principal, merge: MergeItems) -> Result<Merged, Error> {
        check_merge(&merge)?;
        let (project, _, from) = self.readable_item(&caller, &merge.from).await?;
        let (into_project, _, into) = self.readable_item(&caller, &merge.into).await?;
        if into_project.id != project.id {
            return Err(Error::invalid(TWO_PROJECTS));
        }
        let (_, held) = self.administered(&caller, &project.key).await?;
        if from.version != merge.expected_from_version {
            return Err(stale_version("expected_from_version", from.version));
        }
        if into.version != merge.expected_into_version {
            return Err(stale_version("expected_into_version", into.version));
        }
        // As every tracker write: an agent acts only for its owner (AGENT_FOR_OWNER), and the items and the pair
        // record both.
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, merge.on_behalf_of)
            .await?;
        let mut handles = self.item_handles(&from).await?;
        handles.extend(self.item_handles(&into).await?);
        if let Some(Named { id, handle }) = on_behalf_of.clone() {
            handles.insert(id, handle);
        }
        let on_behalf_of = id_of(&on_behalf_of);
        let closed = CLOSED_STATES.to_vec();
        let may_decide = holds(&held, DECIDE);
        let rows = self
            .pipe
            .query(
                "SELECT * FROM tracker.merge_items($1::uuid, $2::uuid, $3::uuid, $4, $5, $6::text[], $7, $8::uuid, \
                 NULLIF($9, '')::uuid, $10)",
                &[
                    (&project.id, Type::TEXT),
                    (&from.id, Type::TEXT),
                    (&into.id, Type::TEXT),
                    (&merge.expected_from_version, Type::INT8),
                    (&merge.expected_into_version, Type::INT8),
                    (&closed, Type::TEXT_ARRAY),
                    (&may_decide, Type::BOOL),
                    (&caller.id, Type::TEXT),
                    (&on_behalf_of, Type::TEXT),
                    (&merge.model, Type::TEXT),
                ],
            )
            .await
            .map_err(internal)?;
        let first = rows
            .first()
            .ok_or_else(|| Error::internal("tracker: a merge answered no row"))?;
        let status: String = first.get(0);
        let detail: Option<String> = first.get(1);
        let detail = detail.unwrap_or_default();
        let version = || {
            detail
                .parse::<i64>()
                .map_err(|_| Error::internal(format!("tracker: a merge answered {status} {detail}")))
        };
        match status.as_str() {
            "stale-from" => return Err(stale_version("expected_from_version", version()?)),
            "stale-into" => return Err(stale_version("expected_into_version", version()?)),
            "closed" => return Err(Error::invalid(format!("from: the item is {detail}, closed"))),
            "step-task" => return Err(Error::invalid(STEP_TASK)),
            _ => {}
        }
        let stored = [("on_behalf_of", &*on_behalf_of)];
        let merged = landed(item_store::written(first, &from.key, &project.id), &caller, &stored)?;
        let survivor = rows
            .get(1)
            .ok_or_else(|| Error::internal("tracker: a merge answered one item"))?;
        let moved_links: i64 = survivor.get(26);
        let moved_comments: i64 = survivor.get(27);
        let survivor = landed(item_store::written(survivor, &into.key, &project.id), &caller, &stored)?;
        tracing::info!(
            project = %project.id,
            by = %caller.id,
            on_behalf_of = %on_behalf_of,
            model = %merge.model,
            from = %merged.key,
            into = %survivor.key,
            moved_links,
            moved_comments,
            "tracker: items merged"
        );
        Ok(Merged {
            merged: item_of(merged, &handles),
            into: item_of(survivor, &handles),
            moved_links,
            moved_comments,
        })
    }
}
