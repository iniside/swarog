//! Merge requests over the `review.*` ops: the reads `mr list`, `mr show` and `mr rules`, and the writes
//! `mr set-rules`, `set-checks`, `set-approvals`, `create`, `ready`, `edit`, `reviewers`, `comment`, `resolve`, `approve`,
//! `request-changes`, `close`, `reopen` and `merge`; every write refuses a profile whose key
//! was inherited. `merge` checks review's gate, then merges and pushes through the Lore CLI. A repository is `--repo <id>`, else the repository the selected project links (`tracker.get`).

use serde_json::{json, Value};

use std::io::{Read, Write};
use std::path::Path;

use crate::args::{self, Args};
use crate::config::require_own_key;
use crate::http::Session;
use crate::lore::{self, Runner};
use crate::lore_steps::{is_lore_id, without_escapes, LoreSteps};
use crate::output;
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

/// Whether the merge request of a `review.get` view has its source branch deleted; a server that does not know
/// answers no field, and then it is not.
pub(crate) fn source_deleted(view: &Value) -> bool {
    !text(&view["merge_request"], "source_deleted_at").is_empty()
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
        let row = output::shown(&item);
        lines.push(format!(
            "{}  !{}  {} -> {}  {}  approvals {}",
            text(&row, "id"),
            row["number"].as_i64().unwrap_or(0),
            text(&row, "source_branch"),
            text(&row, "target_branch"),
            shown_state(&row),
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

    let printed = output::shown(&view);
    let merge_request = &printed["merge_request"];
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
            printed["approvals"].as_i64().unwrap_or(0)
        ),
    ];
    if source_deleted(&printed) {
        let name = text(merge_request, "source_branch_name");
        let name = if name.is_empty() {
            String::new()
        } else {
            format!("  {name}")
        };
        // After the branches line.
        lines.insert(
            3,
            format!(
                "source branch  deleted {}{name}",
                text(merge_request, "source_deleted_at")
            ),
        );
    }
    let reviewers = printed["reviewers"].as_array().cloned().unwrap_or_default();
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
    for blocker in printed["merge_blockers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        lines.push(format!("  blocker: {blocker}"));
    }
    lines.extend(mr_checks::show_lines(&printed));
    if !text(&printed, "override_head").is_empty() {
        lines.push(format!(
            "override  at {}: {}",
            text(&printed, "override_head"),
            text(&printed, "override_reason")
        ));
    }
    emit(ctx, out, &lines.join("\n"), &view)
}

fn rules_text(repository: &str, rules: &Value) -> String {
    let rules = &output::shown(rules);
    let on = |name: &str| {
        if rules[name].as_bool().unwrap_or(false) {
            "on"
        } else {
            "off"
        }
    };
    let mut rendered = format!(
        "repository  {repository}\nreview  {}\nround limit  {}\napprovals  {}\noverride  {}\nrevision  {}",
        on("review_required"),
        rules["round_limit"].as_i64().unwrap_or(0),
        rules["approvals_required"].as_i64().unwrap_or(0),
        on("override_allowed"),
        rules["revision"].as_i64().unwrap_or(0)
    );
    for line in mr_approvals::rules_lines(rules) {
        rendered.push('\n');
        rendered.push_str(&line);
    }
    for line in mr_owners::rules_lines(rules) {
        rendered.push('\n');
        rendered.push_str(&line);
    }
    if let Some(line) = mr_checks::rules_line(rules) {
        rendered.push('\n');
        rendered.push_str(&line);
    }
    let cleanup = &rules["branch_cleanup"];
    if cleanup.is_object() {
        rendered.push_str(&format!(
            "\ndelete merged branches  {}",
            if cleanup["enabled"].as_bool().unwrap_or(false) {
                "on"
            } else {
                "off"
            }
        ));
    }
    rendered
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
    let merge_request = &output::shown(merge_request);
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
                    output::line(&text(found, "author_handle"))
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
    let (merge_request, adopted) = open(ctx, runner, None, &session, &repository, &wanted)?;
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
    dir: Option<&Path>,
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
    let names = [wanted.source, wanted.target];
    let [source, target] = branch_ids(
        ctx,
        runner,
        dir,
        repository,
        names,
        "pass --source and --target as branch ids",
    )?;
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

/// Branches as branch ids: an id passes as given, a name is resolved with `lore branch info`
/// in `dir` (none: the current directory), which must be a working copy of `repository` because names are per repository.
/// `instead` is what to do where names do not resolve.
fn branch_ids<const N: usize>(
    ctx: &Ctx,
    runner: &dyn Runner,
    dir: Option<&Path>,
    repository: &str,
    branches: [&str; N],
    instead: &str,
) -> Result<[String; N], Fail> {
    if branches.iter().all(|branch| is_lore_id(branch)) {
        return Ok(branches.map(str::to_string));
    }
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: Some(lore::token(ctx)?),
        dir: dir.map(Path::to_path_buf),
    };
    let here = dir.map_or_else(|| "the current directory".to_string(), |dir| dir.display().to_string());
    let (code, status) = steps.capture(&["status"])?;
    if code != 0 {
        return Err(Fail::usage(format!(
            "branch names resolve only in a working copy of repository {repository}, and `lore status` exited {code} in {here}: {instead} (32 lowercase hex)"
        )));
    }
    let copy = repository_line(&status);
    if copy.as_deref() != Some(repository) {
        let what = copy.map_or_else(
            || "no Lore working copy".to_string(),
            |copy| format!("a working copy of repository {copy}"),
        );
        return Err(Fail::usage(format!(
            "branch names resolve only in a working copy of repository {repository}, and {here} is {what}: {instead} (32 lowercase hex)"
        )));
    }
    let mut ids = branches.map(str::to_string);
    for id in &mut ids {
        *id = steps.id(id)?;
    }
    Ok(ids)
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
        .map(|reviewer| output::line(&text(reviewer, "handle")))
        .collect();
    emit(
        ctx,
        out,
        &format!("reviewers  {}", names.join(", ")),
        &json!({ "id": id, "reviewers": set }),
    )
}

/// `tracker mr comment <id> [--draft] [--file f [--line l [--side old|new]]] <body>`: a line comment is on the
/// new side unless `--side old`; with `--draft` it is saved unsent.
pub fn comment(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["file", "line", "side", "agent", "model", "draft"])?;
    let [id, body] = rest else {
        return Err(Fail::usage("expected a merge request id and the comment body"));
    };
    let draft = args.has("draft");
    if draft && (args.value("agent")?.is_some() || args.value("model")?.is_some()) {
        return Err(Fail::usage(
            "`--agent` and `--model` do not apply to `--draft`: the review that sends it declares them",
        ));
    }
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
    if draft {
        let session = own_session(ctx)?;
        let request = json!({ "draft_id": "", "body": body, "file": file, "line": line, "side": side, "revision": "", "thread_root": "" });
        let saved = session.call(route("review.saveDraft"), &[("id", id)], Some(&request))?;
        let rendered = format!("draft {}  (unsent: only you see it)", text(&saved, "id"));
        return emit(ctx, out, &rendered, &saved);
    }
    let (agent, model) = reviewer_identity(ctx, args)?;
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

/// `tracker mr approve <id> --head <h> [--with-drafts] [body]`.
pub fn approve(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    let (id, body) = match rest {
        [id] => (*id, ""),
        [id, body] => (*id, *body),
        _ => return Err(Fail::usage("expected a merge request id and an optional body")),
    };
    verdict(ctx, args, id, "approve", body, out)
}

/// `tracker mr request-changes <id> --head <h> [--with-drafts] <body>`.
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
    args.only(&["head", "agent", "model", "with-drafts"])?;
    let head = args.require("head")?;
    let (agent, model) = reviewer_identity(ctx, args)?;
    let with_drafts = args.has("with-drafts");
    give_verdict(ctx, id, verdict, body, head, (&agent, &model), with_drafts, out)
}

/// The `review.review` verdict that sends drafts and a body and gives no verdict.
const COMMENT: &str = "comment";

/// True for the Conflict `give_verdict` answers when the source head moved on.
pub(crate) fn head_moved(fail: &Fail) -> bool {
    matches!(fail, Fail::Failed { status: Some(409), message } if message.contains(HEAD_MOVED))
}

/// The review `verdict` at `head`; `review pass|reject` calls it with the head its session saved.
/// `with_drafts` sends the caller's drafts, read just before; without it the drafts left unsent are counted
/// once the verdict is recorded, and a failed count changes nothing but a note.
#[allow(clippy::too_many_arguments)]
pub(crate) fn give_verdict(
    ctx: &Ctx,
    id: &str,
    verdict: &str,
    body: &str,
    head: &str,
    (agent, model): (&str, &str),
    with_drafts: bool,
    out: &mut dyn Write,
) -> Result<(), Fail> {
    let session = own_session(ctx)?;
    let mut request = json!({ "verdict": verdict, "body": body, "head": head, "model": model, "agent_type": agent });
    let mut sent = None;
    if with_drafts {
        let ids = mr_drafts::ids_to_send(&session, id)?;
        sent = Some(ids.len());
        request["draft_ids"] = Value::from(ids);
    }
    let reviewer = session
        .call(route("review.review"), &[("id", id)], Some(&request))
        .map_err(|fail| mr_drafts::drafts_conflict(head_conflict(fail, id)))?;
    let row = output::shown(&reviewer);
    let mut lines = Vec::new();
    let mut answer = json!({ "id": id, "reviewer": reviewer });
    if verdict != COMMENT {
        lines.push(format!(
            "{}  {}  at {}  round {}",
            text(&row, "handle"),
            text(&row, "state"),
            text(&row, "reviewed_head"),
            row["rounds"].as_i64().unwrap_or(0)
        ));
    }
    match sent {
        Some(count) => {
            lines.push(format!("sent {count} draft comment(s)"));
            answer["sent_drafts"] = Value::from(count);
        }
        None => match mr_drafts::unsent(&session, id) {
            Ok(count) => {
                if count > 0 {
                    lines.push(format!(
                        "{count} draft comment(s) stay unsent: `tracker mr drafts {id}` lists them, `tracker mr send-drafts {id}` sends them"
                    ));
                }
                answer["unsent_drafts"] = Value::from(count);
            }
            Err(why) => {
                let note = format!("could not read your unsent drafts: {why}");
                lines.push(format!("note: {}", output::line(&note)));
                answer["drafts_note"] = Value::from(note);
            }
        },
    }
    emit(ctx, out, &lines.join("\n"), &answer)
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

#[path = "mr_drafts.rs"]
mod mr_drafts;
pub use mr_drafts::{drafts, send_drafts};

#[path = "mr_approvals.rs"]
mod mr_approvals;
pub use mr_approvals::set_approvals;

#[path = "mr_owners.rs"]
mod mr_owners;
pub use mr_owners::set_owners;

#[path = "mr_checks.rs"]
mod mr_checks;
pub use mr_checks::set_checks;
pub(crate) use mr_checks::{advice as checks_advice, blocking as blocking_checks};

#[path = "mr_merge.rs"]
mod mr_merge;
pub use mr_merge::merge;
pub(crate) use mr_merge::{allowed, merge_view, override_refused, MergeStop, Merged, Signature};

#[cfg(test)]
#[path = "mr_drafts_tests.rs"]
mod mr_drafts_tests;
#[cfg(test)]
#[path = "mr_fixtures.rs"]
mod mr_fixtures;
#[cfg(test)]
#[path = "mr_merge_tests.rs"]
mod mr_merge_tests;
#[cfg(test)]
#[path = "mr_tests.rs"]
mod mr_tests;
