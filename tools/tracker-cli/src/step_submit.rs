//! `tracker step submit <item> [-m <message>] [--include <path>]... [--extend <path>]... [--extend-area <area>]... [--why <reason>]`:
//! the commit half of a step. The changed set is what `lore --json status --scan` lists (files only, a move as its delete
//! and its add) minus the session's baseline plus `--include`; a never path refuses it (113). The scope check reads
//! `tracker.stepScope` and the task's area: off passes, warn passes and keeps the outside files, enforce refuses them (112)
//! unless `--extend` or `--extend-area` with `--why` covers each. The paths are staged by name, committed with the
//! step's `Task`/`Agent`/`Model` trailers (and `Kind: review-fix` while changes are requested) and pushed; a re-run
//! with nothing to commit pushes only what is not pushed yet.

use std::io::Write;
use std::sync::LazyLock;

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Serialize;
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::auth::now_secs;
use crate::claims::{items, rfc3339_secs};
use crate::config::read_json;
use crate::http::Session;
use crate::lore::{self, my_claims, Runner};
use crate::lore_steps::LoreSteps;
use crate::routes::route;
use crate::step::{self, Branches, GitLog, Step, StepState, EXIT_CLAIMED, EXIT_NEVER, EXIT_OUT_OF_SCOPE, EXIT_STAGED, EXIT_WRONG_BRANCH};
use crate::step_start::{lore_ok, parse_scan, Baseline, Scan};
use crate::{emit, session, Ctx, Fail};

/// Paths no step commits, in any scope mode, read as `.gitignore` reads them: a pattern without `/` matches at
/// any depth, one ending in `/` is a directory and everything under it.
pub const NEVER_PATHS: &[&str] = &["*.pyc", "__pycache__/", ".claude/launch.json", ".claude/settings.local.json", "target/", ".env*", "*.pem", "*.key"];

static NEVER: LazyLock<GlobSet> = LazyLock::new(|| {
    let mut set = GlobSetBuilder::new();
    for pattern in NEVER_PATHS {
        let bare = pattern.trim_end_matches('/');
        let anchored = if bare.contains('/') { bare.to_string() } else { format!("**/{bare}") };
        set.add(glob(&anchored).expect("a never pattern"));
        if pattern.ends_with('/') {
            set.add(glob(&format!("{anchored}/**")).expect("a never pattern"));
        }
    }
    set.build().expect("the never patterns")
});

/// Whether `path` (repo-relative, a directory ending in `/`) is a never path.
pub fn never(path: &str) -> bool {
    NEVER.is_match(path.trim_end_matches('/'))
}

fn glob(pattern: &str) -> Result<Glob, globset::Error> {
    GlobBuilder::new(pattern).literal_separator(true).build()
}

fn pattern_set(patterns: &[String]) -> Result<GlobSet, Fail> {
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        let pattern = if pattern.ends_with('/') { format!("{pattern}**") } else { pattern.clone() };
        set.add(glob(&pattern).map_err(|err| Fail::failed(format!("bad path pattern {pattern}: {err}")))?);
    }
    set.build().map_err(|err| Fail::failed(format!("bad path patterns: {err}")))
}

/// An extension of the step's scope: `kind` `path` (a pattern) or `area` (an area name).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Extension {
    pub kind: &'static str,
    pub value: String,
    pub why: String,
}

/// What the commit half did, for the merge request half.
#[derive(Debug)]
pub struct Submitted {
    pub step: Step,
    pub branch: String,
    /// The scope mode the check ran in: `off` for a task without an area or with a pathless one.
    pub mode: String,
    pub changed: Vec<String>,
    /// The changed files outside the task's area (warn and enforce).
    pub outside: Vec<String>,
    pub extensions: Vec<Extension>,
    pub committed: bool,
    pub pushed: bool,
    pub message: Option<String>,
    pub desc: Option<String>,
}

fn one_line(args: &Args, name: &str) -> Result<Option<String>, Fail> {
    match args.value(name)? {
        None => Ok(None),
        Some(value) if value.trim().is_empty() || value.contains(['\n', '\r']) => Err(Fail::usage(format!("`--{name}` must be one non-empty line"))),
        Some(value) => Ok(Some(value.trim().to_string())),
    }
}

fn extensions(args: &Args) -> Result<Vec<Extension>, Fail> {
    let why = one_line(args, "why")?;
    let mut asked = Vec::new();
    for (flag, kind) in [("extend", "path"), ("extend-area", "area")] {
        for value in args.values(flag) {
            let value = value.trim();
            if value.is_empty() {
                return Err(Fail::usage(format!("`--{flag}` needs a value")));
            }
            asked.push((kind, value.to_string()));
        }
    }
    match (why, asked.is_empty()) {
        (None, false) => Err(Fail::usage("`--extend` and `--extend-area` need `--why <reason>`")),
        (Some(_), true) => Err(Fail::usage("`--why` applies only with `--extend` or `--extend-area`")),
        (why, _) => Ok(asked.into_iter().map(|(kind, value)| Extension { kind, value, why: why.clone().unwrap_or_default() }).collect()),
    }
}

fn in_baseline(path: &str, baseline: &[String]) -> bool {
    baseline.iter().any(|held| held == path || (held.ends_with('/') && path.starts_with(held.as_str())))
}

fn changed_set(scan: &Scan, baseline: &[String], include: &[&str]) -> Result<Vec<String>, Fail> {
    let mut all = Vec::new();
    for file in scan.files.iter().filter(|file| !file.directory) {
        if file.action == "move" && !file.from.is_empty() {
            all.push(file.from.clone());
        }
        all.push(file.path.clone());
    }
    for path in include {
        if !all.iter().any(|held| held == path && in_baseline(held, baseline)) {
            return Err(Fail::usage(format!("`--include {path}`: not a changed file of the baseline")));
        }
    }
    let mut set: Vec<String> = all.into_iter().filter(|path| !in_baseline(path, baseline) || include.contains(&path.as_str())).collect();
    set.sort();
    set.dedup();
    Ok(set)
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

fn own_claim_model(session: &Session, key: &str) -> Result<String, Fail> {
    let answer = my_claims(session)?;
    let now = now_secs();
    let claim = items(&answer).iter().find(|claim| {
        text(claim, "key").eq_ignore_ascii_case(key) && rfc3339_secs(&text(claim, "claim_expires_at")).is_some_and(|expires| expires >= now)
    });
    let Some(claim) = claim else {
        return Err(Fail::Step {
            code: EXIT_CLAIMED,
            state: "not-claimed".to_string(),
            next: Some(format!("tracker step start {key}")),
            message: format!("{key}: you hold no live claim on it"),
        });
    };
    match text(claim, "claim_model").trim() {
        "" => Err(Fail::usage(format!("{key}: your claim names no model; claim it again with `tracker step start`"))),
        model => Ok(model.to_string()),
    }
}

fn scope(session: &Session, item: &Value) -> Result<(String, Vec<String>, Value), Fail> {
    let area = text(item, "area");
    if area.is_empty() {
        return Ok(("off".to_string(), Vec::new(), Value::Null));
    }
    let answer = session.call(route("tracker.stepScope"), &[("id", &text(item, "project"))], Some(&json!({})))?;
    let patterns: Vec<String> = answer["areas"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|held| text(held, "area") == area)
        .and_then(|held| held["patterns"].as_array())
        .map(|patterns| patterns.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let mode = if patterns.is_empty() { "off".to_string() } else { text(&answer["mode"], "mode") };
    Ok((mode, patterns, answer))
}

fn check_extensions(outside: &[String], extensions: &[Extension], scope: &Value, key: &str) -> Result<(), Fail> {
    let mut patterns = Vec::new();
    for extension in extensions {
        if extension.kind == "path" {
            patterns.push(extension.value.clone());
            continue;
        }
        let area = scope["areas"].as_array().into_iter().flatten().find(|area| text(area, "name").eq_ignore_ascii_case(&extension.value));
        let Some(area) = area else {
            return Err(Fail::usage(format!("`--extend-area {}`: no live area of that name", extension.value)));
        };
        patterns.extend(area["patterns"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string));
    }
    let covered = pattern_set(&patterns)?;
    let uncovered: Vec<&str> = outside.iter().filter(|path| !covered.is_match(path.as_str())).map(String::as_str).collect();
    if uncovered.is_empty() {
        return Ok(());
    }
    Err(Fail::Step {
        code: EXIT_OUT_OF_SCOPE,
        state: "out-of-scope".to_string(),
        next: None,
        message: format!(
            "{key}: outside the task's area ({}): extend with `--extend <path>` or `--extend-area <area>` and `--why <reason>`, or hand the step back",
            uncovered.join(", ")
        ),
    })
}

/// Trailers submit writes itself; `Co-Authored-By` would make `with_trailers` leave `Model` out.
const SIGNED_TRAILERS: [&str; 5] = ["Task", "Agent", "Model", "Kind", "Co-Authored-By"];

/// Whether a reviewer's latest verdict on the step's merge request is changes requested, at the current head or an
/// older one: every commit of a review round carries `Kind: review-fix`, also the ones after its first push.
fn changes_requested(step: &Step) -> bool {
    let reviewers = step.view.as_ref().and_then(|view| view["reviewers"].as_array());
    reviewers.is_some_and(|reviewers| reviewers.iter().any(|reviewer| reviewer["state"].as_str() == Some("changes_requested")))
}

struct StepBranches<'a>(&'a LoreSteps<'a>);

impl Branches for StepBranches<'_> {
    fn id(&self, name: &str) -> Result<Option<String>, Fail> {
        self.0.find(name)
    }
}

/// The commit half of `step submit`; the merge request half continues from what it returns.
pub fn commit_and_push(ctx: &Ctx, args: &Args, rest: &[&str], runner: &dyn Runner, git: &dyn GitLog) -> Result<Submitted, Fail> {
    args.only(&["message", "include", "extend", "extend-area", "why", "desc", "agent"])?;
    let key = args::one_word(rest, "an item key")?;
    let message = args.value("message")?.map(|message| message.replace("\r\n", "\n").trim().to_string()).filter(|message| !message.is_empty());
    if let Some(held) = message.as_deref().and_then(|message| SIGNED_TRAILERS.iter().find(|name| lore::trailer_value(message, name).is_some())) {
        return Err(Fail::usage(format!("`-m` holds a `{held}:` trailer: submit signs the commit from the step; leave the trailers out")));
    }
    let desc = args.value("desc")?.map(str::to_string);
    let extensions = extensions(args)?;
    let include = args.values("include");
    let session_key = session::key(ctx.env).ok_or_else(|| Fail::usage("no session key (TRACKER_SESSION_ID, CODEX_THREAD_ID or CLAUDE_CODE_SESSION_ID): set TRACKER_SESSION_ID"))?;
    let session = Session::open(ctx)?;
    let steps = LoreSteps { runner, program: lore::program(ctx), token: lore::token(ctx)? };
    let branch = key.to_ascii_lowercase();

    let (code, stdout) = steps.capture(&["--json", "status", "--scan"])?;
    if code != 0 {
        return Err(Fail::failed(format!("`lore --json status --scan` exited {code}")));
    }
    let scan = parse_scan(&stdout)?;
    if scan.branch != branch {
        return Err(Fail::Step {
            code: EXIT_WRONG_BRANCH,
            state: "wrong-branch".to_string(),
            next: None,
            message: format!("{key}: the working copy is on branch {}, not {branch}: switch with `tracker lore -- branch switch {branch}`", scan.branch),
        });
    }
    let baseline = read_json::<Baseline>(&session.store().step_path(session.name(), &session_key.stem()))?
        .filter(|saved| saved.task.eq_ignore_ascii_case(key))
        .ok_or_else(|| Fail::failed(format!("{key}: this session holds no baseline for it: run `tracker step start {key}` first")))?;

    let step = step::compute(&session, key, git, &StepBranches(&steps))?;
    match step.state {
        StepState::ClaimedByOther => return Err(step.refusal().unwrap_or_else(|| Fail::failed(step.message()))),
        StepState::Merged | StepState::NotCopied | StepState::Done | StepState::TaskClosed => {
            return Err(Fail::failed(format!("{}: nothing to submit; next {}", step.message(), step.next().as_deref().unwrap_or("none"))));
        }
        _ => {}
    }
    let key = step.key.clone();
    let model = own_claim_model(&session, &key)?;
    let agent = match one_line(args, "agent")? {
        Some(agent) => agent,
        None if !baseline.agent.trim().is_empty() => baseline.agent.trim().to_string(),
        None => return Err(Fail::usage(format!("{key}: the session's baseline names no agent: pass `--agent <type>`"))),
    };

    let changed = changed_set(&scan, &baseline.baseline, &include)?;
    let refused: Vec<&str> = changed.iter().filter(|path| never(path)).map(String::as_str).collect();
    if !refused.is_empty() {
        return Err(Fail::Step {
            code: EXIT_NEVER,
            state: "never-path".to_string(),
            next: None,
            message: format!("{key}: never committed by a step: {}", refused.join(", ")),
        });
    }

    let (mode, patterns, scope_answer) = scope(&session, &step.item)?;
    let outside: Vec<String> = if mode == "off" {
        Vec::new()
    } else {
        let area = pattern_set(&patterns)?;
        changed.iter().filter(|path| !area.is_match(path.as_str())).cloned().collect()
    };
    if mode == "enforce" {
        check_extensions(&outside, &extensions, &scope_answer, &key)?;
    }

    // Lore stages each new parent directory with a file below it, so a staged directory with a changed file below it is the step's.
    let foreign: Vec<&str> = scan
        .staged
        .iter()
        .filter(|path| !changed.contains(path) && !(path.ends_with('/') && changed.iter().any(|file| file.starts_with(path.as_str()))))
        .map(String::as_str)
        .collect();
    if !foreign.is_empty() {
        return Err(Fail::Step {
            code: EXIT_STAGED,
            state: "staged-changes".to_string(),
            next: None,
            message: format!("{key}: staged changes outside the step ({}): unstage them first", foreign.join(", ")),
        });
    }

    let committed = !changed.is_empty();
    if committed {
        let message = message.as_deref().ok_or_else(|| Fail::usage(format!("{key}: `-m <message>` is required to commit {} changed files", changed.len())))?;
        let mut trailers = vec![("Task", key.as_str()), ("Agent", agent.as_str()), ("Model", model.as_str())];
        if changes_requested(&step) {
            trailers.push(("Kind", "review-fix"));
        }
        let signed = lore::with_trailers(message, &trailers);
        let mut stage = vec!["stage"];
        stage.extend(changed.iter().map(String::as_str));
        lore_ok(&steps, &stage)?;
        lore_ok(&steps, &["commit", &signed])?;
    }
    let pushed = committed || scan.local_ahead || !scan.remote_branch;
    if pushed {
        lore_ok(&steps, &["push"])?;
    }
    Ok(Submitted { step, branch, mode, changed, outside, extensions, committed, pushed, message, desc })
}

/// `tracker step submit <item>`.
pub fn submit(ctx: &Ctx, args: &Args, rest: &[&str], out: &mut dyn Write, runner: &dyn Runner, git: &dyn GitLog) -> Result<(), Fail> {
    let done = commit_and_push(ctx, args, rest, runner, git)?;
    let next = done.step.next();
    let what = match (done.committed, done.pushed) {
        (true, _) => format!("committed and pushed {} files", done.changed.len()),
        (false, true) => "nothing to commit; pushed".to_string(),
        (false, false) => "nothing to commit; the branch is pushed".to_string(),
    };
    let mut rendered = format!("{}: {what} on branch {} (scope {})", done.step.key, done.branch, done.mode);
    if !done.outside.is_empty() {
        rendered.push_str(&format!("\noutside the area: {}", done.outside.join(", ")));
    }
    rendered.push_str(&format!("\nstate  {}\nnext  {}", done.step.state.name(), next.as_deref().unwrap_or("none")));
    let document = json!({
        "task": done.step.key,
        "state": done.step.state.name(),
        "branch": done.branch,
        "mode": done.mode,
        "changed": done.changed,
        "outside": done.outside,
        "extensions": done.extensions,
        "committed": done.committed,
        "pushed": done.pushed,
        "message": done.message,
        "desc": done.desc,
        "next": next,
    });
    emit(ctx, out, &rendered, &document)
}

#[cfg(test)]
#[path = "step_submit_tests.rs"]
mod step_submit_tests;
