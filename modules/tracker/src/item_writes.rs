//! The item writes `set_fields` and `set_state` (`trackerapi::Items`). Each checks its caps,
//! reads the item and the caller's actions, resolves every handle it names and looks up the
//! handles of the item's users before its one statement (`item_write_schema.rs`), so a landed
//! write needs no further call to answer.

use authzapi::Principal;
use opsapi::Error;
use trackerapi::{
    Item, CLEARABLE, DECIDE, MAX_MENTIONS, MAX_SUBJECT_BYTES, STATES, STATE_BLOCKED, STATE_NEEDS_DECISION, WRITE,
};

use crate::claims::{CLAIMED, NOT_CLAIMABLE, NOT_YOURS, NO_CLAIM, STALE_TOKEN};
use crate::decisions::{check_decision, DECISION_NEEDED, DECISION_UNUSED};
use crate::item_store::{self, ItemRow, Written};
use crate::items::{
    check_fields, check_handles, check_model, flag_set, id_of, item_of, purged, refused, GivenFields, Named,
    MAY_NOT_WRITE, UNKNOWN_ITEM,
};
use crate::link_store::{Mentions, Scope};
use crate::milestones::{MILESTONE_CLOSED, UNKNOWN_MILESTONE};
use crate::service::{holds, internal, Projects};

pub(crate) const NOTHING_TO_CHANGE: &str = "tracker: the write changes nothing";
pub(crate) const MAY_NOT_DECIDE: &str = "tracker: leaving needs-decision needs decide on the project";
pub(crate) const REPEATED_CLEAR: &str = "clear: a field is repeated";
pub(crate) const NO_VERSION: &str = "expected_version: at least 1";
pub(crate) const SUBJECT_NEEDED: &str = "subject: needed to enter needs-decision";
pub(crate) const SUBJECT_UNUSED: &str = "subject: only for needs-decision";

/// The arguments of [`trackerapi::Items::set_fields`] after the identity.
pub(crate) struct SetFields {
    pub(crate) key: String,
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
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::Items::set_state`] after the identity.
pub(crate) struct SetState {
    pub(crate) key: String,
    pub(crate) expected_version: i64,
    pub(crate) state: String,
    pub(crate) subject: String,
    pub(crate) decided_by: String,
    pub(crate) what: String,
    pub(crate) quote: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

pub(crate) fn stale(version: i64) -> Error {
    Error::conflict(format!("expected_version: the item is at version {version}"))
}

pub(crate) fn check_version(expected_version: i64) -> Result<(), Error> {
    if expected_version < 1 {
        return Err(Error::invalid(NO_VERSION));
    }
    Ok(())
}

/// Every cap of a field write, checked before its first pool, authz or directory call.
fn check_set_fields(write: &SetFields) -> Result<(), Error> {
    check_version(write.expected_version)?;
    let given = GivenFields {
        title: &write.title,
        body: &write.body,
        flags: &write.flags,
        area: &write.area,
        owner: &write.owner,
        delegate: &write.delegate,
    };
    check_fields(&given, &write.model, &write.on_behalf_of)?;
    for (i, field) in write.clear.iter().enumerate() {
        let also_given = match field.as_str() {
            "delegate" => !write.delegate.is_empty(),
            "area" => !write.area.is_empty(),
            "flags" => !write.flags.is_empty(),
            "body" => !write.body.is_empty(),
            "priority" => !write.priority.is_empty(),
            _ => return Err(Error::invalid(format!("clear: each one of {}", CLEARABLE.join(", ")))),
        };
        if write.clear[..i].contains(field) {
            return Err(Error::invalid(REPEATED_CLEAR));
        }
        if also_given {
            return Err(Error::invalid(format!("{field}: both given and cleared")));
        }
    }
    Ok(())
}

/// Every cap of a state write, checked before its first pool, authz or directory call.
fn check_set_state(write: &SetState) -> Result<(), Error> {
    check_version(write.expected_version)?;
    if !STATES.contains(&write.state.as_str()) {
        return Err(Error::invalid(format!("state: not one of {}", STATES.join(", "))));
    }
    if write.subject.len() > MAX_SUBJECT_BYTES {
        return Err(Error::invalid(format!("subject: at most {MAX_SUBJECT_BYTES} bytes")));
    }
    match (write.state == STATE_NEEDS_DECISION, write.subject.is_empty()) {
        (true, true) => return Err(Error::invalid(SUBJECT_NEEDED)),
        (false, false) => return Err(Error::invalid(SUBJECT_UNUSED)),
        _ => {}
    }
    check_decision(&write.decided_by, &write.what, &write.quote)?;
    if write.state == STATE_NEEDS_DECISION && !write.what.is_empty() {
        return Err(Error::invalid(DECISION_UNUSED));
    }
    check_model(&write.model)?;
    check_handles(&[("on_behalf_of", &write.on_behalf_of)])
}

/// The answer of a write statement; `stored` names each user the write stores with its field.
pub(crate) fn landed(written: Written, caller: &Principal, stored: &[(&str, &str)]) -> Result<ItemRow, Error> {
    match written {
        Written::Item(row) => Ok(*row),
        Written::Purged(user) => Err(purged(&user, caller, stored)),
        Written::Gone => Err(Error::not_found(UNKNOWN_ITEM)),
        Written::Stale(version) => Err(stale(version)),
        Written::Unchanged => Err(Error::invalid(NOTHING_TO_CHANGE)),
        Written::MayNotDecide => Err(Error::forbidden(MAY_NOT_DECIDE)),
        Written::NoDecision => Err(Error::invalid(DECISION_NEEDED)),
        Written::DecisionUnused => Err(Error::invalid(DECISION_UNUSED)),
        Written::NeedsLink(state) => Err(Error::invalid(match state.as_str() {
            "duplicate" => "state: duplicate needs an outgoing duplicates link",
            _ => "state: blocked needs an incoming blocks link from an item the caller reads",
        })),
        Written::Refused { what, live } => Err(refused(what, &live)),
        Written::NotClaimable(state) => Err(Error::invalid(format!("{NOT_CLAIMABLE}; the item is {state}"))),
        Written::Claimed => Err(Error::conflict(CLAIMED)),
        Written::StaleToken => Err(Error::conflict(STALE_TOKEN)),
        Written::NoClaim => Err(Error::invalid(NO_CLAIM)),
        Written::NotYours => Err(Error::forbidden(NOT_YOURS)),
        Written::NoMilestone => Err(Error::not_found(UNKNOWN_MILESTONE)),
        Written::MilestoneClosed => Err(Error::invalid(MILESTONE_CLOSED)),
        Written::Unexpected(status) => {
            tracing::error!(status = %status, "tracker: an item write answered an unknown status");
            Err(Error::internal(format!("tracker: an item write answered {status}")))
        }
    }
}

impl Projects {
    pub(crate) async fn item_set_fields(&self, caller: Principal, write: SetFields) -> Result<Item, Error> {
        check_set_fields(&write)?;
        let (project, held, item) = self.readable_item(&caller, &write.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        // An item still at the version read is the one the write changes, so the handles read answer it.
        if item.version != write.expected_version {
            return Err(stale(item.version));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of)
            .await?;
        let owner = self.named_member("owner", &project.id, write.owner).await?;
        let delegate = self.delegate_member(&project.id, write.delegate).await?;
        let mentions = match write.body.is_empty() {
            true => Mentions::default(),
            false => {
                self.mentions(&caller, &held, &project.id, &write.body, MAX_MENTIONS)
                    .await?
            }
        };
        let mut handles = self.item_handles(&item).await?;
        for Named { id, handle } in [&owner, &delegate].into_iter().flatten().cloned() {
            handles.insert(id, handle);
        }
        let stored = item_store::FieldsWrite {
            item: item.id,
            project: project.id.clone(),
            expected_version: write.expected_version,
            title: write.title,
            body: write.body,
            item_type: write.item_type,
            priority: write.priority,
            flags: flag_set(write.flags),
            area: write.area,
            owner: id_of(&owner),
            delegate: id_of(&delegate),
            clear: write.clear,
            actor: caller.id.clone(),
            on_behalf_of: id_of(&on_behalf_of),
            model: write.model,
            mentions,
        };
        // A step task is checked under its document's lock, which decides whether the plan is structured and the step
        // positioned (`plan_step_guard.rs`).
        let step = match stored.body.is_empty() && stored.title.is_empty() && !stored.clear.iter().any(|f| f == "body")
        {
            true => None,
            false => self.plan_step_of(&stored.item).await?,
        };
        let written = match step {
            Some(_) => self.set_step_fields(&stored, &item.key, &project.id).await?,
            None => item_store::set_fields(&self.pipe, &stored, &item.key, &project.id)
                .await
                .map_err(internal)?,
        };
        let named = [
            ("on_behalf_of", &*stored.on_behalf_of),
            ("owner", &*stored.owner),
            ("delegate", &*stored.delegate),
        ];
        let row = landed(written, &caller, &named)?;
        tracing::info!(item = %row.key, by = %caller.id, version = row.version, "tracker: item fields set");
        Ok(item_of(row, &handles))
    }

    pub(crate) async fn item_set_state(&self, caller: Principal, write: SetState) -> Result<Item, Error> {
        check_set_state(&write)?;
        let (project, held, item) = self.readable_item(&caller, &write.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        if item.version != write.expected_version {
            return Err(stale(item.version));
        }
        let on_behalf_of = self
            .effective_member("on_behalf_of", &project.id, &caller, write.on_behalf_of)
            .await?;
        let decided_by = match write.what.is_empty() {
            true => String::new(),
            false => self.decider(&caller, &project.id, write.decided_by).await?,
        };
        // Only blocks links from items the caller reads let it enter blocked.
        let scope = match write.state == STATE_BLOCKED {
            true => self.read_scope(&caller, &held, &project.id).await?,
            false => Scope::default(),
        };
        let mut handles = self.item_handles(&item).await?;
        if let Some(Named { id, handle }) = on_behalf_of.clone() {
            handles.insert(id, handle);
        }
        let stored = item_store::StateWrite {
            item: item.id,
            project: project.id.clone(),
            expected_version: write.expected_version,
            state: write.state,
            subject: write.subject,
            may_decide: holds(&held, DECIDE),
            actor: caller.id.clone(),
            on_behalf_of: id_of(&on_behalf_of),
            model: write.model,
            scope,
            decided_by,
            what: write.what,
            quote: write.quote,
        };
        let written = item_store::set_state(&self.pipe, &stored, &item.key, &project.id)
            .await
            .map_err(internal)?;
        let row = landed(
            written,
            &caller,
            &[
                ("on_behalf_of", &*stored.on_behalf_of),
                ("decided_by", &*stored.decided_by),
            ],
        )?;
        tracing::info!(item = %row.key, by = %caller.id, state = %row.state, "tracker: item state set");
        Ok(item_of(row, &handles))
    }
}
