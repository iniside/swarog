//! Merge requests over the `review.*` ops: the reads `mr list`, `mr show` and `mr rules`, and the writes
//! `mr set-rules`, `create`, `ready`, `edit`, `reviewers`, `comment`, `resolve`, `approve`,
//! `request-changes`, `close`, `reopen` and `merge`; every write refuses a profile whose key
//! was inherited. `merge` checks review's gate, then merges and pushes through the Lore CLI. A repository is `--repo <id>`, else the repository the selected project links (`tracker.get`).

use serde_json::{json, Value};

use std::io::{Read, Write};

use crate::args::{self, Args};
use crate::config::require_own_key;
use crate::http::Session;
use crate::lore::{self, Runner};
use crate::lore_steps::{is_lore_id, stopped, without_escapes, LoreSteps};
use crate::projects;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// Comments asked per `review.get` page (`reviewapi::MAX_PAGE_LIMIT`).
const PAGE_LIMIT: i64 = 100;

/// `--repo`, else the selected project's linked repository; a project with no link is a usage error.
pub fn repository(args: &Args, session: &Session) -> Result<String, Fail> {
    if let Some(repo) = args.value("repo")? {
        if args.value("project")?.is_some() {
            return Err(Fail::usage(
                "--repo and --project name the repository twice: pass one of them",
            ));
        }
        return Ok(repo.to_string());
    }
    project_repository(session, &projects::key(args, session)?)
}

/// The repository the project `key` links; a project with no link is a usage error.
pub fn project_repository(session: &Session, key: &str) -> Result<String, Fail> {
    let project = projects::call(session, key, route("tracker.get"), &json!({}))?;
    match project["repository"].as_str().unwrap_or_default() {
        "" => Err(Fail::usage(format!(
            "project {key} links no repository: pass --repo <id>"
        ))),
        repository => Ok(repository.to_string()),
    }
}

/// `--state` as `review.list` takes it: `all` is every state.
fn list_state(args: &Args) -> Result<&'static str, Fail> {
    match args.value("state")?.unwrap_or("open") {
        "open" => Ok("open"),
        "draft" => Ok("draft"),
        "merged" => Ok("merged"),
        "closed" => Ok("closed"),
        "all" => Ok(""),
        other => Err(Fail::usage(format!(
            "`--state {other}`: expected open, draft, merged, closed or all"
        ))),
    }
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

/// `open`, or `draft` for an open draft, else the stored state.
fn shown_state(merge_request: &Value) -> String {
    let state = text(merge_request, "state");
    if state == "open" && merge_request["draft"].as_i64().unwrap_or(0) != 0 {
        "draft".into()
    } else {
        state
    }
}

/// Every page of `review.list` for one repository and state.
fn list_all(session: &Session, repository: &str, state: &str) -> Result<Vec<Value>, Fail> {
    let mut items = Vec::new();
    let mut cursor = String::new();
    loop {
        let body = json!({ "repository": repository, "state": state, "author_id": "", "reviewer_id": "", "cursor": cursor, "limit": PAGE_LIMIT });
        let page = session.call(route("review.list"), &[], Some(&body))?;
        items.extend(page["items"].as_array().cloned().unwrap_or_default());
        let next = text(&page, "next_cursor");
        if next.is_empty() || next == cursor {
            return Ok(items);
        }
        cursor = next;
    }
}

pub(crate) fn get(session: &Session, id: &str, cursor: &str, limit: i64) -> Result<Value, Fail> {
    session.call(
        route("review.get"),
        &[("id", id)],
        Some(&json!({ "cursor": cursor, "limit": limit })),
    )
}

/// `tracker mr list`: every page of `review.list`, each open merge request with its approvals at the
/// current head (one `review.get` each).
pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["repo", "project", "state"])?;
    args::no_words(rest)?;
    let state = list_state(args)?;
    let session = Session::open(ctx)?;
    let repository = repository(args, &session)?;
    let items = list_all(&session, &repository, state)?;
    let mut lines = Vec::new();
    let mut listed = Vec::new();
    for mut item in items {
        let approvals = if text(&item, "state") == "open" {
            Some(
                get(&session, &text(&item, "id"), "", 1)?["approvals"]
                    .as_i64()
                    .unwrap_or(0),
            )
        } else {
            None
        };
        lines.push(format!(
            "{}  !{}  {} -> {}  {}  approvals {}",
            text(&item, "id"),
            item["number"].as_i64().unwrap_or(0),
            text(&item, "source_branch"),
            text(&item, "target_branch"),
            shown_state(&item),
            approvals.map_or("-".to_string(), |n| n.to_string()),
        ));
        item["approvals"] = approvals.map_or(Value::Null, Value::from);
        listed.push(item);
    }
    let rendered = if lines.is_empty() {
        "no merge requests".to_string()
    } else {
        lines.join("\n")
    };
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "repository": repository, "items": listed }),
    )
}

/// `tracker mr show <id>`: the merge request, its reviewers, open threads (every comment page read) and the
/// merge gate.
pub fn show(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let id = args::one_word(rest, "a merge request id")?;
    let session = Session::open(ctx)?;
    let mut view = get(&session, id, "", PAGE_LIMIT)?;
    let mut comments = view["comments"].as_array().cloned().unwrap_or_default();
    let mut cursor = text(&view, "next_cursor");
    while !cursor.is_empty() {
        let page = get(&session, id, &cursor, PAGE_LIMIT)?;
        comments.extend(page["comments"].as_array().cloned().unwrap_or_default());
        let next = text(&page, "next_cursor");
        if next == cursor {
            break;
        }
        cursor = next;
    }
    let open_threads = comments
        .iter()
        .filter(|comment| text(comment, "thread_root").is_empty() && comment["resolved"].as_i64().unwrap_or(0) == 0)
        .count();
    view["comments"] = Value::from(comments);
    view["next_cursor"] = Value::from("");
    view["open_threads"] = Value::from(open_threads);

    let merge_request = &view["merge_request"];
    let mut lines = vec![
        format!(
            "!{}  {}",
            merge_request["number"].as_i64().unwrap_or(0),
            text(merge_request, "title")
        ),
        format!("id  {}", text(merge_request, "id")),
        format!(
            "branches  {} -> {}",
            text(merge_request, "source_branch"),
            text(merge_request, "target_branch")
        ),
        format!("state  {}", shown_state(merge_request)),
        format!("source head  {}", text(merge_request, "source_head")),
        format!(
            "approvals  {} at the current head",
            view["approvals"].as_i64().unwrap_or(0)
        ),
    ];
    let reviewers = view["reviewers"].as_array().cloned().unwrap_or_default();
    if reviewers.is_empty() {
        lines.push("reviewers  (none)".into());
    } else {
        lines.push("reviewers".into());
        for reviewer in &reviewers {
            let at = if text(reviewer, "reviewed_head").is_empty() {
                "no verdict"
            } else if reviewer["current"].as_bool().unwrap_or(false) {
                "current"
            } else {
                "older revision"
            };
            lines.push(format!(
                "  {}{}  {}  round {}  {at}",
                text(reviewer, "handle"),
                identity_suffix(reviewer),
                text(reviewer, "state"),
                reviewer["rounds"].as_i64().unwrap_or(0)
            ));
        }
    }
    lines.push(format!("open threads  {open_threads}"));
    lines.push(format!(
        "merge allowed  {}",
        if view["merge_allowed"].as_bool().unwrap_or(false) {
            "yes"
        } else {
            "no"
        }
    ));
    for blocker in view["merge_blockers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        lines.push(format!("  blocker: {blocker}"));
    }
    if !text(&view, "override_head").is_empty() {
        lines.push(format!(
            "override  at {}: {}",
            text(&view, "override_head"),
            text(&view, "override_reason")
        ));
    }
    emit(ctx, out, &lines.join("\n"), &view)
}

fn rules_text(repository: &str, rules: &Value) -> String {
    let on = |name: &str| {
        if rules[name].as_bool().unwrap_or(false) {
            "on"
        } else {
            "off"
        }
    };
    format!(
        "repository  {repository}\nreview  {}\nround limit  {}\napprovals  {}\noverride  {}\nrevision  {}",
        on("review_required"),
        rules["round_limit"].as_i64().unwrap_or(0),
        rules["approvals_required"].as_i64().unwrap_or(0),
        on("override_allowed"),
        rules["revision"].as_i64().unwrap_or(0)
    )
}

fn read_rules(session: &Session, repository: &str) -> Result<Value, Fail> {
    session.call(route("review.rules"), &[("id", repository)], Some(&json!({})))
}

/// `tracker mr rules`: the repository's merge rules (defaults at revision 0 when none are stored).
pub fn rules(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["repo", "project"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let repository = repository(args, &session)?;
    let rules = read_rules(&session, &repository)?;
    emit(
        ctx,
        out,
        &rules_text(&repository, &rules),
        &json!({ "repository": repository, "rules": rules }),
    )
}

/// `--name on|off`.
fn switch(args: &Args, name: &str) -> Result<Option<bool>, Fail> {
    match args.value(name)? {
        None => Ok(None),
        Some("on") => Ok(Some(true)),
        Some("off") => Ok(Some(false)),
        Some(other) => Err(Fail::usage(format!("`--{name} {other}`: expected on or off"))),
    }
}

/// `tracker mr set-rules`: reads the rules, changes the fields given and writes them at the revision read,
/// so a change made in between is a Conflict, not overwritten.
pub fn set_rules(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["repo", "project", "review", "round-limit", "approvals", "override"])?;
    args::no_words(rest)?;
    let review = switch(args, "review")?;
    let round_limit = args::int(args, "round-limit")?;
    let approvals = args::int(args, "approvals")?;
    let override_allowed = switch(args, "override")?;
    if review.is_none() && round_limit.is_none() && approvals.is_none() && override_allowed.is_none() {
        return Err(Fail::usage(
            "nothing to set: pass --review, --round-limit, --approvals or --override",
        ));
    }
    let session = own_session(ctx)?;
    let repository = repository(args, &session)?;
    let shown = read_rules(&session, &repository)?;
    let revision = shown["revision"].as_i64().unwrap_or(0);
    let rules = json!({
        "review_required": review.unwrap_or(shown["review_required"].as_bool().unwrap_or(true)),
        "round_limit": round_limit.unwrap_or(shown["round_limit"].as_i64().unwrap_or(0)),
        "approvals_required": approvals.unwrap_or(shown["approvals_required"].as_i64().unwrap_or(0)),
        "override_allowed": override_allowed.unwrap_or(shown["override_allowed"].as_bool().unwrap_or(true)),
        "revision": revision,
    });
    let written = session.call(
        route("review.setRules"),
        &[("id", &repository)],
        Some(&json!({ "rules": rules, "revision": revision })),
    )?;
    emit(
        ctx,
        out,
        &rules_text(&repository, &written),
        &json!({ "repository": repository, "rules": written }),
    )
}

/// One merge request as a line: id, number, branches and state (decision 6: both id and number).
fn merge_request_line(merge_request: &Value) -> String {
    format!(
        "{}  !{}  {} -> {}  {}",
        text(merge_request, "id"),
        merge_request["number"].as_i64().unwrap_or(0),
        text(merge_request, "source_branch"),
        text(merge_request, "target_branch"),
        shown_state(merge_request)
    )
}

/// The selected profile's session, refused before any request when its key was inherited: a review
/// write acts as the profile's own identity.
pub(crate) fn own_session(ctx: &Ctx) -> Result<Session, Fail> {
    let session = Session::open(ctx)?;
    require_own_key(session.profile())?;
    Ok(session)
}

/// The file of `--description-file` (`-` is stdin), else none.
fn description(args: &Args) -> Result<Option<String>, Fail> {
    file_arg(args, "description-file")
}

/// The text of the file named by flag `name` (`-` is stdin), else none.
pub(crate) fn file_arg(args: &Args, name: &str) -> Result<Option<String>, Fail> {
    match args.value(name)? {
        None => Ok(None),
        Some("-") => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|err| Fail::failed(format!("stdin: {err}")))?;
            Ok(Some(text))
        }
        Some(path) => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|err| Fail::failed(format!("{path}: {err}"))),
    }
}

/// The review module's answer to a verdict at a head that is no longer the source head
/// (`HEAD_MOVED`, modules/review/src/checks.rs); another 409 (NOT_OPEN, ...) is not a moved head.
const HEAD_MOVED: &str = "the merge request moved on; review the new head";

/// A Conflict from a write that took the head `mr show` printed: the merge request moved on.
fn head_conflict(fail: Fail, id: &str) -> Fail {
    match fail {
        Fail::Failed {
            status: Some(409),
            message,
        } if message.contains(HEAD_MOVED) => Fail::Failed {
            status: Some(409),
            message: format!("{message} (`tracker mr show {id}` prints the current source head)"),
        },
        other => other,
    }
}

/// The open draft of `source` into `target`, when one exists.
fn open_draft(session: &Session, repository: &str, source: &str, target: &str) -> Result<Option<Value>, Fail> {
    Ok(list_all(session, repository, "draft")?
        .into_iter()
        .find(|item| text(item, "source_branch") == source && text(item, "target_branch") == target))
}

/// Takes over an open draft (the worker's auto-open, or one made earlier): its title and description, the
/// reviewers when any are given (none leaves the draft's own), and ready unless `draft`. `edit` is author
/// only; a refusal is passed through with the draft and its author as facts, before anything changes.
/// `draft` true leaves the request as it is (a draft stays one, a ready request is not made ready again).
pub(crate) fn adopt(
    session: &Session,
    found: &Value,
    title: &str,
    description: &str,
    reviewers: &[&str],
    draft: bool,
) -> Result<Value, Fail> {
    let id = text(found, "id");
    let edited = session.call(
        route("review.edit"),
        &[("id", &id)],
        Some(&json!({ "title": title, "description": description })),
    );
    let edited = match edited {
        Ok(edited) => edited,
        Err(Fail::Failed {
            status: Some(403),
            message,
        }) => {
            return Err(Fail::Failed {
                status: Some(403),
                message: format!(
                    "draft {id} by {}: review.edit refused: {message}",
                    text(found, "author_handle")
                ),
            })
        }
        Err(fail) => return Err(fail),
    };
    if !reviewers.is_empty() {
        session.call(
            route("review.setReviewers"),
            &[("id", &id)],
            Some(&json!({ "reviewers": reviewers })),
        )?;
    }
    if draft {
        return Ok(edited);
    }
    session.call(route("review.ready"), &[("id", &id)], Some(&json!({})))
}

/// What `open` opens: the branches (names or ids), the title and description, the reviewers and whether it stays a draft.
pub struct Open<'a> {
    pub source: &'a str,
    pub target: &'a str,
    pub title: &'a str,
    pub description: &'a str,
    pub reviewers: &'a [&'a str],
    pub draft: bool,
}

/// `tracker mr create`: opens a merge request, or adopts the open draft of the same source and target (the
/// first push of a branch opens one) so the create does not hit `OPEN_EXISTS`. A create that still
/// meets it (the auto-open landed in between) adopts once more.
pub fn create(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, runner: &dyn Runner) -> Result<(), Fail> {
    args.only(&[
        "repo",
        "project",
        "source",
        "target",
        "title",
        "description-file",
        "draft",
        "reviewer",
    ])?;
    args::no_words(rest)?;
    let source = args.require("source")?;
    let target = args.require("target")?;
    let title = args.require("title")?;
    let description = description(args)?.unwrap_or_default();
    let reviewers = args.values("reviewer");
    let draft = args.has("draft");
    let session = own_session(ctx)?;
    let repository = repository(args, &session)?;
    let wanted = Open {
        source,
        target,
        title,
        description: &description,
        reviewers: &reviewers,
        draft,
    };
    let (merge_request, adopted) = open(ctx, runner, &session, &repository, &wanted)?;
    let line = merge_request_line(&merge_request);
    let rendered = if adopted {
        format!("{line}  (adopted the open draft)")
    } else {
        line
    };
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "merge_request": merge_request, "adopted": adopted }),
    )
}

/// The body of `create`: the merge request and whether it adopted an open draft.
pub fn open(
    ctx: &Ctx,
    runner: &dyn Runner,
    session: &Session,
    repository: &str,
    wanted: &Open,
) -> Result<(Value, bool), Fail> {
    let Open {
        title,
        description,
        reviewers,
        draft,
        ..
    } = *wanted;
    let [source, target] = branch_ids(ctx, runner, repository, [wanted.source, wanted.target])?;
    let (source, target) = (source.as_str(), target.as_str());
    let adopt_found =
        |found: Value| -> Result<Value, Fail> { adopt(session, &found, title, description, reviewers, draft) };
    let opened = match open_draft(session, repository, source, target)? {
        Some(found) => (adopt_found(found)?, true),
        None => {
            let body = json!({
                "repository": repository, "source_branch": source, "target_branch": target, "title": title,
                "description": description, "draft": i64::from(draft), "labels": [], "reviewers": reviewers,
            });
            match session.call(route("review.create"), &[], Some(&body)) {
                Ok(created) => (created, false),
                // create's only Conflict is OPEN_EXISTS (`reviewapi::User::create`).
                Err(conflict @ Fail::Failed { status: Some(409), .. }) => {
                    match open_draft(session, repository, source, target)? {
                        Some(found) => (adopt_found(found)?, true),
                        None => return Err(conflict),
                    }
                }
                Err(fail) => return Err(fail),
            }
        }
    };
    Ok(opened)
}

/// `--source` and `--target` as branch ids: an id passes as given, a name is resolved with `lore branch info`
/// in the current directory, which must be a working copy of `repository` because names are per repository.
fn branch_ids(ctx: &Ctx, runner: &dyn Runner, repository: &str, branches: [&str; 2]) -> Result<[String; 2], Fail> {
    if branches.iter().all(|branch| is_lore_id(branch)) {
        return Ok(branches.map(str::to_string));
    }
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: lore::token(ctx)?,
    };
    let (code, status) = steps.capture(&["status"])?;
    if code != 0 {
        return Err(Fail::usage(format!(
            "branch names resolve only in a working copy of repository {repository}, and `lore status` exited {code} in the current directory: pass --source and --target as branch ids (32 lowercase hex)"
        )));
    }
    let copy = repository_line(&status);
    if copy.as_deref() != Some(repository) {
        let here = copy.map_or_else(
            || "no Lore working copy".to_string(),
            |copy| format!("a working copy of repository {copy}"),
        );
        return Err(Fail::usage(format!(
            "branch names resolve only in a working copy of repository {repository}, and the current directory is {here}: pass --source and --target as branch ids (32 lowercase hex)"
        )));
    }
    let [source, target] = branches;
    Ok([steps.id(source)?, steps.id(target)?])
}

/// `tracker mr ready <id>`: clears the draft flag.
pub fn ready(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    state_change(ctx, args, rest, out, "review.ready")
}

/// `tracker mr close <id>`.
pub fn close(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    state_change(ctx, args, rest, out, "review.close")
}

/// `tracker mr reopen <id>`.
pub fn reopen(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    state_change(ctx, args, rest, out, "review.reopen")
}

fn state_change(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, wire: &str) -> Result<(), Fail> {
    args.only(&[])?;
    let id = args::one_word(rest, "a merge request id")?;
    let session = own_session(ctx)?;
    let merge_request = session.call(route(wire), &[("id", id)], Some(&json!({})))?;
    emit(ctx, out, &merge_request_line(&merge_request), &merge_request)
}

/// `tracker mr edit <id>`: `--title` and/or `--description-file`; the one not given keeps its stored text.
pub fn edit(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["title", "description-file"])?;
    let id = args::one_word(rest, "a merge request id")?;
    let title = args.value("title")?;
    let description = description(args)?;
    if title.is_none() && description.is_none() {
        return Err(Fail::usage("nothing to edit: pass --title or --description-file"));
    }
    let session = own_session(ctx)?;
    let (title, description) = match (title, description) {
        (Some(title), Some(description)) => (title.to_string(), description),
        (title, description) => {
            let stored = &get(&session, id, "", 1)?["merge_request"];
            (
                title.map_or_else(|| text(stored, "title"), str::to_string),
                description.unwrap_or_else(|| text(stored, "description")),
            )
        }
    };
    let merge_request = session.call(
        route("review.edit"),
        &[("id", id)],
        Some(&json!({ "title": title, "description": description })),
    )?;
    emit(ctx, out, &merge_request_line(&merge_request), &merge_request)
}

/// `tracker mr reviewers <id> <handle>...`: replaces the whole reviewer list.
pub fn reviewers(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let (id, handles) = match rest {
        [id, handles @ ..] if !handles.is_empty() => (*id, handles),
        _ => {
            return Err(Fail::usage(
                "expected a merge request id and one or more reviewer handles",
            ))
        }
    };
    let session = own_session(ctx)?;
    let set = session.call(
        route("review.setReviewers"),
        &[("id", id)],
        Some(&json!({ "reviewers": handles })),
    )?;
    let names: Vec<String> = set
        .as_array()
        .into_iter()
        .flatten()
        .map(|reviewer| text(reviewer, "handle"))
        .collect();
    emit(
        ctx,
        out,
        &format!("reviewers  {}", names.join(", ")),
        &json!({ "id": id, "reviewers": set }),
    )
}

/// `tracker mr comment <id> [--file f [--line l [--side old|new]]] <body>`: a line comment is on the new
/// side unless `--side old`.
pub fn comment(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["file", "line", "side", "agent", "model"])?;
    let [id, body] = rest else {
        return Err(Fail::usage("expected a merge request id and the comment body"));
    };
    let (agent, model) = reviewer_identity(ctx, args)?;
    let file = args.value("file")?.unwrap_or_default();
    let line = args::int(args, "line")?.unwrap_or(0);
    if line != 0 && file.is_empty() {
        return Err(Fail::usage("`--line` needs `--file`"));
    }
    let side = match (line > 0, args.value("side")?) {
        (true, None) => "new",
        (true, Some(side @ ("old" | "new"))) => side,
        (true, Some(other)) => return Err(Fail::usage(format!("`--side {other}`: expected old or new"))),
        (false, None) => "",
        (false, Some(_)) => return Err(Fail::usage("`--side` needs a `--line` above 0")),
    };
    let session = own_session(ctx)?;
    let request = json!({ "body": body, "file": file, "line": line, "side": side, "revision": "", "thread_root": "", "model": model, "agent_type": agent });
    let written = session.call(route("review.comment"), &[("id", id)], Some(&request))?;
    emit(ctx, out, &format!("comment {}", text(&written, "id")), &written)
}

/// The agent type and model a review write is made as: `--agent` and `--model` (else `TRACKER_MODEL`) over the
/// ones the session's `review start` saved; empty when neither names them.
fn reviewer_identity(ctx: &Ctx, args: &Args) -> Result<(String, String), Fail> {
    let (saved_agent, saved_model) = crate::review_cmd::saved_identity(ctx)?;
    let agent = crate::step_submit::one_line(args, "agent")?.unwrap_or(saved_agent);
    let model = crate::review_cmd::model_line(ctx, args)?.unwrap_or(saved_model);
    Ok((agent, model))
}

/// `  (agent, model)` for a reviewer or comment that names them, else nothing.
pub(crate) fn identity_suffix(value: &Value) -> String {
    match (text(value, "agent_type"), text(value, "model")) {
        (agent, model) if agent.is_empty() && model.is_empty() => String::new(),
        (agent, model) if model.is_empty() => format!(" ({agent})"),
        (agent, model) if agent.is_empty() => format!(" ({model})"),
        (agent, model) => format!(" ({agent}, {model})"),
    }
}

/// `tracker mr resolve <id> <comment-id>`: resolves the thread that comment starts.
pub fn resolve(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let [id, comment_id] = rest else {
        return Err(Fail::usage("expected a merge request id and a comment id"));
    };
    let session = own_session(ctx)?;
    session.call(
        route("review.resolve"),
        &[("id", id)],
        Some(&json!({ "comment_id": comment_id })),
    )?;
    emit(
        ctx,
        out,
        &format!("resolved {comment_id}"),
        &json!({ "id": id, "comment_id": comment_id, "resolved": true }),
    )
}

/// `tracker mr approve <id> --head <h> [body]`.
pub fn approve(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    let (id, body) = match rest {
        [id] => (*id, ""),
        [id, body] => (*id, *body),
        _ => return Err(Fail::usage("expected a merge request id and an optional body")),
    };
    verdict(ctx, args, id, "approve", body, out)
}

/// `tracker mr request-changes <id> --head <h> <body>`.
pub fn request_changes(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    let [id, body] = rest else {
        return Err(Fail::usage(
            "expected a merge request id and the body saying what to change",
        ));
    };
    verdict(ctx, args, id, "request_changes", body, out)
}

/// A verdict at the source head `mr show` printed (decision 5): a head that moved on is a Conflict and
/// records nothing.
fn verdict(ctx: &Ctx, args: &Args, id: &str, verdict: &str, body: &str, out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["head", "agent", "model"])?;
    let head = args.require("head")?;
    let (agent, model) = reviewer_identity(ctx, args)?;
    give_verdict(ctx, id, verdict, body, head, (&agent, &model), out)
}

/// True for the Conflict `give_verdict` answers when the source head moved on.
pub(crate) fn head_moved(fail: &Fail) -> bool {
    matches!(fail, Fail::Failed { status: Some(409), message } if message.contains(HEAD_MOVED))
}

/// The verdict (`approve` or `request_changes`) at `head`; `review pass|reject` calls it with the head its
/// session saved.
pub(crate) fn give_verdict(
    ctx: &Ctx,
    id: &str,
    verdict: &str,
    body: &str,
    head: &str,
    (agent, model): (&str, &str),
    out: &mut dyn Write,
) -> Result<(), Fail> {
    let session = own_session(ctx)?;
    let request = json!({ "verdict": verdict, "body": body, "head": head, "model": model, "agent_type": agent });
    let reviewer = session
        .call(route("review.review"), &[("id", id)], Some(&request))
        .map_err(|fail| head_conflict(fail, id))?;
    let rendered = format!(
        "{}  {}  at {}  round {}",
        text(&reviewer, "handle"),
        text(&reviewer, "state"),
        text(&reviewer, "reviewed_head"),
        reviewer["rounds"].as_i64().unwrap_or(0)
    );
    emit(ctx, out, &rendered, &json!({ "id": id, "reviewer": reviewer }))
}

/// `tracker mr merge <id> [--override <reason>]`: merges when review's gate allows it (`merge_allowed`, with
/// `merge_blockers` printed when not). `--override` records the author's override at the shown source head only
/// when the first read says the gate blocks; an already-passing gate is merged without it. The merge runs in the current directory's Lore working copy, which is left on the target; review
/// marks the merge request merged when the push arrives, and this command does not wait for that. The merge
/// revision's message is [`merge_message`] of the source branch's name, the merge request's title and description
/// and the `--task`, `--agent` and `--model` trailers: `--task` and `--agent` required (a missing one is a usage
/// error before any request), `--model` else the model of the caller's own claim on the task, validated and trimmed
/// as `tracker lore` does (one non-empty line; a task key the tracker does not know is refused before anything runs).
/// The trailers are always written, so they stay the message's last paragraph and a description that ends in
/// trailer-like lines is never read as the revision's trailers.
pub fn merge(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, runner: &dyn Runner) -> Result<(), Fail> {
    args.only(&["override", "task", "agent", "model"])?;
    let id = args::one_word(rest, "a merge request id")?;
    let reason = args.value("override")?;
    let (task, agent, model) = match lore::signing_flags(args)? {
        (Some(task), Some(agent), model) => (task, agent, model),
        _ => return Err(Fail::usage("`mr merge` needs --task <item> and --agent <type> (and --model <m>, else your claim's): they sign the merge revision")),
    };
    let session = own_session(ctx)?;
    lore::known_task(&session, task)?;
    let model = match model {
        Some(model) => model.to_string(),
        None => lore::claim_model(&session, task)?,
    };
    let view = allowed(&session, id, get(&session, id, "", 1)?, reason)?;
    let merged = merge_view(
        ctx,
        runner,
        &view,
        &Signature {
            task,
            agent,
            model: &model,
        },
    )
    .map_err(MergeStop::into_fail)?;
    let rendered = format!(
        "merged {} into {} at {} and pushed; review marks !{} merged when the push arrives",
        merged.source,
        merged.target,
        merged.revision,
        view["merge_request"]["number"].as_i64().unwrap_or(0)
    );
    emit(
        ctx,
        out,
        &rendered,
        &json!({ "id": id, "source": merged.source, "target": merged.target, "source_head": merged.head, "merged": merged.revision }),
    )
}

/// The `review.get` view of request `id` once it may merge: with `reason`, a blocked view is overridden at the head
/// it shows and read again; a view still blocked is refused with its blockers.
pub(crate) fn allowed(session: &Session, id: &str, mut view: Value, reason: Option<&str>) -> Result<Value, Fail> {
    let blocked = !view["merge_allowed"].as_bool().unwrap_or(false);
    if let (Some(reason), true) = (reason, blocked) {
        let head = text(&view["merge_request"], "source_head");
        let request = json!({ "head": head, "reason": reason });
        session
            .call(route("review.overrideReview"), &[("id", id)], Some(&request))
            .map_err(|fail| head_conflict(fail, id))?;
        view = get(session, id, "", 1)?;
    }
    if !view["merge_allowed"].as_bool().unwrap_or(false) {
        let blockers: Vec<&str> = view["merge_blockers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        return Err(Fail::failed(format!("merge not allowed: {}", blockers.join("; "))));
    }
    Ok(view)
}

/// A merge committed on the target and pushed.
pub(crate) struct Merged {
    pub(crate) source: String,
    pub(crate) target: String,
    pub(crate) head: String,
    /// The target's Latest after the merge: the merge revision.
    pub(crate) revision: String,
    pub(crate) message: String,
}

/// Why [`merge_view`] stopped.
pub(crate) enum MergeStop {
    Failed(Fail),
    /// The merge left the target at `before`.
    Conflict {
        target: String,
        before: String,
    },
    /// `lore push` exited `code` after the merge was committed.
    Push {
        code: i32,
    },
}

impl From<Fail> for MergeStop {
    fn from(fail: Fail) -> Self {
        MergeStop::Failed(fail)
    }
}

impl MergeStop {
    /// The failure `mr merge` reports.
    pub(crate) fn into_fail(self) -> Fail {
        match self {
            MergeStop::Failed(fail) => fail,
            MergeStop::Conflict { target, before } => Fail::failed(format!(
                "merge has conflicts: resolve, commit, then tracker lore -- push ({target} is still at {before})"
            )),
            MergeStop::Push { code } => stopped(&["push"], code),
        }
    }
}

/// Merges the source of the allowed request `view` into its target in the working copy, signed with `signature`, and pushes.
pub(crate) fn merge_view(
    ctx: &Ctx,
    runner: &dyn Runner,
    view: &Value,
    signature: &Signature,
) -> Result<Merged, MergeStop> {
    let merge_request = &view["merge_request"];
    let (source, target, head) = (
        text(merge_request, "source_branch"),
        text(merge_request, "target_branch"),
        text(merge_request, "source_head"),
    );
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: lore::token(ctx)?,
    };
    let (local, source_name) = steps.info(&source)?;
    if local != head {
        return Err(Fail::failed(format!(
            "local source has unreviewed revisions: {source} is at {local}, the reviewed head is {head}"
        ))
        .into());
    }
    steps.run(&["branch", "switch", &target])?;
    let before = steps.latest(&target)?;
    let message = merge_message(
        source_name.as_deref().unwrap_or(&source),
        &text(merge_request, "title"),
        &text(merge_request, "description"),
        signature,
    );
    steps.run(&["branch", "merge", "start", &source, "--message", &message])?;
    let after = steps.latest(&target)?;
    if after == before {
        return Err(MergeStop::Conflict { target, before });
    }
    match steps.run_code(&["push"])? {
        0 => Ok(Merged {
            source,
            target,
            head,
            revision: after,
            message,
        }),
        code => Err(MergeStop::Push { code }),
    }
}

/// The id of branch `name` in the Lore working copy of the current directory; none when it has no such branch.
pub fn branch_id(ctx: &Ctx, runner: &dyn Runner, name: &str) -> Result<Option<String>, Fail> {
    LoreSteps {
        runner,
        program: lore::program(ctx),
        token: lore::token(ctx)?,
    }
    .find(name)
}

/// The repository id of the `Repository <id>` line `lore status` prints first, its colour codes removed.
fn repository_line(output: &str) -> Option<String> {
    output
        .lines()
        .map(without_escapes)
        .find_map(|line| {
            line.trim()
                .strip_prefix("Repository ")
                .map(|value| value.trim().to_string())
        })
        .filter(|value| is_lore_id(value))
}

/// The trailers the merging agent signs the merge revision with.
pub(crate) struct Signature<'a> {
    pub(crate) task: &'a str,
    pub(crate) agent: &'a str,
    pub(crate) model: &'a str,
}

/// The merge revision's message for merging branch `source`: the subject "Merge <source>: <title>" (the whole
/// title, its whitespace runs folded to one space; a blank title gives "Merge <source>"), then a blank line and
/// the description as written, trimmed, when it is not blank, then a blank line and the `Task:`, `Agent:` and
/// `Model:` trailers (their values as [`lore::signing_flags`] gives them, already trimmed). The trailers are always
/// the last paragraph, which is the one the server reads trailers from (modules/tracker/src/trailers.rs
/// `trailers_of`). The message goes to Lore as one argument, with no shell between, and Lore keeps it whole as
/// the revision's message.
fn merge_message(source: &str, title: &str, description: &str, signature: &Signature) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut message = if title.is_empty() {
        format!("Merge {source}")
    } else {
        format!("Merge {source}: {title}")
    };
    let description = description.replace("\r\n", "\n");
    let description = description.trim();
    if !description.is_empty() {
        message.push_str("\n\n");
        message.push_str(description);
    }
    message.push_str(&format!(
        "\n\nTask: {}\nAgent: {}\nModel: {}",
        signature.task, signature.agent, signature.model
    ));
    message
}

#[cfg(test)]
#[path = "mr_tests.rs"]
mod mr_tests;
