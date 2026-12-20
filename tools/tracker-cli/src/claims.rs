//! `tracker ready|claim|unclaim|renew|mine` and the session's claim file.
//!
//! A lease's token is shown once, in the `tracker.claim` answer, and `renew` and `unclaim` name
//! it, so the CLI keeps it in `claims/<profile>/<session>.json`, one file per harness session
//! ([`crate::session`]). The current claim is `--claim <key>`, else `TRACKER_CLAIM`, else the one
//! live claim of the session's file; with none, several, or no session key the command refuses
//! (exit 2) and asks for `--claim`, never guessing. A key named by `--claim` or `TRACKER_CLAIM`
//! takes its token from the session's file, else from the profile's other claim files (a
//! subagent with its own session), else goes without one: `unclaim` then asks the server to
//! release it as the user the claim is held for or a project admin, and `renew` refuses.
//!
//! Subagents of one harness session share its file, so every change is made under the file's lock.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::auth::{self, now_secs};
use crate::config::{read_json, write_json, Store};
use crate::http::{parse, Session};
use crate::routes::route;
use crate::{emit, projects, session, Ctx, Fail};

/// A lease the session holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    /// The item key as the server spelled it.
    pub key: String,
    pub token: String,
    /// Unix seconds, from the server's `claim_expires_at`.
    pub expires_at: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ClaimFile {
    #[serde(default)]
    pub claims: Vec<Held>,
}

/// The fields of `trackerapi::Item` the CLI reads; the rest is shown as sent.
#[derive(Debug, Deserialize)]
struct Item {
    key: String,
    #[serde(default)]
    claimed_for: String,
    #[serde(default)]
    claim_expires_at: String,
}

/// `trackerapi::Claim` as sent.
#[derive(Debug, Deserialize)]
struct ClaimAnswer {
    token: String,
    item: Item,
}

pub fn load(path: &Path) -> Result<ClaimFile, Fail> {
    Ok(read_json(path)?.unwrap_or_default())
}

/// Reads, changes and writes the claim file under its lock.
fn change(path: &Path, edit: impl FnOnce(&mut Vec<Held>)) -> Result<(), Fail> {
    let _lock = auth::Lock::acquire(&path.with_extension("lock"), auth::LOCK_DEADLINE)?;
    let mut file = load(path)?;
    edit(&mut file.claims);
    write_json(path, &file)
}

/// The claim a command acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub key: String,
    /// `None` for a key named by `--claim` or `TRACKER_CLAIM` that no claim file of the profile holds.
    pub token: Option<String>,
}

const NO_SESSION: &str = "no session key (TRACKER_SESSION_ID, CODEX_THREAD_ID or CLAUDE_CODE_SESSION_ID), so no claim file: name the item with --claim <key>";

/// `--claim`, else `TRACKER_CLAIM`, else the one live claim of the session's claim file.
pub fn current(ctx: &Ctx, args: &Args, store: &Store, profile: &str) -> Result<Current, Fail> {
    let own = session::key(ctx.env).map(|key| store.claim_path(profile, &key.stem()));
    let named = match args.value("claim")? {
        Some(key) => Some(key),
        None => ctx.env.get("TRACKER_CLAIM"),
    };
    if let Some(key) = named {
        let token = find(store, profile, own.as_deref(), key)?.map(|held| held.token);
        return Ok(Current {
            key: key.to_string(),
            token,
        });
    }
    let path = own.ok_or_else(|| Fail::usage(NO_SESSION))?;
    let now = now_secs();
    let live: Vec<Held> = load(&path)?
        .claims
        .into_iter()
        .filter(|held| held.expires_at > now)
        .collect();
    match live.as_slice() {
        [one] => Ok(Current {
            key: one.key.clone(),
            token: Some(one.token.clone()),
        }),
        [] => Err(Fail::usage(format!(
            "no live claim in this session's claim file {}: name the item with --claim <key>",
            path.display()
        ))),
        many => {
            let keys: Vec<&str> = many.iter().map(|held| held.key.as_str()).collect();
            Err(Fail::usage(format!(
                "{} live claims in this session's claim file ({}): name one with --claim <key>",
                many.len(),
                keys.join(", ")
            )))
        }
    }
}

/// The key's lease in the session's file, else the latest-expiring one in the profile's other files.
fn find(store: &Store, profile: &str, own: Option<&Path>, key: &str) -> Result<Option<Held>, Fail> {
    let same = |held: &Held| held.key.eq_ignore_ascii_case(key);
    if let Some(path) = own {
        if let Some(held) = load(path)?.claims.into_iter().find(same) {
            return Ok(Some(held));
        }
    }
    let mut best: Option<Held> = None;
    for path in store.claim_files(profile)? {
        if Some(path.as_path()) == own {
            continue;
        }
        for held in load(&path)?.claims.into_iter().filter(same) {
            if best.as_ref().is_none_or(|known| held.expires_at > known.expires_at) {
                best = Some(held);
            }
        }
    }
    Ok(best)
}

/// Every claim file of the profile holding `key`.
fn files_holding(store: &Store, profile: &str, key: &str) -> Result<Vec<PathBuf>, Fail> {
    let mut found = Vec::new();
    for path in store.claim_files(profile)? {
        if load(&path)?
            .claims
            .iter()
            .any(|held| held.key.eq_ignore_ascii_case(key))
        {
            found.push(path);
        }
    }
    Ok(found)
}

/// Drops `key` from every claim file of the profile.
pub fn forget(store: &Store, profile: &str, key: &str) -> Result<(), Fail> {
    for path in files_holding(store, profile, key)? {
        change(&path, |claims| {
            claims.retain(|held| !held.key.eq_ignore_ascii_case(key))
        })?;
    }
    Ok(())
}

/// RFC 3339 (`2026-12-12T23:00:00Z`, an optional fraction, `Z` or `±hh:mm`) as Unix seconds.
pub fn rfc3339_secs(text: &str) -> Option<u64> {
    let num = |part: &str| -> Option<i64> {
        (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let (date, time) = text.split_once(['T', 't'])?;
    let mut ymd = date.splitn(3, '-');
    let (year, month, day) = (num(ymd.next()?)?, num(ymd.next()?)?, num(ymd.next()?)?);
    let (clock, offset) = time.split_at(time.find(['Z', 'z', '+', '-'])?);
    let clock = clock.split('.').next()?;
    let mut hms = clock.splitn(3, ':');
    let (hour, minute, second) = (num(hms.next()?)?, num(hms.next()?)?, num(hms.next()?)?);
    let offset_secs = match offset {
        "Z" | "z" => 0,
        _ => {
            let (sign, rest) = offset.split_at(1);
            let (oh, om) = rest.split_once(':')?;
            let secs = num(oh)? * 3600 + num(om)? * 60;
            if sign == "-" {
                -secs
            } else {
                secs
            }
        }
    };
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days from the civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second - offset_secs).ok()
}

fn expiry(item: &Item) -> Result<u64, Fail> {
    rfc3339_secs(&item.claim_expires_at).ok_or_else(|| {
        Fail::failed(format!(
            "unreadable claim_expires_at `{}` for {}",
            item.claim_expires_at, item.key
        ))
    })
}

fn ttl(args: &Args) -> Result<i64, Fail> {
    Ok(args::int(args, "ttl")?.unwrap_or(0))
}

/// One line of an `ItemPage` item.
pub fn summary(item: &Value) -> String {
    let field = |name: &str| item[name].as_str().unwrap_or_default();
    let mut line = field("key").to_string();
    for name in ["priority", "state", "title"] {
        if !field(name).is_empty() {
            line.push_str("  ");
            line.push_str(field(name));
        }
    }
    let milestone = item["milestone"]["title"].as_str().unwrap_or_default();
    if !milestone.is_empty() {
        line.push_str(&format!("  [{milestone}]"));
    }
    if !field("claim_expires_at").is_empty() {
        line.push_str(&format!("  (claimed until {})", field("claim_expires_at")));
    }
    if !field("claimed_for").is_empty() {
        line.push_str(&format!("  for {}", field("claimed_for")));
    }
    line
}

pub fn items(answer: &Value) -> &[Value] {
    answer["items"].as_array().map(Vec::as_slice).unwrap_or_default()
}

pub fn ready(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["project", "limit"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let project = projects::key(args, &session)?;
    let body = json!({ "limit": args::int(args, "limit")?.unwrap_or(0) });
    let answer = projects::call(&session, &project, route("tracker.ready"), &body)?;
    let lines: Vec<String> = items(&answer).iter().map(summary).collect();
    let text = if lines.is_empty() {
        format!("nothing ready in {project}")
    } else {
        lines.join("\n")
    };
    emit(ctx, out, &text, &answer)
}

pub fn claim(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["ttl", "for", "model"])?;
    let key = args::one_word(rest, "an item key")?;
    let model = match args.value("model")? {
        Some(model) => Some(model),
        None => ctx.env.get("TRACKER_MODEL"),
    };
    let answer = acquire(
        ctx,
        key,
        model.unwrap_or_default(),
        ttl(args)?,
        args.value("for")?.unwrap_or_default(),
    )?;
    let claimed: ClaimAnswer = parse(answer.clone(), "claim")?;
    let held_for = if claimed.item.claimed_for.is_empty() {
        String::new()
    } else {
        format!(" for {}", claimed.item.claimed_for)
    };
    let text = format!(
        "claimed {}{held_for} until {}",
        claimed.item.key, claimed.item.claim_expires_at
    );
    emit(ctx, out, &text, &answer)
}

/// `tracker.claim` for `key` with the lease's token kept in this session's claim file; the answer as sent.
pub(crate) fn acquire(ctx: &Ctx, key: &str, model: &str, ttl_secs: i64, claimed_for: &str) -> Result<Value, Fail> {
    let session_key = session::key(ctx.env).ok_or_else(|| {
        Fail::usage("no session key (TRACKER_SESSION_ID, CODEX_THREAD_ID or CLAUDE_CODE_SESSION_ID): set TRACKER_SESSION_ID so the claim's token has a claim file")
    })?;
    let body = json!({ "claimed_for": claimed_for, "model": model, "ttl_secs": ttl_secs });
    let session = Session::open(ctx)?;
    let answer = session.call(route("tracker.claim"), &[("key", key)], Some(&body))?;
    let claimed: ClaimAnswer = parse(answer.clone(), "claim")?;
    let path = session.store().claim_path(session.name(), &session_key.stem());
    let kept = expiry(&claimed.item).and_then(|expires_at| {
        let held = Held {
            key: claimed.item.key.clone(),
            token: claimed.token.clone(),
            expires_at,
        };
        change(&path, |claims| {
            claims.retain(|known| !known.key.eq_ignore_ascii_case(&held.key));
            claims.push(held);
        })
    });
    if let Err(fail) = kept {
        let why = fail.message();
        return Err(Fail::failed(format!(
            "the server holds the claim on {key}, but its token was not kept in {}: {why}; the token, shown only once: {} (`tracker unclaim --claim {key}` releases the claim without it)",
            path.display(),
            claimed.token,
            key = claimed.item.key,
        )));
    }
    Ok(answer)
}

/// Moves the lease on `key` from the claim file of session `from` to the one of session `to` (a session that adopted the step);
/// nothing moves when `from` holds none.
pub(crate) fn move_claim(store: &Store, profile: &str, from: &str, to: &str, key: &str) -> Result<(), Fail> {
    let source = store.claim_path(profile, from);
    let Some(held) = load(&source)?
        .claims
        .into_iter()
        .find(|held| held.key.eq_ignore_ascii_case(key))
    else {
        return Ok(());
    };
    change(&store.claim_path(profile, to), |claims| {
        claims.retain(|known| !known.key.eq_ignore_ascii_case(key));
        claims.push(held);
    })?;
    change(&source, |claims| {
        claims.retain(|known| !known.key.eq_ignore_ascii_case(key))
    })
}

/// The live lease on `key` in this session's claim file, if any.
pub(crate) fn held_here(ctx: &Ctx, store: &Store, profile: &str, key: &str) -> Result<Option<Held>, Fail> {
    let Some(session_key) = session::key(ctx.env) else {
        return Ok(None);
    };
    let now = now_secs();
    Ok(load(&store.claim_path(profile, &session_key.stem()))?
        .claims
        .into_iter()
        .find(|held| held.expires_at > now && held.key.eq_ignore_ascii_case(key)))
}

/// The session other than `own` whose claim file holds a live lease on `key` (the latest-expiring when several).
pub(crate) fn live_elsewhere(store: &Store, profile: &str, own: &str, key: &str) -> Result<Option<String>, Fail> {
    let now = now_secs();
    let mut best: Option<(Held, String)> = None;
    for path in store.claim_files(profile)? {
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if stem == own {
            continue;
        }
        let live = load(&path)?
            .claims
            .into_iter()
            .filter(|held| held.expires_at > now && held.key.eq_ignore_ascii_case(key));
        for held in live {
            if best
                .as_ref()
                .is_none_or(|(known, _)| held.expires_at > known.expires_at)
            {
                best = Some((held, stem.to_string()));
            }
        }
    }
    Ok(best.map(|(_, stem)| stem))
}

pub fn unclaim(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["claim"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let current = current(ctx, args, session.store(), session.name())?;
    let body = json!({ "token": current.token.as_deref().unwrap_or_default() });
    let answer = session.call(route("tracker.unclaim"), &[("key", &current.key)], Some(&body))?;
    forget(session.store(), session.name(), &current.key)?;
    emit(ctx, out, &format!("unclaimed {}", current.key), &answer)
}

pub fn renew(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["claim", "ttl"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let current = current(ctx, args, session.store(), session.name())?;
    let token = current.token.ok_or_else(|| {
        Fail::failed(format!(
            "no claim file of profile `{}` holds a token for {}: only `tracker unclaim` works without it",
            session.name(),
            current.key
        ))
    })?;
    let body = json!({ "token": token, "ttl_secs": ttl(args)? });
    let answer = session.call(route("tracker.renew"), &[("key", &current.key)], Some(&body))?;
    let item: Item = parse(answer.clone(), "renew")?;
    let expires_at = expiry(&item)?;
    for path in files_holding(session.store(), session.name(), &current.key)? {
        change(&path, |claims| {
            for held in claims.iter_mut().filter(|held| held.token == token) {
                held.expires_at = expires_at;
            }
        })?;
    }
    emit(
        ctx,
        out,
        &format!("renewed {} until {}", item.key, item.claim_expires_at),
        &answer,
    )
}

pub fn mine(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write) -> Result<(), Fail> {
    args.only(&["cursor", "limit"])?;
    args::no_words(rest)?;
    let session = Session::open(ctx)?;
    let body =
        json!({ "cursor": args.value("cursor")?.unwrap_or_default(), "limit": args::int(args, "limit")?.unwrap_or(0) });
    let answer = session.call(route("tracker.myClaims"), &[], Some(&body))?;
    let mut lines: Vec<String> = items(&answer).iter().map(summary).collect();
    if lines.is_empty() {
        lines.push("no claims".to_string());
    }
    if let Some(next) = answer["next"].as_str().filter(|next| !next.is_empty()) {
        let limit = args
            .value("limit")?
            .map(|limit| format!(" --limit {}", crate::items::shell_word(limit)))
            .unwrap_or_default();
        lines.push(format!(
            "more: tracker mine{limit} --cursor {}",
            crate::items::shell_word(next)
        ));
    }
    emit(ctx, out, &lines.join("\n"), &answer)
}

#[cfg(test)]
#[path = "claims_tests.rs"]
mod claims_tests;
