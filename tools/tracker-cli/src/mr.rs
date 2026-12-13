//! Merge requests: `mr list`, `mr show`, `mr rules` and `mr set-rules` over the `review.*` ops. A
//! repository is `--repo <id>`, else the repository the selected project links (`tracker.get`).

use serde_json::{json, Value};

use std::io::Write;

use crate::args::{self, Args};
use crate::http::Session;
use crate::projects;
use crate::routes::route;
use crate::{emit, Ctx, Fail};

/// Comments asked per `review.get` page (`reviewapi::MAX_PAGE_LIMIT`).
const PAGE_LIMIT: i64 = 100;

/// `--repo`, else the selected project's linked repository; a project with no link is a usage error.
pub fn repository(args: &Args, session: &Session) -> Result<String, Fail> {
    if let Some(repo) = args.value("repo")? {
        if args.value("project")?.is_some() {
            return Err(Fail::usage("--repo and --project name the repository twice: pass one of them"));
        }
        return Ok(repo.to_string());
    }
    let key = projects::key(args, session)?;
    let project = projects::call(session, &key, route("tracker.get"), &json!({}))?;
    match project["repository"].as_str().unwrap_or_default() {
        "" => Err(Fail::usage(format!("project {key} links no repository: pass --repo <id>"))),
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
        other => Err(Fail::usage(format!("`--state {other}`: expected open, draft, merged, closed or all"))),
    }
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

/// `open`, or `draft` for an open draft, else the stored state.
fn shown_state(merge_request: &Value) -> String {
    let state = text(merge_request, "state");
    if state == "open" && merge_request["draft"].as_i64().unwrap_or(0) != 0 { "draft".into() } else { state }
}

fn get(session: &Session, id: &str, cursor: &str, limit: i64) -> Result<Value, Fail> {
    session.call(route("review.get"), &[("id", id)], Some(&json!({ "cursor": cursor, "limit": limit })))
}

/// `tracker mr list`: every page of `review.list`, each open merge request with its approvals at the
/// current head (one `review.get` each).
pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["repo", "project", "state"])?;
    args::no_words(rest)?;
    let state = list_state(args)?;
    let session = Session::open(ctx)?;
    let repository = repository(args, &session)?;
    let mut items = Vec::new();
    let mut cursor = String::new();
    loop {
        let body = json!({ "repository": repository, "state": state, "author_id": "", "reviewer_id": "", "cursor": cursor, "limit": PAGE_LIMIT });
        let page = session.call(route("review.list"), &[], Some(&body))?;
        items.extend(page["items"].as_array().cloned().unwrap_or_default());
        let next = text(&page, "next_cursor");
        if next.is_empty() || next == cursor {
            break;
        }
        cursor = next;
    }
    let mut lines = Vec::new();
    let mut listed = Vec::new();
    for mut item in items {
        let approvals = if text(&item, "state") == "open" {
            Some(get(&session, &text(&item, "id"), "", 1)?["approvals"].as_i64().unwrap_or(0))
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
    let rendered = if lines.is_empty() { "no merge requests".to_string() } else { lines.join("\n") };
    emit(ctx, out, &rendered, &json!({ "repository": repository, "items": listed }))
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
    let open_threads =
        comments.iter().filter(|comment| text(comment, "thread_root").is_empty() && comment["resolved"].as_i64().unwrap_or(0) == 0).count();
    view["comments"] = Value::from(comments);
    view["next_cursor"] = Value::from("");
    view["open_threads"] = Value::from(open_threads);

    let merge_request = &view["merge_request"];
    let mut lines = vec![
        format!("!{}  {}", merge_request["number"].as_i64().unwrap_or(0), text(merge_request, "title")),
        format!("id  {}", text(merge_request, "id")),
        format!("branches  {} -> {}", text(merge_request, "source_branch"), text(merge_request, "target_branch")),
        format!("state  {}", shown_state(merge_request)),
        format!("source head  {}", text(merge_request, "source_head")),
        format!("approvals  {} at the current head", view["approvals"].as_i64().unwrap_or(0)),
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
                "  {}  {}  round {}  {at}",
                text(reviewer, "handle"),
                text(reviewer, "state"),
                reviewer["rounds"].as_i64().unwrap_or(0)
            ));
        }
    }
    lines.push(format!("open threads  {open_threads}"));
    lines.push(format!("merge allowed  {}", if view["merge_allowed"].as_bool().unwrap_or(false) { "yes" } else { "no" }));
    for blocker in view["merge_blockers"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        lines.push(format!("  blocker: {blocker}"));
    }
    if !text(&view, "override_head").is_empty() {
        lines.push(format!("override  at {}: {}", text(&view, "override_head"), text(&view, "override_reason")));
    }
    emit(ctx, out, &lines.join("\n"), &view)
}

fn rules_text(repository: &str, rules: &Value) -> String {
    let on = |name: &str| if rules[name].as_bool().unwrap_or(false) { "on" } else { "off" };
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
    emit(ctx, out, &rules_text(&repository, &rules), &json!({ "repository": repository, "rules": rules }))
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
        return Err(Fail::usage("nothing to set: pass --review, --round-limit, --approvals or --override"));
    }
    let session = Session::open(ctx)?;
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
    let written = session.call(route("review.setRules"), &[("id", &repository)], Some(&json!({ "rules": rules, "revision": revision })))?;
    emit(ctx, out, &rules_text(&repository, &written), &json!({ "repository": repository, "rules": written }))
}

#[cfg(test)]
#[path = "mr_tests.rs"]
mod mr_tests;
