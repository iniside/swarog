//! The area ops of `trackerapi::User`: a project's areas, listed to its readers and added, renamed
//! and archived by its admins (`admin`). An archived area stays listed, keeps its name taken and
//! takes no rename.

use opsapi::Error;
use pgpipe::tokio_postgres::error::SqlState;
use trackerapi::{Area, Areas, MAX_AREA_NAME_BYTES};

use crate::area_store::{self, AreaRow};
use crate::service::{internal, is_uuid, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT};

pub(crate) const UNKNOWN_AREA: &str = "tracker: unknown area";
pub(crate) const AREA_ARCHIVED: &str = "area: archived";

pub(crate) fn name_taken(name: &str) -> Error {
    Error::invalid(format!("name: {name} is taken in the project"))
}

fn check_name(name: &str) -> Result<(), Error> {
    if name.is_empty() || name.len() > MAX_AREA_NAME_BYTES {
        return Err(Error::invalid(format!("name: 1 to {MAX_AREA_NAME_BYTES} bytes")));
    }
    Ok(())
}

/// A write's unique violation is the name taken; any other error is [`internal`].
fn write_error(e: pgpipe::Error, name: &str) -> Error {
    if e.code() == Some(&SqlState::UNIQUE_VIOLATION) {
        return name_taken(name);
    }
    internal(e)
}

fn area(row: AreaRow) -> Area {
    Area {
        id: row.id,
        name: row.name,
        archived: row.archived,
    }
}

impl Projects {
    pub(crate) async fn area_list(
        &self,
        caller: Option<&authzapi::Principal>,
        project: String,
    ) -> Result<Areas, Error> {
        let (row, _) = self.visible_to(caller, &project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let rows = area_store::list(&self.pipe, &row.id).await.map_err(internal)?;
        Ok(Areas {
            areas: rows.into_iter().map(area).collect(),
        })
    }

    pub(crate) async fn area_add(
        &self,
        caller: authzapi::Principal,
        project: String,
        name: String,
    ) -> Result<Area, Error> {
        check_name(&name)?;
        let (row, _) = self.administered(&caller, &project).await?;
        // None: the project was deleted since it was read.
        let added = area_store::insert(&self.pipe, &row.id, &name)
            .await
            .map_err(|e| write_error(e, &name))?;
        let added = added.ok_or_else(|| Error::not_found(UNKNOWN_PROJECT))?;
        tracing::info!(project = %row.id, by = %caller.id, area = %added.id, "tracker: area added");
        Ok(area(added))
    }

    pub(crate) async fn area_rename(
        &self,
        caller: authzapi::Principal,
        project: String,
        area_id: String,
        name: String,
    ) -> Result<Area, Error> {
        check_name(&name)?;
        let (row, _) = self.administered(&caller, &project).await?;
        if !is_uuid(&area_id) {
            return Err(Error::not_found(UNKNOWN_AREA));
        }
        let renamed = area_store::rename(&self.pipe, &row.id, &area_id, &name)
            .await
            .map_err(|e| write_error(e, &name))?;
        if let Some(renamed) = renamed {
            return Ok(area(renamed));
        }
        match area_store::by_id(&self.pipe, &row.id, &area_id)
            .await
            .map_err(internal)?
        {
            Some(found) if found.archived => Err(Error::invalid(AREA_ARCHIVED)),
            _ => Err(Error::not_found(UNKNOWN_AREA)),
        }
    }

    pub(crate) async fn area_archive(
        &self,
        caller: authzapi::Principal,
        project: String,
        area_id: String,
    ) -> Result<(), Error> {
        let (row, _) = self.administered(&caller, &project).await?;
        if !is_uuid(&area_id)
            || !area_store::archive(&self.pipe, &row.id, &area_id)
                .await
                .map_err(internal)?
        {
            return Err(Error::not_found(UNKNOWN_AREA));
        }
        tracing::info!(project = %row.id, by = %caller.id, area = %area_id, "tracker: area archived");
        Ok(())
    }
}
