//! The milestone ops of `trackerapi::User` and `trackerapi::Items::set_item_milestone`. The writes (create, edit,
//! close or reopen, delete and an item's milestone) each need `write` on the project, every cap checked before the
//! first pool, authz or directory call, then one statement (`milestone_schema.rs`). The reads (the list, one milestone and their public twins) need the project readable,
//! as `list_items` and `public_items` do, and count only the items on a milestone whose project the caller reads.

use std::collections::HashMap;

use authzapi::{Actions, Principal};
use opsapi::Error;
use pgpipe::tokio_postgres::error::SqlState;
use trackerapi::{
    Item, Milestone, MilestoneActivity, MilestoneDetail, MilestonePlan, Milestones, RoadmapRef, StateCount,
    MAX_MILESTONES_PER_PROJECT, MAX_MILESTONE_DESCRIPTION_BYTES, MAX_MILESTONE_TITLE_BYTES, MILESTONE_CLEARABLE,
    MILESTONE_STATES, STATES, WRITE,
};

use crate::item_writes::{check_version, landed as item_landed, stale, NOTHING_TO_CHANGE, NO_VERSION, REPEATED_CLEAR};
use crate::items::{check_handles, check_model, id_of, item_of, purged, shown, MAY_NOT_WRITE};
use crate::link_store::Scope;
use crate::milestone_store::{self, CountedRow, Edit, MilestoneRow, MilestoneWritten, New, Writer};
use crate::roadmaps::{check_roadmap, UNKNOWN_ROADMAP};
use crate::service::{holds, internal, is_uuid, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT};
use crate::store::ProjectRow;

pub(crate) const UNKNOWN_MILESTONE: &str = "tracker: unknown milestone";
pub(crate) const MALFORMED_MILESTONE: &str = "milestone: not a milestone id";
pub(crate) const MALFORMED_DUE_DATE: &str = "due_date: empty or a YYYY-MM-DD date";
pub(crate) const MILESTONE_CLOSED: &str = "milestone: the milestone is closed";
pub(crate) const ROADMAP_IS_ARCHIVED: &str = "roadmap: the roadmap is archived";

pub(crate) fn title_taken(title: &str) -> Error {
    Error::invalid(format!("title: {title} is taken in the project"))
}

pub(crate) fn milestone_cap() -> Error {
    Error::invalid(format!(
        "tracker: the project holds {MAX_MILESTONES_PER_PROJECT} milestones, the most it may"
    ))
}

pub(crate) fn already(state: &str) -> Error {
    Error::invalid(format!("state: the milestone is already {state}"))
}

/// The arguments of [`trackerapi::User::create_milestone`] after the identity.
pub(crate) struct CreateMilestone {
    pub(crate) project: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) due_date: String,
    pub(crate) roadmap: Option<String>,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::User::edit_milestone`] after the identity.
pub(crate) struct EditMilestone {
    pub(crate) project: String,
    pub(crate) milestone: String,
    pub(crate) expected_version: i64,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) due_date: String,
    pub(crate) roadmap: Option<String>,
    pub(crate) clear: Vec<String>,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::User::set_milestone_state`] and, with an empty `state`,
/// [`trackerapi::User::delete_milestone`] after the identity.
pub(crate) struct MilestoneChange {
    pub(crate) project: String,
    pub(crate) milestone: String,
    pub(crate) expected_version: i64,
    pub(crate) state: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// The arguments of [`trackerapi::Items::set_item_milestone`] after the identity; an empty `milestone` is none.
pub(crate) struct SetItemMilestone {
    pub(crate) key: String,
    pub(crate) expected_version: i64,
    pub(crate) milestone: String,
    pub(crate) on_behalf_of: String,
    pub(crate) model: String,
}

/// A `YYYY-MM-DD` calendar date.
fn is_date(date: &str) -> bool {
    let digits = |from: usize, to: usize| -> Option<u32> {
        let part = date.get(from..to)?;
        part.bytes().all(|b| b.is_ascii_digit()).then(|| part.parse().ok())?
    };
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let (Some(year), Some(month), Some(day)) = (digits(0, 4), digits(5, 7), digits(8, 10)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=days).contains(&day)
}

/// `title` may be empty only where empty means not given.
fn check_fields(title: &str, title_needed: bool, description: &str, due_date: &str) -> Result<(), Error> {
    if (title_needed && title.is_empty()) || title.len() > MAX_MILESTONE_TITLE_BYTES {
        return Err(Error::invalid(format!("title: 1 to {MAX_MILESTONE_TITLE_BYTES} bytes")));
    }
    if description.len() > MAX_MILESTONE_DESCRIPTION_BYTES {
        return Err(Error::invalid(format!(
            "description: at most {MAX_MILESTONE_DESCRIPTION_BYTES} bytes"
        )));
    }
    if !due_date.is_empty() && !is_date(due_date) {
        return Err(Error::invalid(MALFORMED_DUE_DATE));
    }
    Ok(())
}

pub(crate) fn check_writer(on_behalf_of: &str, model: &str) -> Result<(), Error> {
    check_model(model)?;
    check_handles(&[("on_behalf_of", on_behalf_of)])
}

fn check_target(milestone: &str, expected_version: i64) -> Result<(), Error> {
    if !is_uuid(milestone) {
        return Err(Error::invalid(MALFORMED_MILESTONE));
    }
    if expected_version < 1 {
        return Err(Error::invalid(NO_VERSION));
    }
    Ok(())
}

fn check_given_roadmap(roadmap: &Option<String>) -> Result<(), Error> {
    roadmap.as_deref().map_or(Ok(()), check_roadmap)
}

fn check_edit(edit: &EditMilestone) -> Result<(), Error> {
    check_target(&edit.milestone, edit.expected_version)?;
    check_fields(&edit.title, false, &edit.description, &edit.due_date)?;
    check_given_roadmap(&edit.roadmap)?;
    for (i, field) in edit.clear.iter().enumerate() {
        if !MILESTONE_CLEARABLE.contains(&field.as_str()) {
            return Err(Error::invalid(format!(
                "clear: each one of {}",
                MILESTONE_CLEARABLE.join(", ")
            )));
        }
        let also_given = match field.as_str() {
            "description" => !edit.description.is_empty(),
            "due_date" => !edit.due_date.is_empty(),
            "roadmap" => edit.roadmap.is_some(),
            _ => false,
        };
        if edit.clear[..i].contains(field) {
            return Err(Error::invalid(REPEATED_CLEAR));
        }
        if also_given {
            return Err(Error::invalid(format!("{field}: both given and cleared")));
        }
    }
    check_writer(&edit.on_behalf_of, &edit.model)
}

/// A write's unique violation is the title taken; any other error is [`internal`].
fn write_error(e: pgpipe::Error, title: &str) -> Error {
    if e.code() == Some(&SqlState::UNIQUE_VIOLATION) {
        return title_taken(title);
    }
    internal(e)
}

/// `row`, its creator shown by handle.
fn milestone_shown(row: MilestoneRow, handles: &HashMap<String, String>) -> Milestone {
    Milestone {
        created_by: shown(handles, &row.created_by),
        id: row.id,
        project: row.project,
        title: row.title,
        description: row.description,
        due_date: row.due_date,
        state: row.state,
        roadmap: row.roadmap.map(|(id, name)| RoadmapRef { id, name }),
        version: row.version,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// `counted`, its creator shown by handle and its not-done states in the order of [`STATES`].
fn row_shown(counted: CountedRow, handles: &HashMap<String, String>) -> trackerapi::MilestoneRow {
    let not_done = STATES
        .iter()
        .filter_map(|state| {
            counted.not_done.get(*state).map(|count| StateCount {
                state: state.to_string(),
                count: *count,
            })
        })
        .collect();
    trackerapi::MilestoneRow {
        milestone: milestone_shown(counted.milestone, handles),
        done: counted.done,
        total: counted.total,
        not_done,
        top: counted.top,
    }
}

/// The answer of a write statement; `gone` is the refusal of [`MilestoneWritten::Gone`].
fn landed(
    written: MilestoneWritten,
    caller: &Principal,
    on_behalf_of: &str,
    gone: &str,
) -> Result<Option<MilestoneRow>, Error> {
    match written {
        MilestoneWritten::Row(row) => Ok(Some(*row)),
        MilestoneWritten::Deleted => Ok(None),
        MilestoneWritten::Purged(user) => Err(purged(&user, caller, &[("on_behalf_of", on_behalf_of)])),
        MilestoneWritten::Gone => Err(Error::not_found(gone.to_owned())),
        MilestoneWritten::GoneRoadmap => Err(Error::not_found(UNKNOWN_ROADMAP)),
        MilestoneWritten::ArchivedRoadmap => Err(Error::invalid(ROADMAP_IS_ARCHIVED)),
        MilestoneWritten::Stale(version) => Err(Error::conflict(format!(
            "expected_version: the milestone is at version {version}"
        ))),
        MilestoneWritten::Unchanged => Err(Error::invalid(NOTHING_TO_CHANGE)),
        MilestoneWritten::Cap => Err(milestone_cap()),
        MilestoneWritten::Unexpected(status) => {
            tracing::error!(status = %status, "tracker: a milestone write answered an unknown status");
            Err(Error::internal(format!("tracker: a milestone write answered {status}")))
        }
    }
}

impl Projects {
    /// The granted project `project` on which `caller` holds [`WRITE`]: unreadable is NotFound, pending
    /// Unavailable, without the action Forbidden.
    pub(crate) async fn milestone_project(&self, caller: &Principal, project: &str) -> Result<ProjectRow, Error> {
        let (row, held) = self.visible(caller, project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        Ok(row)
    }

    /// The caller as the writer, its `on_behalf_of` resolved as an item write resolves it.
    pub(crate) async fn milestone_writer(
        &self,
        caller: &Principal,
        project: &str,
        on_behalf_of: String,
        model: String,
    ) -> Result<Writer, Error> {
        let on_behalf_of = self
            .effective_member("on_behalf_of", project, caller, on_behalf_of)
            .await?;
        Ok(Writer {
            actor: caller.id.clone(),
            on_behalf_of: id_of(&on_behalf_of),
            model,
        })
    }

    async fn milestone_of(&self, row: MilestoneRow) -> Result<Milestone, Error> {
        let handles = self.handles(row.created_by.iter().cloned().collect()).await?;
        Ok(milestone_shown(row, &handles))
    }

    pub(crate) async fn milestone_create(&self, caller: Principal, new: CreateMilestone) -> Result<Milestone, Error> {
        check_fields(&new.title, true, &new.description, &new.due_date)?;
        check_given_roadmap(&new.roadmap)?;
        check_writer(&new.on_behalf_of, &new.model)?;
        let project = self.milestone_project(&caller, &new.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, new.on_behalf_of, new.model)
            .await?;
        let cap = MAX_MILESTONES_PER_PROJECT as i32;
        let fields = New {
            title: &new.title,
            description: &new.description,
            due_date: &new.due_date,
            roadmap: new.roadmap.as_deref().unwrap_or_default(),
        };
        let written = milestone_store::create(&self.pipe, &project.id, &fields, &by, cap)
            .await
            .map_err(|e| write_error(e, &new.title))?;
        let row = landed(written, &caller, &by.on_behalf_of, UNKNOWN_PROJECT)?
            .ok_or_else(|| Error::internal("tracker: a milestone create answered no row"))?;
        tracing::info!(project = %project.id, by = %caller.id, milestone = %row.id, "tracker: milestone created");
        self.milestone_of(row).await
    }

    pub(crate) async fn milestone_edit(&self, caller: Principal, edit: EditMilestone) -> Result<Milestone, Error> {
        check_edit(&edit)?;
        let project = self.milestone_project(&caller, &edit.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, edit.on_behalf_of, edit.model)
            .await?;
        let fields = Edit {
            title: &edit.title,
            description: &edit.description,
            due_date: &edit.due_date,
            roadmap: edit.roadmap.as_deref().unwrap_or_default(),
            clear: &edit.clear,
        };
        let written = milestone_store::edit(
            &self.pipe,
            &project.id,
            &edit.milestone,
            edit.expected_version,
            &fields,
            &by,
        )
        .await
        .map_err(|e| write_error(e, &edit.title))?;
        let row = landed(written, &caller, &by.on_behalf_of, UNKNOWN_MILESTONE)?
            .ok_or_else(|| Error::internal("tracker: a milestone edit answered no row"))?;
        tracing::info!(milestone = %row.id, by = %caller.id, version = row.version, "tracker: milestone edited");
        self.milestone_of(row).await
    }

    pub(crate) async fn milestone_set_state(
        &self,
        caller: Principal,
        change: MilestoneChange,
    ) -> Result<Milestone, Error> {
        check_target(&change.milestone, change.expected_version)?;
        if !MILESTONE_STATES.contains(&change.state.as_str()) {
            return Err(Error::invalid(format!(
                "state: not one of {}",
                MILESTONE_STATES.join(", ")
            )));
        }
        check_writer(&change.on_behalf_of, &change.model)?;
        let project = self.milestone_project(&caller, &change.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, change.on_behalf_of, change.model)
            .await?;
        let written = milestone_store::set_state(
            &self.pipe,
            &project.id,
            &change.milestone,
            change.expected_version,
            &change.state,
            &by,
        )
        .await
        .map_err(internal)?;
        if written == MilestoneWritten::Unchanged {
            return Err(already(&change.state));
        }
        let row = landed(written, &caller, &by.on_behalf_of, UNKNOWN_MILESTONE)?
            .ok_or_else(|| Error::internal("tracker: a milestone state write answered no row"))?;
        tracing::info!(milestone = %row.id, by = %caller.id, state = %row.state, "tracker: milestone state set");
        self.milestone_of(row).await
    }

    pub(crate) async fn milestone_delete(&self, caller: Principal, change: MilestoneChange) -> Result<(), Error> {
        check_target(&change.milestone, change.expected_version)?;
        check_writer(&change.on_behalf_of, &change.model)?;
        let project = self.milestone_project(&caller, &change.project).await?;
        let by = self
            .milestone_writer(&caller, &project.id, change.on_behalf_of, change.model)
            .await?;
        let written = milestone_store::delete(&self.pipe, &project.id, &change.milestone, change.expected_version, &by)
            .await
            .map_err(internal)?;
        landed(written, &caller, &by.on_behalf_of, UNKNOWN_MILESTONE)?;
        tracing::info!(milestone = %change.milestone, by = %caller.id, "tracker: milestone deleted");
        Ok(())
    }

    pub(crate) async fn item_milestone_set(&self, caller: Principal, set: SetItemMilestone) -> Result<Item, Error> {
        if !set.milestone.is_empty() && !is_uuid(&set.milestone) {
            return Err(Error::invalid(MALFORMED_MILESTONE));
        }
        check_version(set.expected_version)?;
        check_writer(&set.on_behalf_of, &set.model)?;
        let (project, held, item) = self.readable_item(&caller, &set.key).await?;
        if !holds(&held, WRITE) {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        if item.version != set.expected_version {
            return Err(stale(item.version));
        }
        let by = self
            .milestone_writer(&caller, &project.id, set.on_behalf_of, set.model)
            .await?;
        let handles = self.item_handles(&item).await?;
        let written = milestone_store::set_item(
            &self.pipe,
            &item.id,
            &item.key,
            &project.id,
            set.expected_version,
            &set.milestone,
            &by,
        )
        .await
        .map_err(internal)?;
        let row = item_landed(written, &caller, &[("on_behalf_of", &by.on_behalf_of)])?;
        tracing::info!(item = %row.key, by = %caller.id, milestone = %set.milestone, "tracker: item milestone set");
        Ok(item_of(row, &handles))
    }
}

impl Projects {
    /// The granted project `project` (its id or key) and the scope of what `caller` reads: unreadable is NotFound,
    /// pending Unavailable. `None` is the anonymous caller.
    pub(crate) async fn milestone_scope(
        &self,
        caller: Option<&Principal>,
        project: &str,
    ) -> Result<(ProjectRow, Actions, Scope), Error> {
        let (row, held) = self.visible_to(caller, project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let scope = self.read_scope_to(caller, &held, &row.id).await?;
        Ok((row, held, scope))
    }

    /// `rows`, their creators shown by handle in one directory call.
    pub(crate) async fn rows_shown(&self, rows: Vec<CountedRow>) -> Result<Vec<trackerapi::MilestoneRow>, Error> {
        let mut ids: Vec<String> = rows.iter().filter_map(|r| r.milestone.created_by.clone()).collect();
        ids.sort();
        ids.dedup();
        let handles = self.handles(ids).await?;
        Ok(rows.into_iter().map(|r| row_shown(r, &handles)).collect())
    }

    /// [`trackerapi::User::list_milestones`] and, for `None`, [`trackerapi::User::public_milestones`].
    pub(crate) async fn milestone_list(
        &self,
        caller: Option<&Principal>,
        project: String,
    ) -> Result<Milestones, Error> {
        let (row, _, scope) = self.milestone_scope(caller, &project).await?;
        let (rows, unassigned_open) = tokio::try_join!(
            milestone_store::counted(&self.pipe, &row.id, "", &scope),
            milestone_store::unassigned_open(&self.pipe, &row.id),
        )?;
        Ok(Milestones {
            milestones: self.rows_shown(rows).await?,
            unassigned_open,
        })
    }

    /// [`trackerapi::User::get_milestone`] and, for `None`, [`trackerapi::User::public_milestone`].
    pub(crate) async fn milestone_detail(
        &self,
        caller: Option<&Principal>,
        project: String,
        milestone: String,
    ) -> Result<MilestoneDetail, Error> {
        if !is_uuid(&milestone) {
            return Err(Error::invalid(MALFORMED_MILESTONE));
        }
        let (row, _, scope) = self.milestone_scope(caller, &project).await?;
        let counted = milestone_store::counted(&self.pipe, &row.id, &milestone, &scope).await?;
        let Some(counted) = counted.into_iter().next() else {
            return Err(Error::not_found(UNKNOWN_MILESTONE));
        };
        let (plans, activity) = tokio::try_join!(
            milestone_store::plans(&self.pipe, &milestone, &scope),
            milestone_store::activity(&self.pipe, &milestone, &scope),
        )?;
        let (items, history): (Vec<String>, Vec<_>) =
            activity.into_iter().map(|a| (a.item, (a.project, a.row))).unzip();
        let entries = self.history_entries(history, &scope).await?;
        let activity = items
            .into_iter()
            .zip(entries)
            .map(|(item, entry)| MilestoneActivity {
                item,
                actor: entry.actor,
                on_behalf_of: entry.on_behalf_of,
                model: entry.model,
                at: entry.at,
                changes: entry.changes,
            })
            .collect();
        let row = self.rows_shown(vec![counted]).await?.remove(0);
        Ok(MilestoneDetail {
            row,
            plans: plans
                .into_iter()
                .map(|p| MilestonePlan {
                    slug: p.slug,
                    title: p.title,
                    status: p.status,
                    done_steps: p.done_steps,
                    total_steps: p.total_steps,
                    addressed: p.addressed,
                })
                .collect(),
            activity,
        })
    }
}
