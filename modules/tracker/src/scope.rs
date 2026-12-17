use authzapi::Principal;
use opsapi::Error;
use pgpipe::tokio_postgres::types::Type;
use trackerapi::{
    AreaPaths, AreaScope, ScopeMode, StepScope, DEFAULT_SCOPE_MODE, MAX_AREA_PATHS, MAX_AREA_PATH_BYTES, SCOPE_MODES,
};

use crate::areas::{AREA_ARCHIVED, UNKNOWN_AREA};
use crate::items::{purged, shown};
use crate::service::{internal, is_uuid, Projects, REGISTRATION_PENDING, UNKNOWN_PROJECT};

pub(crate) const SAME_MODE: &str = "mode: the same as from_mode";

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
            return Err(Error::invalid(format!(
                "patterns[{i}]: 1 to {MAX_AREA_PATH_BYTES} bytes"
            )));
        }
        if !is_relative(pattern) {
            return Err(Error::invalid(format!("patterns[{i}]: a repository-relative path")));
        }
        if pattern.contains('\\') {
            return Err(Error::invalid(format!(
                "patterns[{i}]: a backslash; paths are /-separated"
            )));
        }
        if pattern.split('/').any(|segment| segment == "..") {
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
                &[
                    (&row.id, Type::TEXT),
                    (&area, Type::TEXT),
                    (&patterns, Type::TEXT_ARRAY),
                ],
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
                return Err(Error::internal(
                    "tracker: an area paths write answered an unknown status",
                ));
            }
        }
        tracing::info!(project = %row.id, by = %caller.id, area = %area, "tracker: area paths set");
        Ok(AreaPaths { area, patterns })
    }
}

fn check_mode(field: &str, value: &str) -> Result<(), Error> {
    if SCOPE_MODES.contains(&value) {
        return Ok(());
    }
    Err(Error::invalid(format!("{field}: one of {}", SCOPE_MODES.join(", "))))
}

impl Projects {
    pub(crate) async fn scope_set_mode(
        &self,
        caller: Principal,
        project: String,
        mode: String,
        from_mode: String,
    ) -> Result<ScopeMode, Error> {
        check_mode("from_mode", &from_mode)?;
        check_mode("mode", &mode)?;
        if mode == from_mode {
            return Err(Error::invalid(SAME_MODE));
        }
        let (row, _) = self.administered(&caller, &project).await?;
        let answer = self
            .pipe
            .query_one(
                "SELECT out_status, out_detail, out_at FROM tracker.set_scope_mode($1::uuid, $2, $3, $4::uuid, $5)",
                &[
                    (&row.id, Type::TEXT),
                    (&from_mode, Type::TEXT),
                    (&mode, Type::TEXT),
                    (&caller.id, Type::TEXT),
                    (&DEFAULT_SCOPE_MODE, Type::TEXT),
                ],
            )
            .await
            .map_err(internal)?;
        let status: String = answer.get(0);
        let detail: Option<String> = answer.get(1);
        match status.as_str() {
            "ok" => {}
            "purged" => return Err(purged(&detail.unwrap_or_default(), &caller, &[])),
            "gone" => return Err(Error::not_found(UNKNOWN_PROJECT)),
            "conflict" => {
                return Err(Error::conflict(format!(
                    "from_mode: the project is {}",
                    detail.unwrap_or_default()
                )));
            }
            other => {
                tracing::error!(answer = %other, "tracker: a scope mode write answered an unknown status");
                return Err(Error::internal(
                    "tracker: a scope mode write answered an unknown status",
                ));
            }
        }
        let handles = self.handles(vec![caller.id.clone()]).await?;
        tracing::info!(project = %row.id, by = %caller.id, mode = %mode, "tracker: scope mode set");
        Ok(ScopeMode {
            mode,
            updated_by: shown(&handles, &Some(caller.id.clone())),
            updated_at: answer.get(2),
        })
    }

    pub(crate) async fn scope_read(&self, caller: Principal, project: String) -> Result<StepScope, Error> {
        let (row, _) = self.visible(&caller, &project).await?;
        if !row.granted {
            return Err(Error::unavailable(REGISTRATION_PENDING));
        }
        let stored = self
            .pipe
            .query_opt(
                "SELECT mode, updated_by::text, tracker.utc_text(updated_at) FROM tracker.project_scope WHERE project_id = $1::uuid",
                &[(&row.id, Type::TEXT)],
            )
            .await
            .map_err(internal)?;
        let areas = self
            .pipe
            .query(
                "SELECT a.id::text, a.name, coalesce(array_agg(p.pattern ORDER BY p.position) FILTER (WHERE p.pattern IS NOT NULL), \
                 '{}') FROM tracker.areas a LEFT JOIN tracker.area_paths p ON p.area_id = a.id \
                 WHERE a.project_id = $1::uuid AND NOT a.archived GROUP BY a.id, a.name ORDER BY a.name COLLATE \"C\"",
                &[(&row.id, Type::TEXT)],
            )
            .await
            .map_err(internal)?;
        let mode = match stored {
            None => ScopeMode {
                mode: DEFAULT_SCOPE_MODE.to_string(),
                ..ScopeMode::default()
            },
            Some(stored) => {
                let by: Option<String> = stored.get(1);
                let handles = match &by {
                    Some(id) => self.handles(vec![id.clone()]).await?,
                    None => Default::default(),
                };
                ScopeMode {
                    mode: stored.get(0),
                    updated_by: shown(&handles, &by),
                    updated_at: stored.get(2),
                }
            }
        };
        let areas = areas
            .iter()
            .map(|a| AreaScope {
                area: a.get(0),
                name: a.get(1),
                patterns: a.get(2),
            })
            .collect();
        Ok(StepScope { mode, areas })
    }
}
