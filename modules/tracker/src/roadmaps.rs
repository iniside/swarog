//! The roadmap writes of `trackerapi::User`: create, edit, archive or reopen, and delete. Each needs `write` on the
//! project, as a milestone write does (`milestones.rs`), every cap checked before the first pool, authz or directory
//! call, then one statement (`roadmap_schema.rs`).

use std::collections::HashMap;

use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::error::SqlState;
use trackerapi::{
    Roadmap, MAX_ROADMAPS_PER_PROJECT, MAX_ROADMAP_DESCRIPTION_BYTES, MAX_ROADMAP_NAME_BYTES, ROADMAP_CLEARABLE,
    ROADMAP_STATES,
};

use crate::item_writes::{NOTHING_TO_CHANGE, NO_VERSION, REPEATED_CLEAR};
use crate::items::{purged, shown};
use crate::milestones::check_writer;
use crate::roadmap_store::{self, Edit, RoadmapRow, RoadmapWritten};
use crate::service::{internal, is_uuid, Projects, UNKNOWN_PROJECT};

pub(crate) const UNKNOWN_ROADMAP: &str = "tracker: unknown roadmap";
pub(crate) const MALFORMED_ROADMAP: &str = "roadmap: not a roadmap id";

pub(crate) fn name_taken(name: &str) -> Error {
    Error::invalid(format!("name: {name} is taken in the project"))
}

pub(crate) fn roadmap_cap() -> Error {
    Error::invalid(format!(
        "tracker: the project holds {MAX_ROADMAPS_PER_PROJECT} roadmaps, the most it may"
    ))
}

pub(crate) fn already(state: &str) -> Error {
    Error::invalid(format!("state: the roadmap is already {state}"))
}

/// The arguments of [`trackerapi::User::create_roadmap`] after the identity.
pub(crate) struct CreateRoadmap {
    pub(crate) project: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::User::edit_roadmap`] after the identity.
pub(crate) struct EditRoadmap {
    pub(crate) project: String,
    pub(crate) roadmap: String,
    pub(crate) expected_version: i64,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) clear: Vec<String>,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::User::set_roadmap_state`] and, with an empty `state`,
/// [`trackerapi::User::delete_roadmap`] after the identity.
pub(crate) struct RoadmapChange {
    pub(crate) project: String,
    pub(crate) roadmap: String,
    pub(crate) expected_version: i64,
    pub(crate) state: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// `name` may be empty only where empty means not given.
fn check_fields(name: &str, name_needed: bool, description: &str) -> Result<(), Error> {
    if (name_needed && name.is_empty()) || name.len() > MAX_ROADMAP_NAME_BYTES {
        return Err(Error::invalid(format!("name: 1 to {MAX_ROADMAP_NAME_BYTES} bytes")));
    }
    if description.len() > MAX_ROADMAP_DESCRIPTION_BYTES {
        return Err(Error::invalid(format!(
            "description: at most {MAX_ROADMAP_DESCRIPTION_BYTES} bytes"
        )));
    }
    Ok(())
}

pub(crate) fn check_roadmap(roadmap: &str) -> Result<(), Error> {
    if !is_uuid(roadmap) {
        return Err(Error::invalid(MALFORMED_ROADMAP));
    }
    Ok(())
}

fn check_target(roadmap: &str, expected_version: i64) -> Result<(), Error> {
    check_roadmap(roadmap)?;
    if expected_version < 1 {
        return Err(Error::invalid(NO_VERSION));
    }
    Ok(())
}

fn check_edit(edit: &EditRoadmap) -> Result<(), Error> {
    check_target(&edit.roadmap, edit.expected_version)?;
    check_fields(&edit.name, false, &edit.description)?;
    for (i, field) in edit.clear.iter().enumerate() {
        if !ROADMAP_CLEARABLE.contains(&field.as_str()) {
            return Err(Error::invalid(format!(
                "clear: each one of {}",
                ROADMAP_CLEARABLE.join(", ")
            )));
        }
        if edit.clear[..i].contains(field) {
            return Err(Error::invalid(REPEATED_CLEAR));
        }
        if field == "description" && !edit.description.is_empty() {
            return Err(Error::invalid(format!("{field}: both given and cleared")));
        }
    }
    check_writer(&edit.on_behalf_of, &edit.model)
}

/// A write's unique violation is the name taken; any other error is [`internal`].
fn write_error(e: pgpipe::Error, name: &str) -> Error {
    if e.code() == Some(&SqlState::UNIQUE_VIOLATION) {
        return name_taken(name);
    }
    internal(e)
}

/// `row`, its creator shown by handle.
fn roadmap_shown(row: RoadmapRow, handles: &HashMap<String, String>) -> Roadmap {
    Roadmap {
        created_by: shown(handles, &row.created_by),
        id: row.id,
        project: row.project,
        name: row.name,
        description: row.description,
        state: row.state,
        version: row.version,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// The answer of a write statement; `gone` is the refusal of [`RoadmapWritten::Gone`].
fn landed(
    written: RoadmapWritten,
    caller: &Principal,
    on_behalf_of: &str,
    gone: &str,
) -> Result<Option<RoadmapRow>, Error> {
    match written {
        RoadmapWritten::Row(row) => Ok(Some(*row)),
        RoadmapWritten::Deleted => Ok(None),
        RoadmapWritten::Purged(user) => Err(purged(&user, caller, &[("on_behalf_of", on_behalf_of)])),
        RoadmapWritten::Gone => Err(Error::not_found(gone.to_owned())),
        RoadmapWritten::Stale(version) => Err(Error::conflict(format!(
            "expected_version: the roadmap is at version {version}"
        ))),
        RoadmapWritten::Unchanged => Err(Error::invalid(NOTHING_TO_CHANGE)),
        RoadmapWritten::Cap => Err(roadmap_cap()),
        RoadmapWritten::Unexpected(status) => {
            tracing::error!(status = %status, "tracker: a roadmap write answered an unknown status");
            Err(Error::internal(format!("tracker: a roadmap write answered {status}")))
        }
    }
}

impl Projects {
    async fn roadmap_of(&self, row: RoadmapRow) -> Result<Roadmap, Error> {
        let handles = self.handles(row.created_by.iter().cloned().collect()).await?;
        Ok(roadmap_shown(row, &handles))
    }

    pub(crate) async fn roadmap_create(&self, caller: Principal, new: CreateRoadmap) -> Result<Roadmap, Error> {
        check_fields(&new.name, true, &new.description)?;
        check_writer(&new.on_behalf_of, &new.model)?;
        let project = self.milestone_project(&caller, &new.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, new.on_behalf_of, new.model)
            .await?;
        let cap = MAX_ROADMAPS_PER_PROJECT as i32;
        let written = roadmap_store::create(&self.pipe, &project.id, &new.name, &new.description, &by, cap)
            .await
            .map_err(|e| write_error(e, &new.name))?;
        let row = landed(written, &caller, &by.on_behalf_of, UNKNOWN_PROJECT)?
            .ok_or_else(|| Error::internal("tracker: a roadmap create answered no row"))?;
        tracing::info!(project = %project.id, by = %caller.id, roadmap = %row.id, "tracker: roadmap created");
        self.roadmap_of(row).await
    }

    pub(crate) async fn roadmap_edit(&self, caller: Principal, edit: EditRoadmap) -> Result<Roadmap, Error> {
        check_edit(&edit)?;
        let project = self.milestone_project(&caller, &edit.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, edit.on_behalf_of, edit.model)
            .await?;
        let fields = Edit {
            name: &edit.name,
            description: &edit.description,
            clear: &edit.clear,
        };
        let written = roadmap_store::edit(
            &self.pipe,
            &project.id,
            &edit.roadmap,
            edit.expected_version,
            &fields,
            &by,
        )
        .await
        .map_err(|e| write_error(e, &edit.name))?;
        let row = landed(written, &caller, &by.on_behalf_of, UNKNOWN_ROADMAP)?
            .ok_or_else(|| Error::internal("tracker: a roadmap edit answered no row"))?;
        tracing::info!(roadmap = %row.id, by = %caller.id, version = row.version, "tracker: roadmap edited");
        self.roadmap_of(row).await
    }

    pub(crate) async fn roadmap_set_state(&self, caller: Principal, change: RoadmapChange) -> Result<Roadmap, Error> {
        check_target(&change.roadmap, change.expected_version)?;
        if !ROADMAP_STATES.contains(&change.state.as_str()) {
            return Err(Error::invalid(format!(
                "state: not one of {}",
                ROADMAP_STATES.join(", ")
            )));
        }
        check_writer(&change.on_behalf_of, &change.model)?;
        let project = self.milestone_project(&caller, &change.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, change.on_behalf_of, change.model)
            .await?;
        let written = roadmap_store::set_state(
            &self.pipe,
            &project.id,
            &change.roadmap,
            change.expected_version,
            &change.state,
            &by,
        )
        .await
        .map_err(internal)?;
        if written == RoadmapWritten::Unchanged {
            return Err(already(&change.state));
        }
        let row = landed(written, &caller, &by.on_behalf_of, UNKNOWN_ROADMAP)?
            .ok_or_else(|| Error::internal("tracker: a roadmap state write answered no row"))?;
        tracing::info!(roadmap = %row.id, by = %caller.id, state = %row.state, "tracker: roadmap state set");
        self.roadmap_of(row).await
    }

    pub(crate) async fn roadmap_delete(&self, caller: Principal, change: RoadmapChange) -> Result<(), Error> {
        check_target(&change.roadmap, change.expected_version)?;
        check_writer(&change.on_behalf_of, &change.model)?;
        let project = self.milestone_project(&caller, &change.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, change.on_behalf_of, change.model)
            .await?;
        let written = roadmap_store::delete(&self.pipe, &project.id, &change.roadmap, change.expected_version, &by)
            .await
            .map_err(internal)?;
        landed(written, &caller, &by.on_behalf_of, UNKNOWN_ROADMAP)?;
        tracing::info!(roadmap = %change.roadmap, by = %caller.id, "tracker: roadmap deleted");
        Ok(())
    }
}
