//! The saved view ops of `trackerapi::User`. Every op needs the project readable; a shared view's writes and a share
//! need `write` too. The caps, the query and the columns are checked before the first pool, authz or directory call,
//! then one statement (`saved_view_schema.rs`) decides who sees the view and writes it, so a concurrent share cannot
//! pass a write its writer may no longer do.

use std::collections::HashMap;

use authzapi::Principal;
use opsapi::Error;
use pgpipe::deadpool_postgres::PoolError;
use trackerapi::{
    SavedView, SavedViews, MAX_PRIVATE_VIEWS, MAX_SHARED_VIEWS, MAX_VIEW_COLUMNS, MAX_VIEW_NAME_BYTES, SUMMARY_FIELDS,
    WRITE,
};

use crate::item_writes::{NOTHING_TO_CHANGE, NO_VERSION};
use crate::items::{shown, MAY_NOT_WRITE};
use crate::members::UNKNOWN_USER_NAME;
use crate::query;
use crate::saved_view_store::{self, Fields, Target, ViewRow, ViewWritten};
use crate::service::{holds, internal, is_uuid, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT, USER_PURGED};

pub(crate) const UNKNOWN_VIEW: &str = "tracker: unknown view";
pub(crate) const MALFORMED_VIEW: &str = "view: not a view id";
pub(crate) const CONTROL_IN_NAME: &str = "name: no control characters";
pub(crate) const NUL_IN_QUERY: &str = "query: no NUL character";
pub(crate) const SHARED_NAME_TAKEN: &str = "name: another shared view of the project has it";
pub(crate) const PRIVATE_NAME_TAKEN: &str = "name: another private view of yours in the project has it";
pub(crate) const ALREADY_SHARED: &str = "view: already shared";

pub(crate) fn shared_cap() -> Error {
    Error::invalid(format!(
        "tracker: the project holds {MAX_SHARED_VIEWS} shared views, the most it may"
    ))
}

pub(crate) fn private_cap() -> Error {
    Error::invalid(format!(
        "tracker: you hold {MAX_PRIVATE_VIEWS} private views in the project, the most you may"
    ))
}

/// What a create or an edit stores, as the caller gave it.
pub(crate) struct ViewFields {
    pub(crate) name: String,
    pub(crate) query: String,
    pub(crate) columns: Vec<String>,
}

/// The view a write names; `project` is an id or a key.
pub(crate) struct ViewTarget {
    pub(crate) project: String,
    pub(crate) view: String,
    pub(crate) expected_version: i64,
}

/// The columns `given` names, without `key` and repeats; one no summary field has is Invalid naming it.
fn columns_of(given: &[String]) -> Result<Vec<String>, Error> {
    if given.len() > MAX_VIEW_COLUMNS {
        return Err(Error::invalid(format!("columns: at most {MAX_VIEW_COLUMNS}")));
    }
    // To query::selected no field at all is the default set; to a view it is no column.
    if given.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(unknown) = given
        .iter()
        .find(|column| query::selected(std::slice::from_ref(column)).is_err())
    {
        let named: String = unknown.chars().take(MAX_VIEW_NAME_BYTES).collect();
        return Err(Error::invalid(format!(
            "columns: no column {named}; each one of {}",
            SUMMARY_FIELDS.join(", ")
        )));
    }
    Ok(query::selected(given)?.into_iter().map(str::to_string).collect())
}

/// `fields` with its columns normalized, or the first cap or grammar it breaks.
fn checked(mut fields: ViewFields) -> Result<ViewFields, Error> {
    if fields.name.is_empty() || fields.name.len() > MAX_VIEW_NAME_BYTES {
        return Err(Error::invalid(format!("name: 1 to {MAX_VIEW_NAME_BYTES} bytes")));
    }
    if fields.name.chars().any(char::is_control) {
        return Err(Error::invalid(CONTROL_IN_NAME));
    }
    query::parse(&fields.query)?;
    if fields.query.contains('\0') {
        return Err(Error::invalid(NUL_IN_QUERY));
    }
    fields.columns = columns_of(&fields.columns)?;
    Ok(fields)
}

fn check_target(target: &ViewTarget) -> Result<(), Error> {
    if !is_uuid(&target.view) {
        return Err(Error::invalid(MALFORMED_VIEW));
    }
    if target.expected_version < 1 {
        return Err(Error::invalid(NO_VERSION));
    }
    Ok(())
}

/// A violation of a name index is the name taken; any other error is [`internal`].
fn write_error(e: pgpipe::Error) -> Error {
    let constraint = match &e {
        pgpipe::Error::Db(db) | pgpipe::Error::Pool(PoolError::Backend(db)) => {
            db.as_db_error().and_then(|db| db.constraint())
        }
        _ => None,
    };
    match constraint {
        Some("saved_views_shared_name_idx") => Error::invalid(SHARED_NAME_TAKEN),
        Some("saved_views_private_name_idx") => Error::invalid(PRIVATE_NAME_TAKEN),
        _ => internal(e),
    }
}

/// `row` as `caller` sees it, its creator shown by handle.
fn view_shown(row: ViewRow, caller: Option<&Principal>, handles: &HashMap<String, String>) -> SavedView {
    SavedView {
        mine: caller.is_some_and(|caller| row.created_by.as_ref() == Some(&caller.id)),
        created_by: match row.created_by {
            None => UNKNOWN_USER_NAME.to_string(),
            by => shown(handles, &by),
        },
        id: row.id,
        project: row.project,
        name: row.name,
        query: row.query,
        columns: row.columns,
        shared: row.shared,
        version: row.version,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

/// The answer of a write statement but its cap, `None` for a delete; `gone` and `unchanged` are the refusals of those
/// statuses.
fn landed(written: ViewWritten, gone: &str, unchanged: &str, cap: fn() -> Error) -> Result<Option<ViewRow>, Error> {
    match written {
        ViewWritten::Row(row) => Ok(Some(*row)),
        ViewWritten::Deleted => Ok(None),
        ViewWritten::Purged => Err(Error::forbidden(USER_PURGED)),
        ViewWritten::Gone => Err(Error::not_found(gone.to_owned())),
        ViewWritten::Forbidden => Err(Error::forbidden(MAY_NOT_WRITE)),
        ViewWritten::Stale(version) => Err(Error::conflict(format!(
            "expected_version: the view is at version {version}"
        ))),
        ViewWritten::Unchanged => Err(Error::invalid(unchanged.to_owned())),
        ViewWritten::Cap => Err(cap()),
        ViewWritten::Unexpected(status) => {
            tracing::error!(status = %status, "tracker: a view write answered an unknown status");
            Err(Error::internal(format!("tracker: a view write answered {status}")))
        }
    }
}

impl Projects {
    /// The id of the granted project `project` `caller` reads, and whether it holds [`WRITE`] there: unreadable is
    /// NotFound, pending Unavailable.
    async fn view_project(&self, caller: Option<&Principal>, project: &str) -> Result<(String, bool), Error> {
        let (row, held) = self.visible_to(caller, project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        Ok((row.id, holds(&held, WRITE)))
    }

    async fn view_of(&self, row: Option<ViewRow>, caller: &Principal) -> Result<SavedView, Error> {
        let row = row.ok_or_else(|| Error::internal("tracker: a view write answered no row"))?;
        let handles = self.handles(row.created_by.iter().cloned().collect()).await?;
        Ok(view_shown(row, Some(caller), &handles))
    }

    /// [`trackerapi::User::list_views`] and, for `None`, [`trackerapi::User::public_views`].
    pub(crate) async fn view_list(&self, caller: Option<&Principal>, project: String) -> Result<SavedViews, Error> {
        let (project, _) = self.view_project(caller, &project).await?;
        let user = caller.map(|caller| caller.id.as_str()).unwrap_or_default();
        let rows = saved_view_store::listed(&self.pipe, &project, user)
            .await
            .map_err(internal)?;
        let mut creators: Vec<String> = rows.iter().filter_map(|row| row.created_by.clone()).collect();
        creators.sort();
        creators.dedup();
        let handles = self.handles(creators).await?;
        Ok(SavedViews {
            views: rows.into_iter().map(|row| view_shown(row, caller, &handles)).collect(),
        })
    }

    pub(crate) async fn view_create(
        &self,
        caller: Principal,
        project: String,
        fields: ViewFields,
        shared: bool,
    ) -> Result<SavedView, Error> {
        let fields = checked(fields)?;
        let (project, may_write) = self.view_project(Some(&caller), &project).await?;
        if shared && !may_write {
            return Err(Error::forbidden(MAY_NOT_WRITE));
        }
        let (max, cap): (usize, fn() -> Error) = if shared {
            (MAX_SHARED_VIEWS, shared_cap)
        } else {
            (MAX_PRIVATE_VIEWS, private_cap)
        };
        let written = saved_view_store::create(&self.pipe, &project, &caller.id, shared, &stored(&fields), max as i32)
            .await
            .map_err(write_error)?;
        let row = landed(written, UNKNOWN_PROJECT, NOTHING_TO_CHANGE, cap)?;
        tracing::info!(project = %project, by = %caller.id, shared, "tracker: view created");
        self.view_of(row, &caller).await
    }

    pub(crate) async fn view_edit(
        &self,
        caller: Principal,
        target: ViewTarget,
        fields: ViewFields,
    ) -> Result<SavedView, Error> {
        check_target(&target)?;
        let fields = checked(fields)?;
        let (project, may_write) = self.view_project(Some(&caller), &target.project).await?;
        let at = at(&project, &target, &caller, may_write);
        let written = saved_view_store::edit(&self.pipe, &at, &stored(&fields))
            .await
            .map_err(write_error)?;
        let row = landed(written, UNKNOWN_VIEW, NOTHING_TO_CHANGE, shared_cap)?;
        tracing::info!(view = %target.view, by = %caller.id, "tracker: view edited");
        self.view_of(row, &caller).await
    }

    pub(crate) async fn view_delete(&self, caller: Principal, target: ViewTarget) -> Result<(), Error> {
        check_target(&target)?;
        let (project, may_write) = self.view_project(Some(&caller), &target.project).await?;
        let written = saved_view_store::delete(&self.pipe, &at(&project, &target, &caller, may_write))
            .await
            .map_err(internal)?;
        landed(written, UNKNOWN_VIEW, NOTHING_TO_CHANGE, shared_cap)?;
        tracing::info!(view = %target.view, by = %caller.id, "tracker: view deleted");
        Ok(())
    }

    pub(crate) async fn view_share(&self, caller: Principal, target: ViewTarget) -> Result<SavedView, Error> {
        check_target(&target)?;
        let (project, may_write) = self.view_project(Some(&caller), &target.project).await?;
        let at = at(&project, &target, &caller, may_write);
        let written = saved_view_store::share(&self.pipe, &at, MAX_SHARED_VIEWS as i32)
            .await
            .map_err(write_error)?;
        let row = landed(written, UNKNOWN_VIEW, ALREADY_SHARED, shared_cap)?;
        tracing::info!(view = %target.view, by = %caller.id, "tracker: view shared");
        self.view_of(row, &caller).await
    }
}

fn stored(fields: &ViewFields) -> Fields<'_> {
    Fields {
        name: &fields.name,
        query: &fields.query,
        columns: &fields.columns,
    }
}

fn at<'a>(project: &'a str, target: &'a ViewTarget, caller: &'a Principal, may_write: bool) -> Target<'a> {
    Target {
        project,
        view: &target.view,
        expected_version: target.expected_version,
        user: &caller.id,
        may_write,
    }
}
