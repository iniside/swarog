//! `tracker milestone`: the project's milestones (`list`), one milestone (`show`) and the resolver every milestone command uses to
//! turn a title or an id into a milestone of the project.

use std::io::Write;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::http::Session;
use crate::items::{self, is_uuid, text_of};
use crate::output;
use crate::routes::route;
use crate::{emit, projects, roadmaps, Ctx, Fail};

/// A milestone as `tracker.listMilestones` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Row {
    pub title: String,
    pub state: String,
    pub version: i64,
}

/// A milestone named on the command line: its id, and its row when the list was read to find it (a uuid is
/// passed through unread, so `row` is `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub id: String,
    pub row: Option<Row>,
}

/// `given` as a milestone of `project`: a uuid is passed through, any other value is a title matched ignoring case
/// against one list of the project's milestones, closed ones included; an unknown title is a usage error
/// listing the titles.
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
        .find(|row| text_of(&row["milestone"], "title").to_lowercase() == wanted)
    {
        let milestone = &found["milestone"];
        return Ok(Resolved {
            id: text_of(milestone, "id"),
            row: Some(row_of(milestone, given)?),
        });
    }
    let titles: Vec<String> = rows
        .iter()
        .map(|row| output::line(&text_of(&row["milestone"], "title")))
        .collect();
    let known = if titles.is_empty() {
        "none".to_string()
    } else {
        titles.join(", ")
    };
    Err(Fail::usage(format!(
        "no milestone `{given}` in {project}; the milestones are: {known}"
    )))
}

fn row_of(milestone: &Value, given: &str) -> Result<Row, Fail> {
    Ok(Row {
        title: text_of(milestone, "title"),
        state: text_of(milestone, "state"),
        version: milestone["version"]
            .as_i64()
            .ok_or_else(|| Fail::failed(format!("unreadable milestone answer for {given}: no version")))?,
    })
}

/// The row of a resolved milestone: the one the resolver read, else the project's one list answer searched by id; an
/// id the list lacks is a usage error.
pub(crate) fn row(session: &Session, project: &str, resolved: &Resolved) -> Result<Row, Fail> {
    if let Some(row) = &resolved.row {
        return Ok(row.clone());
    }
    let answer = list_answer(session, project)?;
    rows(&answer)
        .iter()
        .find(|row| text_of(&row["milestone"], "id").eq_ignore_ascii_case(&resolved.id))
        .map(|row| row_of(&row["milestone"], &resolved.id))
        .unwrap_or_else(|| Err(Fail::usage(format!("no milestone {} in {project}", resolved.id))))
}

/// `given` resolved to a milestone that takes items: a closed one is a usage error, as an unknown one is.
pub(crate) fn resolve_open(session: &Session, project: &str, given: &str) -> Result<(String, Row), Fail> {
    let resolved = resolve(session, project, given)?;
    let row = row(session, project, &resolved)?;
    if row.state == "closed" {
        return Err(Fail::usage(format!("milestone `{given}` is closed in {project}")));
    }
    Ok((resolved.id, row))
}

/// A milestone a write targets and the version it expects: `--expected-version` as given, else the row's.
struct Target {
    id: String,
    title: String,
    version: i64,
}

fn target(session: &Session, project: &str, given: &str, expected: Option<i64>) -> Result<Target, Fail> {
    let resolved = resolve(session, project, given)?;
    let (title, version) = match (expected, &resolved.row) {
        (Some(version), Some(row)) => (row.title.clone(), version),
        (Some(version), None) => (resolved.id.clone(), version),
        (None, _) => {
            let row = row(session, project, &resolved)?;
            (row.title, row.version)
        }
    };
    Ok(Target {
        id: resolved.id,
        title,
        version,
    })
}

fn list_answer(session: &Session, project: &str) -> Result<Value, Fail> {
    projects::call(session, project, route("tracker.listMilestones"), &json!({}))
}

fn rows(answer: &Value) -> &[Value] {
    answer["milestones"].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// `tracker milestone list`: one line per milestone as the server orders them, then the open items on none.
pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let answer = list_answer(&session, &project)?;
    let mut lines: Vec<String> = rows(&answer).iter().map(row_line).collect();
    if lines.is_empty() {
        lines.push(format!("no milestones in {project}"));
    }
    lines.push(format!(
        "unassigned open: {}",
        answer["unassigned_open"].as_i64().unwrap_or(0)
    ));
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// `tracker milestone create <title>`: adds an open milestone; no due date, description or roadmap when not given.
pub fn create(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "project",
        "due",
        "body",
        "body-file",
        "roadmap",
        "on-behalf-of",
        "model",
    ])?;
    let title = args::one_word(rest, "the milestone's title")?;
    let description = items::body(args)?.unwrap_or_default();
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let roadmap = roadmap_id(&session, &project, args.value("roadmap")?)?;
    let request = json!({
        "title": title,
        "description": description,
        "due_date": args.value("due")?.unwrap_or_default(),
        "roadmap": roadmap,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.createMilestone"), &request)?;
    emit(
        ctx,
        out,
        &format!(
            "created {}  {}",
            output::line(&text_of(&answer, "title")),
            text_of(&answer, "id")
        ),
        &answer,
    )
}

/// `tracker milestone edit <m>`: sends only the fields given; `--clear description|due|roadmap` empties one.
pub fn edit(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "project",
        "expected-version",
        "current",
        "title",
        "due",
        "body",
        "body-file",
        "roadmap",
        "clear",
        "on-behalf-of",
        "model",
    ])?;
    let given = args::one_word(rest, "a milestone title or id")?;
    let expected = items::expected_version(args)?;
    let title = args.value("title")?.unwrap_or_default();
    let due = args.value("due")?.unwrap_or_default();
    let description = items::body(args)?.unwrap_or_default();
    let roadmap = args.value("roadmap")?;
    let clear = clearing(args, !description.is_empty(), !due.is_empty(), roadmap.is_some())?;
    if title.is_empty() && due.is_empty() && description.is_empty() && roadmap.is_none() && clear.is_empty() {
        return Err(Fail::usage(
            "nothing to change: give --title, --due, --body, --body-file, --roadmap or --clear",
        ));
    }
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let roadmap = roadmap_id(&session, &project, roadmap)?;
    let target = target(&session, &project, given, expected)?;
    let request = json!({
        "milestone": target.id,
        "expected_version": target.version,
        "title": title,
        "description": description,
        "due_date": due,
        "roadmap": roadmap,
        "clear": clear,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.editMilestone"), &request)?;
    emit(
        ctx,
        out,
        &format!(
            "edited {}  (version {})",
            output::line(&text_of(&answer, "title")),
            answer["version"]
        ),
        &answer,
    )
}

/// The id of the roadmap `--roadmap` names, resolved before the write; None when not given.
fn roadmap_id(session: &Session, project: &str, given: Option<&str>) -> Result<Option<String>, Fail> {
    given
        .map(|given| roadmaps::resolve(session, project, given).map(|found| found.id))
        .transpose()
}

/// `--clear` as the op's field names; `description`, `due` and `roadmap` only, each once and not also given a value.
fn clearing(args: &Args, has_description: bool, has_due: bool, has_roadmap: bool) -> Result<Vec<&'static str>, Fail> {
    let mut fields: Vec<&'static str> = Vec::new();
    for name in args.values("clear") {
        let (field, given) = match name {
            "description" => ("description", has_description),
            "due" => ("due_date", has_due),
            "roadmap" => ("roadmap", has_roadmap),
            other => {
                return Err(Fail::usage(format!(
                    "--clear {other}: expected description, due or roadmap"
                )))
            }
        };
        if given {
            return Err(Fail::usage(format!("--clear {name} with a new value for it")));
        }
        if fields.contains(&field) {
            return Err(Fail::usage(format!("--clear {name} given twice")));
        }
        fields.push(field);
    }
    Ok(fields)
}

/// `tracker milestone close|reopen <m>`.
pub fn change_state(ctx: &Ctx, args: &Args, verb: &str, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "expected-version", "current", "on-behalf-of", "model"])?;
    let given = args::one_word(rest, "a milestone title or id")?;
    let expected = items::expected_version(args)?;
    let state = if verb == "close" { "closed" } else { "open" };
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let target = target(&session, &project, given, expected)?;
    let request = json!({
        "milestone": target.id,
        "expected_version": target.version,
        "state": state,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.setMilestoneState"), &request)?;
    emit(
        ctx,
        out,
        &format!(
            "{} is now {}  (version {})",
            output::line(&text_of(&answer, "title")),
            text_of(&answer, "state"),
            answer["version"]
        ),
        &answer,
    )
}

/// `tracker milestone delete <m>`: the items stay, off the milestone.
pub fn delete(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "expected-version", "current", "on-behalf-of", "model"])?;
    let given = args::one_word(rest, "a milestone title or id")?;
    let expected = items::expected_version(args)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let target = target(&session, &project, given, expected)?;
    let request = json!({
        "milestone": target.id,
        "expected_version": target.version,
        "on_behalf_of": items::on_behalf_of(ctx, args, &session)?,
        "model": items::model(ctx, args)?,
    });
    let answer = projects::call(&session, &project, route("tracker.deleteMilestone"), &request)?;
    emit(ctx, out, &format!("deleted {}", output::line(&target.title)), &answer)
}

/// `tracker milestone show <m>`: the row, the description, the top items, the plans and the last activity.
pub fn show(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project"])?;
    let given = args::one_word(rest, "a milestone title or id")?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let found = resolve(&session, &project, given)?;
    let answer = projects::call(
        &session,
        &project,
        route("tracker.getMilestone"),
        &json!({ "milestone": found.id }),
    )?;
    emit(ctx, out, &render(&answer), &answer)
}

fn or_dash(text: String) -> String {
    if text.is_empty() {
        "-".to_string()
    } else {
        text
    }
}

/// [`summary_line`], then `  roadmap <name>` for a milestone on one.
fn row_line(row: &Value) -> String {
    let row = &output::shown(row);
    let mut line = summary_line(row);
    let roadmap = text_of(&row["milestone"]["roadmap"], "name");
    if !roadmap.is_empty() {
        line.push_str(&format!("  roadmap {roadmap}"));
    }
    line
}

/// `<title>  <state>  due <date|->  <done>/<total> done  (<n> <state>, ...)`.
pub(crate) fn summary_line(row: &Value) -> String {
    let row = &output::shown(row);
    let milestone = &row["milestone"];
    let not_done: Vec<String> = row["not_done"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|entry| format!("{} {}", entry["count"].as_i64().unwrap_or(0), text_of(entry, "state")))
        .collect();
    let mut line = format!(
        "{}  {}  due {}  {}/{} done",
        text_of(milestone, "title"),
        text_of(milestone, "state"),
        or_dash(text_of(milestone, "due_date")),
        row["done"].as_i64().unwrap_or(0),
        row["total"].as_i64().unwrap_or(0)
    );
    if !not_done.is_empty() {
        line.push_str(&format!("  ({})", not_done.join(", ")));
    }
    line
}

fn render(detail: &Value) -> String {
    let detail = &output::shown(detail);
    let row = &detail["row"];
    let mut lines = vec![row_line(row)];
    let description = text_of(&row["milestone"], "description");
    if !description.is_empty() {
        lines.push(String::new());
        lines.push(description);
    }
    let top = row["top"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !top.is_empty() {
        lines.push(String::new());
        lines.push("top items:".to_string());
        for item in top {
            lines.push(format!(
                "  {}  {}  {}  {}",
                text_of(item, "key"),
                text_of(item, "state"),
                or_dash(text_of(item, "priority")),
                text_of(item, "title")
            ));
        }
    }
    let plans = detail["plans"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !plans.is_empty() {
        lines.push(String::new());
        lines.push("plans:".to_string());
        for plan in plans {
            let addressed: Vec<&str> = plan["addressed"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(Value::as_str)
                .collect();
            lines.push(format!(
                "  {}  {}  {}/{} steps  addresses {}",
                text_of(plan, "slug"),
                text_of(plan, "status"),
                plan["done_steps"].as_i64().unwrap_or(0),
                plan["total_steps"].as_i64().unwrap_or(0),
                addressed.join(", ")
            ));
        }
    }
    let activity = detail["activity"].as_array().map(Vec::as_slice).unwrap_or_default();
    if !activity.is_empty() {
        lines.push(String::new());
        lines.push("activity:".to_string());
        lines.extend(activity.iter().map(activity_line));
    }
    lines.join("\n")
}

/// `<at>  <actor>[ for <user>][ (<model>)]  <item|milestone>  <field: old -> new, ...>`.
fn activity_line(entry: &Value) -> String {
    let mut who = text_of(entry, "actor");
    let behalf = text_of(entry, "on_behalf_of");
    if !behalf.is_empty() {
        who.push_str(&format!(" for {behalf}"));
    }
    let model = text_of(entry, "model");
    if !model.is_empty() {
        who.push_str(&format!(" ({model})"));
    }
    let changes: Vec<String> = entry["changes"]
        .as_object()
        .map(|fields| {
            fields
                .iter()
                .map(|(field, pair)| format!("{field}: {} -> {}", plain(&pair[0]), plain(&pair[1])))
                .collect()
        })
        .unwrap_or_default();
    let item = text_of(entry, "item");
    format!(
        "  {}  {who}  {}  {}",
        text_of(entry, "at"),
        if item.is_empty() { "milestone" } else { item.as_str() },
        changes.join(", ")
    )
}

fn plain(value: &Value) -> String {
    match value {
        Value::String(text) if text.is_empty() => "-".to_string(),
        Value::String(text) => text.clone(),
        Value::Null => "-".to_string(),
        // A history row names a roadmap as `{id, name}`.
        Value::Object(named) if named.contains_key("name") => text_of(value, "name"),
        other => other.to_string(),
    }
}

#[cfg(test)]
#[path = "milestones_tests.rs"]
mod milestones_tests;
