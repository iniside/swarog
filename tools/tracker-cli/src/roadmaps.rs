//! `tracker roadmap`: the project's roadmaps (`list`), one roadmap with its milestones (`show`), the writes, and the
//! resolver that turns a name or an id into a roadmap of the project.

use std::io::Write;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::http::Session;
use crate::items::{self, is_uuid, text_of};
use crate::output;
use crate::routes::route;
use crate::{emit, milestones, projects, Ctx, Fail};

/// A roadmap as `tracker.listRoadmaps` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub name: String,
    pub version: i64,
    /// Its open and closed milestones.
    pub milestones: i64,
}

/// A roadmap named on the command line: its id, and its row when the list was read to find it (a uuid is
/// passed through unread, so `row` is `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub id: String,
    pub row: Option<Row>,
}

/// `given` as a roadmap of `project`: a uuid is passed through, any other value is a name matched ignoring case
/// against one list of the project's roadmaps, archived ones included; an unknown name is a usage error listing
/// the names.
pub(crate) fn resolve(session: &Session, project: &str, given: &str) -> Result<Resolved, Fail> {
    if is_uuid(given) {
        return Ok(Resolved {
            id: given.to_ascii_lowercase(),
            row: None,
        });
    }
    let answer = list_answer(session, project)?;
    let rows = rows(&answer);
    let wanted = given.to_lowercase();
    if let Some(found) = rows
        .iter()
        .find(|row| text_of(&row["roadmap"], "name").to_lowercase() == wanted)
    {
        return Ok(Resolved {
            id: text_of(&found["roadmap"], "id"),
            row: Some(row_of(found, given)?),
        });
    }
    let names: Vec<String> = rows
        .iter()
        .map(|row| output::line(&text_of(&row["roadmap"], "name")))
        .collect();
    let known = if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    };
    Err(Fail::usage(format!(
        "no roadmap `{given}` in {project}; the roadmaps are: {known}"
    )))
}

fn row_of(row: &Value, given: &str) -> Result<Row, Fail> {
    Ok(Row {
        name: text_of(&row["roadmap"], "name"),
        version: row["roadmap"]["version"]
            .as_i64()
            .ok_or_else(|| Fail::failed(format!("unreadable roadmap answer for {given}: no version")))?,
        milestones: count(row, "open") + count(row, "closed"),
    })
}

/// The row of a resolved roadmap: the one the resolver read, else the project's one list answer searched by id; an
/// id the list lacks is a usage error.
fn row(session: &Session, project: &str, resolved: &Resolved) -> Result<Row, Fail> {
    if let Some(row) = &resolved.row {
        return Ok(row.clone());
    }
    let answer = list_answer(session, project)?;
    rows(&answer)
        .iter()
        .find(|row| text_of(&row["roadmap"], "id").eq_ignore_ascii_case(&resolved.id))
        .map(|row| row_of(row, &resolved.id))
        .unwrap_or_else(|| Err(Fail::usage(format!("no roadmap {} in {project}", resolved.id))))
}

/// A roadmap a write targets and the version it expects: `--expected-version` as given, else the row's.
struct Target {
    id: String,
    version: i64,
}

fn target(session: &Session, project: &str, given: &str, expected: Option<i64>) -> Result<Target, Fail> {
    let resolved = resolve(session, project, given)?;
    let version = match expected {
        Some(version) => version,
        None => row(session, project, &resolved)?.version,
    };
    Ok(Target {
        id: resolved.id,
        version,
    })
}

fn list_answer(session: &Session, project: &str) -> Result<Value, Fail> {
    projects::call(session, project, route("tracker.listRoadmaps"), &json!({}))
}

fn rows(answer: &Value) -> &[Value] {
    answer["roadmaps"].as_array().map(Vec::as_slice).unwrap_or_default()
}

fn count(row: &Value, name: &str) -> i64 {
    row[name].as_i64().unwrap_or(0)
}

/// `tracker roadmap list`: one line per roadmap as the server orders them, then the milestones on none.
pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let answer = list_answer(&session, &project)?;
    let mut lines: Vec<String> = rows(&answer).iter().map(row_line).collect();
    if lines.is_empty() {
        lines.push(format!("no roadmaps in {project}"));
    }
    let outside = answer["no_roadmap"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !outside.is_empty() {
        lines.push("not on a roadmap:".to_string());
        lines.extend(outside.iter().map(|row| format!("  {}", milestones::summary_line(row))));
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// `tracker roadmap show <r>`: the roadmap's line, its description and its milestones.
pub fn show(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    let given = args::one_word(rest, "a roadmap name or id")?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let found = resolve(&session, &project, given)?;
    let answer = projects::call(
        &session,
        &project,
        route("tracker.getRoadmap"),
        &json!({ "roadmap": found.id }),
    )?;
    emit(ctx, out, &render(&answer), &answer)
}

/// `tracker roadmap create <name>`: adds an open roadmap.
pub fn create(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "body", "body-file", "on-behalf-of", "model"])?;
    let name = args::one_word(rest, "the roadmap's name")?;
    let description = items::body(args)?.unwrap_or_default();
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let request = json!({
        "name": name,
        "description": description,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.createRoadmap"), &request)?;
    emit(
        ctx,
        out,
        &format!(
            "created {}  {}",
            output::line(&text_of(&answer, "name")),
            text_of(&answer, "id")
        ),
        &answer,
    )
}

/// `tracker roadmap edit <r>`: sends only the fields given; `--clear description` empties it.
pub fn edit(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "project",
        "expected-version",
        "current",
        "name",
        "body",
        "body-file",
        "clear",
        "on-behalf-of",
        "model",
    ])?;
    let given = args::one_word(rest, "a roadmap name or id")?;
    let expected = items::expected_version(args)?;
    let name = args.value("name")?.unwrap_or_default();
    let description = items::body(args)?.unwrap_or_default();
    let clear = clearing(args, !description.is_empty())?;
    if name.is_empty() && description.is_empty() && clear.is_empty() {
        return Err(Fail::usage(
            "nothing to change: give --name, --body, --body-file or --clear",
        ));
    }
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let target = target(&session, &project, given, expected)?;
    let request = json!({
        "roadmap": target.id,
        "expected_version": target.version,
        "name": name,
        "description": description,
        "clear": clear,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.editRoadmap"), &request)?;
    emit(
        ctx,
        out,
        &format!(
            "edited {}  (version {})",
            output::line(&text_of(&answer, "name")),
            answer["version"]
        ),
        &answer,
    )
}

/// `--clear` as the op's field names; `description` only, once and not also given a value.
fn clearing(args: &Args, has_description: bool) -> Result<Vec<&'static str>, Fail> {
    let mut fields: Vec<&'static str> = Vec::new();
    for name in args.values("clear") {
        if name != "description" {
            return Err(Fail::usage(format!("--clear {name}: expected description")));
        }
        if has_description {
            return Err(Fail::usage(format!("--clear {name} with a new value for it")));
        }
        if !fields.is_empty() {
            return Err(Fail::usage(format!("--clear {name} given twice")));
        }
        fields.push("description");
    }
    Ok(fields)
}

/// `tracker roadmap archive|reopen <r>`.
pub fn change_state(ctx: &Ctx, args: &Args, verb: &str, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "expected-version", "current", "on-behalf-of", "model"])?;
    let given = args::one_word(rest, "a roadmap name or id")?;
    let expected = items::expected_version(args)?;
    let state = if verb == "archive" { "archived" } else { "open" };
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let target = target(&session, &project, given, expected)?;
    let request = json!({
        "roadmap": target.id,
        "expected_version": target.version,
        "state": state,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.setRoadmapState"), &request)?;
    emit(
        ctx,
        out,
        &format!(
            "{} is now {}  (version {})",
            output::line(&text_of(&answer, "name")),
            text_of(&answer, "state"),
            answer["version"]
        ),
        &answer,
    )
}

/// `tracker roadmap delete <r>`: its milestones stay, on no roadmap. The op answers nothing, so the count said
/// is that of the list read before the delete.
pub fn delete(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "expected-version", "current", "on-behalf-of", "model"])?;
    let given = args::one_word(rest, "a roadmap name or id")?;
    let expected = items::expected_version(args)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let resolved = resolve(&session, &project, given)?;
    let row = row(&session, &project, &resolved)?;
    let request = json!({
        "roadmap": resolved.id,
        "expected_version": expected.unwrap_or(row.version),
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.deleteRoadmap"), &request)?;
    let moved = match row.milestones {
        1 => "1 milestone".to_string(),
        n => format!("{n} milestones"),
    };
    emit(
        ctx,
        out,
        &format!("deleted {}; {moved} moved to no roadmap", output::line(&row.name)),
        &answer,
    )
}

/// `<name>  <state>  <n> open, <n> closed  <done>/<total> done  next due <date> <title>|-`.
fn row_line(row: &Value) -> String {
    let row = &output::shown(row);
    let roadmap = &row["roadmap"];
    let next = &row["next_due"];
    let next = if next.is_null() {
        "-".to_string()
    } else {
        format!("{} {}", text_of(next, "due_date"), text_of(next, "title"))
    };
    format!(
        "{}  {}  {} open, {} closed  {}/{} done  next due {next}",
        text_of(roadmap, "name"),
        text_of(roadmap, "state"),
        count(row, "open"),
        count(row, "closed"),
        count(row, "done"),
        count(row, "total")
    )
}

fn render(detail: &Value) -> String {
    let detail = &output::shown(detail);
    let row = &detail["row"];
    let mut lines = vec![row_line(row)];
    let description = text_of(&row["roadmap"], "description");
    if !description.is_empty() {
        lines.push(String::new());
        lines.push(description);
    }
    let inside = detail["milestones"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !inside.is_empty() {
        lines.push(String::new());
        lines.push("milestones:".to_string());
        lines.extend(inside.iter().map(|row| format!("  {}", milestones::summary_line(row))));
    }
    lines.join("\n")
}

#[cfg(test)]
#[path = "roadmaps_tests.rs"]
mod roadmaps_tests;
