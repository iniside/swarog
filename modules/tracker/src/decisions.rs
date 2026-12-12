//! The decision records: `trackerapi::Items::record_decision`, and the decision `set_state` records
//! when an item leaves `needs-decision` (`item_writes.rs`). Table and writes: `decision_schema.rs`.

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use pgpipe::Pipe;
use trackerapi::{Decision, MAX_DECISION_BYTES, WRITE};

use crate::items::{check_handles, check_model, id_of, purged, MAY_NOT_WRITE, UNKNOWN_ITEM};
use crate::link_store::{link_written, LinkWritten, Writer};
use crate::members::UNKNOWN_USER_NAME;
use crate::service::{holds, internal, Projects};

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

async fn record(
    pipe: &Pipe,
    item: &str,
    project: &str,
    by: &Writer<'_>,
    decided_by: &str,
    what: &str,
    quote: &str,
) -> Result<LinkWritten, pgpipe::Error> {
    let sql = "SELECT out_status, out_detail, out_id, out_at FROM tracker.record_decision($1::uuid, $2::uuid, $3::uuid, \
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
    /// The id of the user `decided_by` names (holding a role on `project`), else the caller's.
    pub(crate) async fn decider(&self, caller: &Principal, project: &str, decided_by: String) -> Result<String, Error> {
        Ok(match self.named_member("decided_by", project, decided_by).await? {
            Some(named) => named.id,
            None => caller.id.clone(),
        })
    }

    pub(crate) async fn item_record_decision(&self, caller: Principal, write: RecordDecision) -> Result<Decision, Error> {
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
        let on_behalf_of = self.named_member("on_behalf_of", &project.id, write.on_behalf_of).await?;
        let decided_by = self.decider(&caller, &project.id, write.decided_by).await?;
        let handles = self.handles(vec![caller.id.clone(), decided_by.clone()]).await?;
        let obo = id_of(&on_behalf_of);
        let by = Writer { actor: &caller.id, on_behalf_of: &obo, model: &write.model };
        let written = record(&self.pipe, &item.id, &project.id, &by, &decided_by, &write.what, &write.quote)
            .await
            .map_err(internal)?;
        let (id, at) = match written {
            LinkWritten::Done { id, at } => (id, at),
            LinkWritten::Purged(user) => {
                return Err(purged(&user, &caller, &[("on_behalf_of", &obo), ("decided_by", &decided_by)]));
            }
            LinkWritten::Gone => return Err(Error::not_found(UNKNOWN_ITEM)),
            other => {
                tracing::error!(answer = ?other, "tracker: a decision write answered an unknown status");
                return Err(Error::internal("tracker: a decision write answered an unknown status"));
            }
        };
        tracing::info!(item = %item.key, by = %caller.id, decision = %id, "tracker: decision recorded");
        let shown = |id: &str| handles.get(id).cloned().unwrap_or_else(|| UNKNOWN_USER_NAME.to_string());
        Ok(Decision {
            id,
            item: item.key,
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
