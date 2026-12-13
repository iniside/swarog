//! `tracker create|show|list|comment|decide|state|link`: the item ops of the caller's profile.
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
use crate::routes::route;
use crate::{emit, projects, session, Ctx, Fail};

const IN_PROGRESS: &str = "in-progress";

fn on_behalf_of(ctx: &Ctx, args: &Args, session: &Session) -> Result<String, Fail> {
    let named = match args.value("on-behalf-of")? {
        Some(user) => Some(user.to_string()),
        None => ctx.env.get("TRACKER_ON_BEHALF_OF").map(str::to_string),
    };
    Ok(named.or_else(|| session.profile().on_behalf_of.clone()).unwrap_or_default())
}

fn model(ctx: &Ctx, args: &Args) -> Result<String, Fail> {
    let named = match args.value("model")? {
        Some(model) => Some(model),
        None => ctx.env.get("TRACKER_MODEL"),
    };
    Ok(named.unwrap_or_default().to_string())
}

/// `--body`, else the file of `--body-file` (`-` is stdin).
fn body(args: &Args) -> Result<Option<String>, Fail> {
    match (args.value("body")?, args.value("body-file")?) {
        (Some(_), Some(_)) => Err(Fail::usage("give --body or --body-file, not both")),
        (Some(text), None) => Ok(Some(text.to_string())),
        (None, Some("-")) => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text).map_err(|err| Fail::failed(format!("stdin: {err}")))?;
            Ok(Some(text))
        }
        (None, Some(path)) => std::fs::read_to_string(path).map(Some).map_err(|err| Fail::failed(format!("{path}: {err}"))),
        (None, None) => Ok(None),
    }
}

fn text_of(value: &Value, name: &str) -> String {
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
            None if flag => Err(Fail::usage(format!("--claim {}: no claim file of profile `{}` holds its token", current.key, session.name()))),
            None => Ok(String::new()),
        };
    }
    let Some(key) = session::key(ctx.env) else { return Ok(String::new()) };
    let path = session.store().claim_path(session.name(), &key.stem());
    let now = now_secs();
    let live: Vec<claims::Held> = claims::load(&path)?.claims.into_iter().filter(|held| held.expires_at > now).collect();
    Ok(match live.as_slice() {
        [one] => one.token.clone(),
        _ => String::new(),
    })
}

pub fn create(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&[
        "project", "type", "priority", "flag", "area", "owner", "delegate", "distinct-because", "body", "body-file", "claim",
        "no-claim", "on-behalf-of", "model",
    ])?;
    let title = args::one_word(rest, "the item's title")?;
    let item_type = args.require("type")?;
    let text = body(args)?.unwrap_or_default();
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let request = json!({
        "title": title,
        "body": text,
        "item_type": item_type,
        "priority": args.value("priority")?.unwrap_or_default(),
        "flags": args.values("flag"),
        "area": args.value("area")?.unwrap_or_default(),
        "owner": args.value("owner")?.unwrap_or_default(),
        "delegate": args.value("delegate")?.unwrap_or_default(),
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
        "distinct_because": args.value("distinct-because")?.unwrap_or_default(),
        "claim_token": claim_token(ctx, args, &session)?,
    });
    let answer = projects::call(&session, &project, route("tracker.createItem"), &request)?;
    if answer["created"].is_null() {
        let mut lines = vec![format!("nothing created: {project} has open items that may duplicate it (retry with --distinct-because <why>):")];
        for candidate in answer["candidates"].as_array().map(Vec::as_slice).unwrap_or_default() {
            let score = candidate["score"].as_f64().unwrap_or_default();
            lines.push(format!("  {}  {}  {}  ({score:.2})", text_of(candidate, "key"), text_of(candidate, "state"), text_of(candidate, "title")));
        }
        return Err(Fail::Duplicates { text: lines.join("\n"), json: answer });
    }
    let item = &answer["created"];
    emit(ctx, out, &format!("created {}  {}", text_of(item, "key"), text_of(item, "title")), &answer)
}

fn render(detail: &Value) -> String {
    let item = &detail["item"];
    let mut lines = vec![summary(item)];
    for (label, name) in [("type", "item_type"), ("owner", "owner"), ("delegate", "delegate"), ("area", "area")] {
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
    let fields: Vec<&str> = args.value("fields")?.map(|fields| fields.split(',').filter(|f| !f.is_empty()).collect()).unwrap_or_default();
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
        lines.push(format!("more: {again} --cursor {}", shell_word(next)));
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

/// `value` as one POSIX shell word: as it is when it needs no quoting, else single-quoted.
pub(crate) fn shell_word(value: &str) -> String {
    let plain = !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.,:/#@=+%".contains(&b));
    if plain { value.to_string() } else { format!("'{}'", value.replace('\'', "'\\''")) }
}

pub fn comment(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["body", "body-file", "on-behalf-of", "model"])?;
    let key = args::one_word(rest, "an item key")?;
    let text = body(args)?.ok_or_else(|| Fail::usage("the comment needs --body or --body-file"))?;
    let session = Session::open(ctx)?;
    let request = json!({ "body": text, "on_behalf_of": on_behalf_of(ctx, args, &session)?, "model": model(ctx, args)? });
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
    args.only(&["expected-version", "current", "subject", "what", "quote", "by", "on-behalf-of", "model"])?;
    let (key, state) = match rest {
        [key, state] => (*key, *state),
        [] | [_] => return Err(Fail::usage("expected an item key and a state")),
        [_, _, extra, ..] => return Err(Fail::usage(format!("unexpected `{extra}`"))),
    };
    let given = args::int(args, "expected-version")?;
    if given.is_some() == args.has("current") {
        return Err(Fail::usage("give exactly one of --expected-version <n> and --current"));
    }
    let session = Session::open(ctx)?;
    let version = match given {
        Some(version) => version,
        None => {
            let detail = session.call(route("tracker.getItem"), &[("key", key)], Some(&json!({})))?;
            detail["item"]["version"].as_i64().ok_or_else(|| Fail::failed(format!("unreadable item answer for {key}: no version")))?
        }
    };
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
    emit(ctx, out, &format!("{key} is now {}  (version {})", text_of(&answer, "state"), answer["version"]), &answer)
}

pub fn link(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["on-behalf-of", "model"])?;
    let [key, kind, to_kind, to] = rest else {
        return Err(Fail::usage("expected <item> <kind> <to-kind> <to>"));
    };
    let session = Session::open(ctx)?;
    let request = json!({
        "kind": kind,
        "to_kind": to_kind,
        "to": to,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
        "model": model(ctx, args)?,
    });
    let answer = session.call(route("tracker.link"), &[("key", key)], Some(&request))?;
    emit(ctx, out, &format!("linked {key} {kind} {to_kind} {to}"), &answer)
}

#[cfg(test)]
#[path = "items_tests.rs"]
mod items_tests;
