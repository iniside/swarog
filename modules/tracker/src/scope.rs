use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{AreaPaths, MAX_AREA_PATHS, MAX_AREA_PATH_BYTES};

use crate::areas::{AREA_ARCHIVED, UNKNOWN_AREA};
use crate::service::{internal, is_uuid, Projects};

fn is_relative(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    !pattern.starts_with(['/', '\\']) && !drive
}

pub(crate) fn check_patterns(patterns: &[String]) -> Result<(), Error> {
    if patterns.len() > MAX_AREA_PATHS {
        return Err(Error::invalid(format!("patterns: at most {MAX_AREA_PATHS}")));
    }
    for (i, pattern) in patterns.iter().enumerate() {
        if pattern.is_empty() || pattern.len() > MAX_AREA_PATH_BYTES {
            return Err(Error::invalid(format!("patterns[{i}]: 1 to {MAX_AREA_PATH_BYTES} bytes")));
        }
        if !is_relative(pattern) {
            return Err(Error::invalid(format!("patterns[{i}]: a repository-relative path")));
        }
        if pattern.split(['/', '\\']).any(|segment| segment == "..") {
            return Err(Error::invalid(format!("patterns[{i}]: a .. segment")));
        }
        if pattern.chars().any(char::is_control) {
            return Err(Error::invalid(format!("patterns[{i}]: a control character")));
        }
        if patterns[..i].contains(pattern) {
            return Err(Error::invalid(format!("patterns[{i}]: a repeat")));
        }
    }
    Ok(())
}

impl Projects {
    pub(crate) async fn area_set_paths(
        &self,
        caller: Principal,
        project: String,
        area: String,
        patterns: Vec<String>,
    ) -> Result<AreaPaths, Error> {
        check_patterns(&patterns)?;
        let (row, _) = self.administered(&caller, &project).await?;
        if !is_uuid(&area) {
            return Err(Error::not_found(UNKNOWN_AREA));
        }
        let answer: String = self
            .pipe
            .query_one(
                "SELECT tracker.set_area_paths($1::uuid, $2::uuid, $3)",
                &[(&row.id, Type::TEXT), (&area, Type::TEXT), (&patterns, Type::TEXT_ARRAY)],
            )
            .await
            .map_err(internal)?
            .get(0);
        match answer.as_str() {
            "ok" => {}
            "gone" => return Err(Error::not_found(UNKNOWN_AREA)),
            "archived" => return Err(Error::invalid(AREA_ARCHIVED)),
            other => {
                tracing::error!(answer = %other, "tracker: an area paths write answered an unknown status");
                return Err(Error::internal("tracker: an area paths write answered an unknown status"));
            }
        }
        tracing::info!(project = %row.id, by = %caller.id, area = %area, "tracker: area paths set");
        Ok(AreaPaths { area, patterns })
    }
}
