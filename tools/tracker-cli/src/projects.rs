//! Project key → uuid. Project routes take the uuid and no op looks a project up by key, so the
//! CLI pages `tracker.list` and caches the uuid in the profile (`projects`). A cached uuid the
//! server answers NotFound for is resolved again once (a project deleted and made anew).

use serde::Deserialize;
use serde_json::{json, Value};

use crate::args::Args;
use crate::http::Session;
use crate::routes::{route, Route};
use crate::Fail;

#[derive(Debug, Deserialize)]
struct Project {
    id: String,
    key: String,
}

/// `trackerapi::ProjectPage` as sent.
#[derive(Debug, Deserialize)]
struct ProjectPage {
    projects: Vec<Project>,
    #[serde(default)]
    next: String,
}

/// `--project`, else the profile's default project.
pub fn key(args: &Args, session: &Session) -> Result<String, Fail> {
    match args.value("project")? {
        Some(key) => Ok(key.to_string()),
        None => session.profile().project.clone().ok_or_else(|| {
            Fail::usage(format!("no project: pass --project <key> (profile `{}` names no default project)", session.name()))
        }),
    }
}

/// Calls a project route (`{id}`) for the project `key`.
pub fn call(session: &Session, key: &str, route: &Route, body: &Value) -> Result<Value, Fail> {
    let cached = session.profile().projects.get(key).cloned();
    let id = match &cached {
        Some(id) => id.clone(),
        None => resolve(session, key)?,
    };
    match session.call(route, &[("id", &id)], Some(body)) {
        Err(Fail::Failed { status: Some(404), message }) if cached.is_some() => {
            let fresh = resolve(session, key)?;
            if fresh == id {
                return Err(Fail::Failed { status: Some(404), message });
            }
            session.call(route, &[("id", &fresh)], Some(body))
        }
        answer => answer,
    }
}

/// Pages `tracker.list` for `key` and caches the answer (or drops a stale entry).
fn resolve(session: &Session, key: &str) -> Result<String, Fail> {
    let mut cursor = String::new();
    let found = loop {
        let answer = session.call(route("tracker.list"), &[], Some(&json!({ "cursor": cursor, "limit": 0 })))?;
        let page: ProjectPage =
            serde_json::from_value(answer).map_err(|err| Fail::failed(format!("unreadable project list answer: {err}")))?;
        if let Some(project) = page.projects.into_iter().find(|project| project.key == key) {
            break Some(project.id);
        }
        if page.next.is_empty() || page.next == cursor {
            break None;
        }
        cursor = page.next;
    };
    let store = session.store();
    if let Some(mut profile) = store.profile(session.name())? {
        let changed = match &found {
            Some(id) => profile.projects.insert(key.to_string(), id.clone()).as_ref() != Some(id),
            None => profile.projects.remove(key).is_some(),
        };
        if changed {
            store.save_profile(session.name(), &profile)?;
        }
    }
    found.ok_or_else(|| Fail::failed(format!("no project `{key}` among the projects you can read")))
}
