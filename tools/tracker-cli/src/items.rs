//! `tracker create|show|list|comment|decide|decisions|state|set-fields|link|unlink`: the item ops of
//! the caller's profile.
//!
//! A write names the user it acts for (`on_behalf_of`: `--on-behalf-of`, else
//! `TRACKER_ON_BEHALF_OF`, else the profile's, else not sent) and the model (`--model`, else
//! `TRACKER_MODEL`). `create` links the new item to the session's claim: `--claim <key>` (or
//! `TRACKER_CLAIM`) names one, `--no-claim` sends none, else the session claim file's one live
//! claim; no key, no claim or several mean no link and no error. A `--claim` key whose token no
//! claim file of the profile holds is a usage error; a `TRACKER_CLAIM` one sends no token.

use std::io::{Read, Write};

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::auth::now_secs;
use crate::claims::{self, summary};
use crate::http::Session;
use crate::milestones;
use crate::output;
use crate::routes::route;
use crate::{emit, projects, Ctx, Fail};

const IN_PROGRESS: &str = "in-progress";

pub(crate) fn on_behalf_of(ctx: &Ctx, args: &Args, session: &Session) -> Result<String, Fail> {
    let named = match args.value("on-behalf-of")? {
        Some(user) => Some(user.to_string()),
        None => ctx.env.get("TRACKER_ON_BEHALF_OF").map(str::to_string),
    };
    Ok(named
        .or_else(|| session.profile().on_behalf_of.clone())
        .unwrap_or_default())
}

pub(crate) fn model(ctx: &Ctx, args: &Args) -> Result<String, Fail> {
    let named = match args.value("model")? {
        Some(model) => Some(model),
        None => ctx.env.get("TRACKER_MODEL"),
    };
    Ok(named.unwrap_or_default().to_string())
}

/// `--body`, else the file of `--body-file` (`-` is stdin).
pub(crate) fn body(args: &Args) -> Result<Option<String>, Fail> {
    match (args.value("body")?, args.value("body-file")?) {
        (Some(_), Some(_)) => Err(Fail::usage("give --body or --body-file, not both")),
        (Some(text), None) => Ok(Some(text.to_string())),
        (None, Some("-")) => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|err| Fail::failed(format!("stdin: {err}")))?;
            Ok(Some(text))
        }
        (None, Some(path)) => std::fs::read_to_string(path)
            .map(Some)
            .map_err(|err| Fail::failed(format!("{path}: {err}"))),
        (None, None) => Ok(None),
    }
}

pub(crate) fn text_of(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

/// The claim token `create` sends.
fn claim_token(ctx: &Ctx, args: &Args, session: &Session) -> Result<String, Fail> {
    if args.has("no-claim") {
        if args.value("claim")?.is_some() {
            return Err(Fail::usage("give --claim or --no-claim, not both"));
        }
        return Ok(String::new());
    }
    let flag = args.value("claim")?.is_some();
    if flag || ctx.env.get("TRACKER_CLAIM").is_some() {
        let current = claims::current(ctx, args, session.store(), session.name())?;
        return match current.token {
            Some(token) => Ok(token),
            None if flag => Err(Fail::usage(format!(
                "--claim {}: no claim file of profile `{}` holds its token",
                current.key,
                session.name()
            ))),
            None => Ok(String::new()),
        };
    }
    let Some(key) = ctx.session_key() else {
        return Ok(String::new());
    };
    let path = session.store().claim_path(session.name(), &key.stem());
    let now = now_secs();
    let live: Vec<claims::Held> = claims::load(&path)?
        .claims
        .into_iter()
        .filter(|held| held.expires_at > now)
        .collect();
    Ok(match live.as_slice() {
        [one] => one.token.clone(),
        _ => String::new(),
    })
}

/// Whether `value` is a uuid, the shape an area id has.
pub(crate) fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(n, b)| {
            if matches!(n, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// `--area` as the id the item ops take: empty stays empty, a uuid is passed through, any other value is the
/// exact (case-sensitive) name of a live area of `project`; an unknown name is a usage error listing the live areas.
fn area_id(session: &Session, project: &str, area: &str) -> Result<String, Fail> {
    if area.is_empty() || is_uuid(area) {
        return Ok(area.to_string());
    }
    let answer = projects::call(session, project, route("tracker.areas"), &json!({}))?;
    let live: Vec<&Value> = answer["areas"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|a| a["archived"] != true)
        .collect();
    if let Some(found) = live.iter().find(|a| a["name"].as_str() == Some(area)) {
        return Ok(text_of(found, "id"));
    }
    let names: Vec<String> = live
        .iter()
        .filter_map(|a| a["name"].as_str())
        .map(output::line)
        .collect();
    let known = if names.is_empty() {
        "none".to_string()
    } else {
        names.join(", ")
    };
    Err(Fail::usage(format!(
        "--area {area}: no live area of {project} has that name (live areas: {known})"
    )))
}

pub fn create(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "project",
        "type",
        "priority",
        "flag",
        "area",
        "milestone",
        "owner",
        "delegate",
        "distinct-because",
        "body",
        "body-file",
        "claim",
        "no-claim",
        "on-behalf-of",
        "model",
    ])?;
    let title = args::one_word(rest, "the item's title")?;
    let item_type = args.require("type")?;
    let text = body(args)?.unwrap_or_default();
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let area = area_id(&session, &project, args.value("area")?.unwrap_or_default())?;
    let milestone = args
        .value("milestone")?
        .map(|given| milestones::resolve_open(&session, &project, given))
        .transpose()?;
    let request = json!({
        "title": title,
        "body": text,
        "item_type": item_type,
        "priority": args.value("priority")?.unwrap_or_default(),
        "flags": args.values("flag"),
        "area": area,
        "owner": args.value("owner")?.unwrap_or_default(),
        "delegate": args.value("delegate")?.unwrap_or_default(),
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
        "distinct_because": args.value("distinct-because")?.unwrap_or_default(),
        "claim_token": claim_token(ctx, args, &session)?,
        "milestone": milestone.as_ref().map(|(id, _)| id),
    });
    let answer = projects::call(&session, &project, route("tracker.createItem"), &request)?;
    if answer["created"].is_null() {
        let mut lines = vec![format!(
            "nothing created: {project} has open items that may duplicate it (retry with --distinct-because <why>):"
        )];
        for candidate in answer["candidates"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let candidate = &output::shown(candidate);
            let score = candidate["score"].as_f64().unwrap_or_default();
            lines.push(format!(
                "  {}  {}  {}  ({score:.2})",
                text_of(candidate, "key"),
                text_of(candidate, "state"),
                text_of(candidate, "title")
            ));
        }
        return Err(Fail::Duplicates {
            text: lines.join("\n"),
            json: answer,
        });
    }
    let item = &output::shown(&answer["created"]);
    let key = text_of(item, "key");
    let mut line = format!("created {key}  {}", text_of(item, "title"));
    if let Some((id, row)) = &milestone {
        // A server older than the field ignores it and creates the item on no milestone.
        if milestone_id(item) != *id {
            return Err(Fail::failed(format!(
                "created {key}, but the server did not put it on milestone {}; finish with: \
                 tracker --profile {} set-fields {key} --current --milestone {id}",
                output::line(&row.title),
                session.name()
            )));
        }
        line.push_str(&format!("  [{}]", milestone_label(item, id)));
    }
    emit(ctx, out, &line, &answer)
}

fn render(detail: &Value) -> String {
    let detail = &output::shown(detail);
    let item = &detail["item"];
    let mut lines = vec![summary(item)];
    for (label, name) in [
        ("type", "item_type"),
        ("owner", "owner"),
        ("delegate", "delegate"),
        ("area", "area"),
    ] {
        if !text_of(item, name).is_empty() {
            lines.push(format!("{label}: {}", text_of(item, name)));
        }
    }
    lines.push(format!("version: {}", item["version"]));
    if !text_of(item, "body").is_empty() {
        lines.push(String::new());
        lines.push(text_of(item, "body"));
    }
    for link in detail["links"].as_array().map(Vec::as_slice).unwrap_or_default() {
        lines.push(format!("link: {}", link));
    }
    for comment in detail["comments"].as_array().map(Vec::as_slice).unwrap_or_default() {
        lines.push(format!("comment: {}", text_of(comment, "body")));
    }
    lines.join("\n")
}

pub fn show(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[])?;
    let key = args::one_word(rest, "an item key")?;
    let session = Session::open(ctx)?;
    let answer = session.call(route("tracker.getItem"), &[("key", key)], Some(&json!({})))?;
    emit(ctx, out, &render(&answer), &answer)
}

pub fn list(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "query", "fields", "cursor", "limit"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let fields: Vec<&str> = args
        .value("fields")?
        .map(|fields| fields.split(',').filter(|f| !f.is_empty()).collect())
        .unwrap_or_default();
    let mut again = String::from("tracker list");
    for name in ["project", "query", "fields", "limit"] {
        if let Some(value) = args.value(name)? {
            again.push_str(&format!(" --{name} {}", shell_word(value)));
        }
    }
    let request = json!({
        "query": args.value("query")?.unwrap_or_default(),
        "fields": fields,
        "cursor": args.value("cursor")?.unwrap_or_default(),
        "limit": args::int(args, "limit")?.unwrap_or(0),
    });
    let answer = projects::call(&session, &project, route("tracker.listItems"), &request)?;
    let mut lines: Vec<String> = claims::items(&answer).iter().map(summary).collect();
    if lines.is_empty() {
        lines.push(format!("no items in {project}"));
    }
    if let Some(next) = answer["next"].as_str().filter(|next| !next.is_empty()) {
        lines.push(format!("more: {again} --cursor {}", shell_word(&output::line(next))));
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// `value` as one POSIX shell word: as it is when it needs no quoting, else single-quoted.
pub(crate) fn shell_word(value: &str) -> String {
    let plain = !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.,:/#@=+%".contains(&b));
    if plain {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

pub fn comment(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["body", "body-file", "on-behalf-of", "model"])?;
    let key = args::one_word(rest, "an item key")?;
    let text = body(args)?.ok_or_else(|| Fail::usage("the comment needs --body or --body-file"))?;
    let session = Session::open(ctx)?;
    let request =
        json!({ "body": text, "on_behalf_of": on_behalf_of(ctx, args, &session)?, "model": model(ctx, args)? });
    let answer = session.call(route("tracker.comment"), &[("key", key)], Some(&request))?;
    emit(ctx, out, &format!("commented on {key}"), &answer)
}

pub fn decide(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["what", "quote", "by", "on-behalf-of", "model"])?;
    let key = args::one_word(rest, "an item key")?;
    let what = args.require("what")?;
    let quote = args.require("quote")?;
    let session = Session::open(ctx)?;
    let request = json!({
        "decided_by": args.value("by")?.unwrap_or_default(),
        "what": what,
        "quote": quote,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = session.call(route("tracker.recordDecision"), &[("key", key)], Some(&request))?;
    emit(ctx, out, &format!("recorded a decision on {key}: {what}"), &answer)
}

pub fn state(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "expected-version",
        "current",
        "subject",
        "what",
        "quote",
        "by",
        "on-behalf-of",
        "model",
    ])?;
    let (key, state) = match rest {
        [key, state] => (*key, *state),
        [] | [_] => return Err(Fail::usage("expected an item key and a state")),
        [_, _, extra, ..] => return Err(Fail::usage(format!("unexpected `{extra}`"))),
    };
    let given = expected_version(args)?;
    let session = Session::open(ctx)?;
    let version = version(&session, key, given)?;
    let request = json!({
        "expected_version": version,
        "state": state,
        "subject": args.value("subject")?.unwrap_or_default(),
        "decided_by": args.value("by")?.unwrap_or_default(),
        "what": args.value("what")?.unwrap_or_default(),
        "quote": args.value("quote")?.unwrap_or_default(),
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = session.call(route("tracker.setState"), &[("key", key)], Some(&request))?;
    // tracker releases the claim of an item that leaves in-progress, where alone a lease lives.
    if text_of(&answer, "state") != IN_PROGRESS {
        claims::forget(session.store(), session.name(), key)?;
    }
    emit(
        ctx,
        out,
        &format!(
            "{key} is now {}  (version {})",
            text_of(&answer, "state"),
            answer["version"]
        ),
        &answer,
    )
}

/// `--expected-version`, or `None` for `--current`; exactly one must be given.
pub(crate) fn expected_version(args: &Args) -> Result<Option<i64>, Fail> {
    let given = args::int(args, "expected-version")?;
    if given.is_some() == args.has("current") {
        return Err(Fail::usage("give exactly one of --expected-version <n> and --current"));
    }
    Ok(given)
}

/// The version a write expects: the one given, else the item's as read now.
pub(crate) fn version(session: &Session, key: &str, given: Option<i64>) -> Result<i64, Fail> {
    if let Some(version) = given {
        return Ok(version);
    }
    item_version(&current_item(session, key)?, key)
}

fn current_item(session: &Session, key: &str) -> Result<Value, Fail> {
    let mut detail = session.call(route("tracker.getItem"), &[("key", key)], Some(&json!({})))?;
    Ok(detail["item"].take())
}

fn item_version(item: &Value, key: &str) -> Result<i64, Fail> {
    item["version"]
        .as_i64()
        .ok_or_else(|| Fail::failed(format!("unreadable item answer for {key}: no version")))
}

fn milestone_id(item: &Value) -> String {
    text_of(&item["milestone"], "id").to_ascii_lowercase()
}

/// Sends only the fields given: an empty one is unchanged. Repeated `--flag`s are the item's whole
/// new set; flags are cleared only by `--clear flags`, as the op does.
pub fn set_fields(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "expected-version",
        "current",
        "title",
        "body",
        "body-file",
        "type",
        "priority",
        "flag",
        "area",
        "milestone",
        "owner",
        "delegate",
        "clear",
        "on-behalf-of",
        "model",
    ])?;
    let key = args::one_word(rest, "an item key")?;
    let given = expected_version(args)?;
    let text = body(args)?.unwrap_or_default();
    let milestone = args.value("milestone")?;
    let clear: Vec<&str> = args
        .values("clear")
        .into_iter()
        .filter(|field| *field != "milestone")
        .collect();
    let clear_milestone = clear.len() != args.values("clear").len();
    if milestone.is_some() && clear_milestone {
        return Err(Fail::usage("give --milestone or --clear milestone, not both"));
    }
    let session = Session::open(ctx)?;
    // An item key is `<PROJECT>-<n>`; its project names the areas and milestones a name is looked up in.
    let project = key.rsplit_once('-').map_or(key, |(project, _)| project);
    let area = area_id(&session, project, args.value("area")?.unwrap_or_default())?;
    let wanted = match milestone {
        Some(given) => Some(milestones::resolve_open(&session, project, given)?.0),
        None if clear_milestone => Some(String::new()),
        None => None,
    };
    let fields_given = ["title", "type", "priority", "area", "owner", "delegate"]
        .iter()
        .any(|name| args.has(name))
        || !text.is_empty()
        || !clear.is_empty()
        || !args.values("flag").is_empty();
    let (version, read) = match given {
        Some(version) => (version, None),
        None => {
            let item = current_item(&session, key)?;
            (item_version(&item, key)?, Some(item))
        }
    };
    if wanted.is_some() && !fields_given {
        let wanted = wanted.unwrap_or_default();
        if read.as_ref().is_some_and(|item| milestone_id(item) == wanted) {
            let item = read.unwrap_or_default();
            return emit(
                ctx,
                out,
                &format!(
                    "{key} milestone already {}  (version {version})",
                    milestone_label(&item, &wanted)
                ),
                &item,
            );
        }
        return set_milestone(ctx, args, &session, key, version, &wanted, out);
    }
    let request = json!({
        "expected_version": version,
        "title": args.value("title")?.unwrap_or_default(),
        "body": text,
        "item_type": args.value("type")?.unwrap_or_default(),
        "priority": args.value("priority")?.unwrap_or_default(),
        "flags": args.values("flag"),
        "area": area,
        "owner": args.value("owner")?.unwrap_or_default(),
        "delegate": args.value("delegate")?.unwrap_or_default(),
        "clear": clear,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = session.call(route("tracker.setFields"), &[("key", key)], Some(&request))?;
    let Some(wanted) = wanted.filter(|wanted| *wanted != milestone_id(&answer)) else {
        return emit(
            ctx,
            out,
            &format!("{key} fields set  (version {})", answer["version"]),
            &answer,
        );
    };
    let at = item_version(&answer, key)?;
    set_milestone(ctx, args, &session, key, at, &wanted, out).map_err(|fail| match fail {
        Fail::Failed { status, message } => Fail::Failed {
            status,
            message: format!("{message} (the fields were set, at version {at})"),
        },
        other => other,
    })
}

fn milestone_label(item: &Value, id: &str) -> String {
    if id.is_empty() {
        return "none".to_string();
    }
    let title = output::line(&text_of(&item["milestone"], "title"));
    if title.is_empty() {
        id.to_string()
    } else {
        title
    }
}

/// `tracker.setItemMilestone` at `version`; an empty `wanted` takes the item off its milestone.
fn set_milestone(
    ctx: &Ctx,
    args: &Args,
    session: &Session,
    key: &str,
    version: i64,
    wanted: &str,
    out: &mut dyn Write,
) -> Result<(), Fail> {
    let request = json!({
        "expected_version": version,
        "milestone": wanted,
        "on_behalf_of": on_behalf_of(ctx, args, session)?,
        "model": model(ctx, args)?,
    });
    let answer = session.call(route("tracker.setItemMilestone"), &[("key", key)], Some(&request))?;
    emit(
        ctx,
        out,
        &format!(
            "{key} milestone set to {}  (version {})",
            milestone_label(&answer, wanted),
            answer["version"]
        ),
        &answer,
    )
}

/// The four words `link` and `unlink` take.
fn link_words<'a>(rest: &[&'a str]) -> Result<[&'a str; 4], Fail> {
    match rest {
        [key, kind, to_kind, to] => Ok([*key, *kind, *to_kind, *to]),
        _ => Err(Fail::usage("expected <item> <kind> <to-kind> <to>")),
    }
}

fn link_request(ctx: &Ctx, args: &Args, session: &Session, [_, kind, to_kind, to]: [&str; 4]) -> Result<Value, Fail> {
    Ok(json!({
        "kind": kind,
        "to_kind": to_kind,
        "to": to,
        "on_behalf_of": on_behalf_of(ctx, args, session)?,
        "model": model(ctx, args)?,
    }))
}

pub fn link(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["on-behalf-of", "model"])?;
    let words @ [key, kind, to_kind, to] = link_words(rest)?;
    let session = Session::open(ctx)?;
    let request = link_request(ctx, args, &session, words)?;
    let answer = session.call(route("tracker.link"), &[("key", key)], Some(&request))?;
    emit(ctx, out, &format!("linked {key} {kind} {to_kind} {to}"), &answer)
}

/// The op answers nothing; `--json` prints `null`.
pub fn unlink(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["on-behalf-of", "model"])?;
    let words @ [key, kind, to_kind, to] = link_words(rest)?;
    let session = Session::open(ctx)?;
    let request = link_request(ctx, args, &session, words)?;
    let answer = session.call(route("tracker.unlink"), &[("key", key)], Some(&request))?;
    emit(ctx, out, &format!("unlinked {key} {kind} {to_kind} {to}"), &answer)
}

/// `--item` and `--by` become the op's `item:` and `decided_by:` query tokens.
pub fn decisions(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "item", "by", "cursor", "limit"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let mut query = Vec::new();
    if let Some(item) = args.value("item")? {
        query.push(format!("item:{item}"));
    }
    if let Some(by) = args.value("by")? {
        query.push(format!("decided_by:{by}"));
    }
    let mut again = String::from("tracker decisions");
    for name in ["project", "item", "by", "limit"] {
        if let Some(value) = args.value(name)? {
            again.push_str(&format!(" --{name} {}", shell_word(value)));
        }
    }
    let request = json!({
        "query": query.join(" "),
        "cursor": args.value("cursor")?.unwrap_or_default(),
        "limit": args::int(args, "limit")?.unwrap_or(0),
    });
    let answer = projects::call(&session, &project, route("tracker.decisions"), &request)?;
    let decisions = answer["decisions"].as_array().map(Vec::as_slice).unwrap_or_default();
    let mut lines: Vec<String> = decisions
        .iter()
        .map(output::shown)
        .map(|d| {
            format!(
                "{}  {}  {}: {}",
                text_of(&d, "decided_at"),
                decision_subject(&d),
                text_of(&d, "decided_by"),
                text_of(&d, "what")
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(format!("no decisions in {project}"));
    }
    if let Some(next) = answer["next"].as_str().filter(|next| !next.is_empty()) {
        lines.push(format!("more: {again} --cursor {}", shell_word(&output::line(next))));
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// The item key a decision is on, else the slug of the document it is on.
fn decision_subject(decision: &Value) -> String {
    let item = text_of(decision, "item");
    if item.is_empty() {
        text_of(decision, "document")
    } else {
        item
    }
}

#[cfg(test)]
#[path = "items_tests.rs"]
mod items_tests;

#[cfg(test)]
#[path = "items_milestone_tests.rs"]
mod items_milestone_tests;
