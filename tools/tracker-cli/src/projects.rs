//! Project key → uuid. Project routes take the uuid and no op looks a project up by key, so the
//! CLI pages `tracker.list` and caches the uuid in the profile (`projects`). A cached uuid the
//! server answers NotFound for is resolved again once (a project deleted and made anew).

use serde::Deserialize;
use serde_json::{json, Value};

use std::io::Write;

use crate::args::{self, Args};
use crate::config;
use crate::http::Session;
use crate::output;
use crate::routes::{route, Route};
use crate::{emit, Ctx, Fail};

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
            Fail::usage(format!(
                "no project: pass --project <key>, or give profile `{0}` a default: tracker --profile {0} profile set-project <key>",
                session.name()
            ))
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
        Err(Fail::Failed {
            status: Some(404),
            message,
        }) if cached.is_some() => {
            let fresh = resolve(session, key)?;
            if fresh == id {
                return Err(Fail::Failed {
                    status: Some(404),
                    message,
                });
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
        let answer = session.call(
            route("tracker.list"),
            &[],
            Some(&json!({ "cursor": cursor, "limit": 0 })),
        )?;
        let page: ProjectPage = serde_json::from_value(answer)
            .map_err(|err| Fail::failed(format!("unreadable project list answer: {err}")))?;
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

/// `tracker profile set-project <key | ->`: the selected profile's default project (`-` clears it). A key
/// the profile cannot read is refused and leaves the default as it was.
pub fn profile_set_project(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let word = args::one_word(rest, "a project key, or - for no default project")?;
    let project = (word != "-").then(|| word.to_string());
    if let Some(key) = &project {
        resolve(&Session::open(ctx)?, key)?;
    }
    let store = ctx.store()?;
    let (name, mut profile) = config::select(ctx, &store)?;
    profile.project = project.clone();
    store.save_profile(&name, &profile)?;
    let text = match &project {
        Some(key) => format!("profile `{name}` default project: {key}"),
        None => format!("profile `{name}` has no default project"),
    };
    emit(ctx, out, &text, &json!({ "profile": name, "project": project }))
}

/// `tracker project show`: the project as `tracker.get` answers it.
pub fn show(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let key = key(args, &session)?;
    let answer = call(&session, &key, route("tracker.get"), &json!({}))?;
    let shown = output::shown(&answer);
    let text = |name: &str| shown[name].as_str().unwrap_or_default().to_string();
    let repository = text("repository");
    let actions: Vec<&str> = shown["actions"]
        .as_array()
        .map(|all| all.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let rendered = format!(
        "{}  {}\nvisibility  {}\nrepository  {}\nactions  {}",
        text("key"),
        text("name"),
        if answer["public"].as_bool().unwrap_or(false) {
            "public"
        } else {
            "private"
        },
        if repository.is_empty() { "(none)" } else { &repository },
        actions.join(", ")
    );
    emit(ctx, out, &rendered, &answer)
}

/// `tracker project repository <repo-id | ->`: reads the project's link, then sets it (`-` unlinks)
/// against what was read.
pub fn repository(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    let word = args::one_word(rest, "a repository id, or - to unlink")?;
    let wanted = if word == "-" { "" } else { word };
    let session = Session::open(ctx)?;
    let key = key(args, &session)?;
    let shown = call(&session, &key, route("tracker.get"), &json!({}))?;
    let shown_repository = shown["repository"].as_str().unwrap_or_default();
    let request = json!({ "repository": wanted, "shown_repository": shown_repository });
    call(&session, &key, route("tracker.setRepository"), &request)?;
    let text = if wanted.is_empty() {
        format!("{key} repository unlinked")
    } else {
        format!("{key} repository {wanted}")
    };
    emit(ctx, out, &text, &json!({ "project": key, "repository": wanted }))
}

#[cfg(test)]
#[path = "projects_tests.rs"]
mod projects_tests;
