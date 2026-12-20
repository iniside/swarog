//! `tracker step submit <item> [-m <message>] [--include <path>]... [--extend <path>]... [--extend-area <area>]... [--why <reason>]`:
//! the commit half of a step. The changed set is what `lore --json status --scan` lists (files only, a move as its delete
//! and its add) minus the session's baseline plus `--include`; a never path refuses it (113). The scope check reads
//! `tracker.stepScope` and the task's area: off passes, warn passes and keeps the outside files, enforce refuses them (112)
//! unless `--extend` or `--extend-area` with `--why` covers each. The paths are staged by name, committed with the
//! step's `Task`/`Agent`/`Model` trailers (and `Kind: review-fix` while changes are requested) and pushed; a re-run
//! with nothing to commit pushes only what is not pushed yet.
//!
//! The merge request half then creates the step's request (or adopts the draft the first push opened) with `-m`'s first
//! line as its title, `--desc` as its description followed by a `Closes <key>` line when absent and an `## Out of scope`
//! section (the files outside the area in warn, the extensions with their reasons in enforce), and `--reviewer`s; a later
//! submit edits the title and description of the request it finds, a draft is made ready and a closed request is
//! reported (123). The step event records the command with the changed and outside files in `detail` and the
//! extensions as rows; a failure to record it is a warning.
//!
//! With a slot lease for the task ([`slots::leased`]) every Lore command of both halves runs in the slot's working copy;
//! without one, in the current directory. The git log is always read in the current directory.

use std::io::Write;
use std::path::PathBuf;
use std::sync::LazyLock;

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Serialize;
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::auth::now_secs;
use crate::claims::{items, rfc3339_secs};
use crate::config::read_json;
use crate::http::Session;
use crate::items::on_behalf_of;
use crate::lore::{self, my_claims, Runner};
use crate::lore_steps::LoreSteps;
use crate::mr::{self, Open};
use crate::routes::route;
use crate::slots;
use crate::step::{
    self, Branches, GitLog, Step, StepState, EXIT_CLAIMED, EXIT_NEVER, EXIT_OUT_OF_SCOPE, EXIT_STAGED,
    EXIT_WRONG_BRANCH,
};
use crate::step_start::{lore_ok, parse_scan, Baseline, Scan};
use crate::{emit, session, Ctx, Fail};

/// Paths no step commits, in any scope mode, read as `.gitignore` reads them: a pattern without `/` matches at
/// any depth, one ending in `/` is a directory and everything under it.
pub const NEVER_PATHS: &[&str] = &[
    "*.pyc",
    "__pycache__/",
    ".claude/launch.json",
    ".claude/settings.local.json",
    "target/",
    ".env*",
    "*.pem",
    "*.key",
];

static NEVER: LazyLock<GlobSet> = LazyLock::new(|| {
    let mut set = GlobSetBuilder::new();
    for pattern in NEVER_PATHS {
        let bare = pattern.trim_end_matches('/');
        let anchored = if bare.contains('/') {
            bare.to_string()
        } else {
            format!("**/{bare}")
        };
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
        let pattern = if pattern.ends_with('/') {
            format!("{pattern}**")
        } else {
            pattern.clone()
        };
        set.add(glob(&pattern).map_err(|err| Fail::failed(format!("bad path pattern {pattern}: {err}")))?);
    }
    set.build()
        .map_err(|err| Fail::failed(format!("bad path patterns: {err}")))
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
    pub model: String,
    pub branch: String,
    /// The scope mode the check ran in: `off` for a task without an area or with a pathless one.
    pub mode: String,
    /// The task's area patterns (empty in off mode).
    pub patterns: Vec<String>,
    pub changed: Vec<String>,
    /// The changed files outside the task's area (warn and enforce).
    pub outside: Vec<String>,
    pub extensions: Vec<Extension>,
    pub committed: bool,
    pub pushed: bool,
    pub message: Option<String>,
    pub desc: Option<String>,
    /// The slot the Lore commands run in; none for the current directory.
    pub slot: Option<PathBuf>,
}

pub(crate) fn one_line(args: &Args, name: &str) -> Result<Option<String>, Fail> {
    match args.value(name)? {
        None => Ok(None),
        Some(value) if value.trim().is_empty() || value.contains(['\n', '\r']) => {
            Err(Fail::usage(format!("`--{name}` must be one non-empty line")))
        }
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
        (why, _) => Ok(asked
            .into_iter()
            .map(|(kind, value)| Extension {
                kind,
                value,
                why: why.clone().unwrap_or_default(),
            })
            .collect()),
    }
}

fn in_baseline(path: &str, baseline: &[String]) -> bool {
    baseline
        .iter()
        .any(|held| held == path || (held.ends_with('/') && path.starts_with(held.as_str())))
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
            return Err(Fail::usage(format!(
                "`--include {path}`: not a changed file of the baseline"
            )));
        }
    }
    let mut set: Vec<String> = all
        .into_iter()
        .filter(|path| !in_baseline(path, baseline) || include.contains(&path.as_str()))
        .collect();
    set.sort();
    set.dedup();
    Ok(set)
}

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

/// The model of the caller's own live claim on `key`; none is 114.
pub(crate) fn own_claim_model(session: &Session, key: &str) -> Result<String, Fail> {
    let answer = my_claims(session)?;
    let now = now_secs();
    let claim = items(&answer).iter().find(|claim| {
        text(claim, "key").eq_ignore_ascii_case(key)
            && rfc3339_secs(&text(claim, "claim_expires_at")).is_some_and(|expires| expires >= now)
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
        "" => Err(Fail::usage(format!(
            "{key}: your claim names no model; claim it again with `tracker step start`"
        ))),
        model => Ok(model.to_string()),
    }
}

fn scope(session: &Session, item: &Value) -> Result<(String, Vec<String>, Value), Fail> {
    let area = text(item, "area");
    if area.is_empty() {
        return Ok(("off".to_string(), Vec::new(), Value::Null));
    }
    let answer = session.call(
        route("tracker.stepScope"),
        &[("id", &text(item, "project"))],
        Some(&json!({})),
    )?;
    let patterns: Vec<String> = answer["areas"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|held| text(held, "area") == area)
        .and_then(|held| held["patterns"].as_array())
        .map(|patterns| patterns.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default();
    let mode = if patterns.is_empty() {
        "off".to_string()
    } else {
        text(&answer["mode"], "mode")
    };
    Ok((mode, patterns, answer))
}

fn check_extensions(outside: &[String], extensions: &[Extension], scope: &Value, key: &str) -> Result<(), Fail> {
    let mut patterns = Vec::new();
    for extension in extensions {
        if extension.kind == "path" {
            patterns.push(extension.value.clone());
            continue;
        }
        let area = scope["areas"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|area| text(area, "name").eq_ignore_ascii_case(&extension.value));
        let Some(area) = area else {
            return Err(Fail::usage(format!(
                "`--extend-area {}`: no live area of that name",
                extension.value
            )));
        };
        patterns.extend(
            area["patterns"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string),
        );
    }
    let covered = pattern_set(&patterns)?;
    let uncovered: Vec<&str> = outside
        .iter()
        .filter(|path| !covered.is_match(path.as_str()))
        .map(String::as_str)
        .collect();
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
    reviewers.is_some_and(|reviewers| {
        reviewers
            .iter()
            .any(|reviewer| reviewer["state"].as_str() == Some("changes_requested"))
    })
}

pub(crate) struct StepBranches<'a>(pub(crate) &'a LoreSteps<'a>);

impl Branches for StepBranches<'_> {
    fn id(&self, name: &str) -> Result<Option<String>, Fail> {
        self.0.find(name)
    }

    fn message(&self, revision: &str) -> Result<String, Fail> {
        Ok(crate::step_finish::revision_info(self.0, revision)?.message)
    }
}

/// Whether staged `path` is a directory whose scan entry is an add with a changed file below it.
fn added_parent(scan: &Scan, path: &str, changed: &[String]) -> bool {
    path.ends_with('/')
        && scan.files.iter().any(|file| {
            file.directory && file.action == "add" && format!("{}/", file.path.trim_end_matches('/')) == path
        })
        && changed.iter().any(|file| file.starts_with(path))
}

/// The baseline `step start` saved for task `key` in the session file `stem`.
pub(crate) fn saved_baseline(session: &Session, stem: &str, key: &str) -> Result<Baseline, Fail> {
    read_json::<Baseline>(&session.store().step_path(session.name(), stem))?
        .filter(|saved| saved.task.eq_ignore_ascii_case(key))
        .ok_or_else(|| {
            Fail::failed(format!(
                "{key}: this session holds no baseline for it: run `tracker step start {key}` first"
            ))
        })
}

/// The agent that signs the step: `--agent`, else the one the baseline names.
pub(crate) fn signing_agent(args: &Args, baseline: &Baseline, key: &str) -> Result<String, Fail> {
    match one_line(args, "agent")? {
        Some(agent) => Ok(agent),
        None if !baseline.agent.trim().is_empty() => Ok(baseline.agent.trim().to_string()),
        None => Err(Fail::usage(format!(
            "{key}: the session's baseline names no agent: pass `--agent <type>`"
        ))),
    }
}

/// The commit half of `step submit`; the merge request half continues from what it returns.
pub fn commit_and_push(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    runner: &dyn Runner,
    git: &dyn GitLog,
) -> Result<Submitted, Fail> {
    args.only(&[
        "message",
        "include",
        "extend",
        "extend-area",
        "why",
        "desc",
        "agent",
        "reviewer",
        "repo",
        "project",
        "on-behalf-of",
    ])?;
    let key = args::one_word(rest, "an item key")?;
    let message = args
        .value("message")?
        .map(|message| message.replace("\r\n", "\n").trim().to_string())
        .filter(|message| !message.is_empty());
    if let Some(held) = message.as_deref().and_then(|message| {
        SIGNED_TRAILERS
            .iter()
            .find(|name| lore::trailer_value(message, name).is_some())
    }) {
        return Err(Fail::usage(format!(
            "`-m` holds a `{held}:` trailer: submit signs the commit from the step; leave the trailers out"
        )));
    }
    let desc = args.value("desc")?.map(str::to_string);
    let extensions = extensions(args)?;
    let include = args.values("include");
    let session_key = session::key(ctx.env).ok_or_else(|| {
        Fail::usage(
            "no session key (TRACKER_SESSION_ID, CODEX_THREAD_ID or CLAUDE_CODE_SESSION_ID): set TRACKER_SESSION_ID",
        )
    })?;
    let session = Session::open(ctx)?;
    let slot = slots::leased(session.store(), key)?.map(|lease| lease.path);
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: Some(lore::token(ctx)?),
        dir: slot.clone(),
    };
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
    let baseline = saved_baseline(&session, &session_key.stem(), key)?;

    let step = step::compute(&session, key, git, &StepBranches(&steps))?;
    match step.state {
        // A closed request is refused before anything is staged, committed or pushed.
        StepState::ClaimedByOther | StepState::Closed => {
            return Err(step.refusal().unwrap_or_else(|| Fail::failed(step.message())))
        }
        StepState::Merged | StepState::NotCopied | StepState::Done | StepState::TaskClosed => {
            return Err(Fail::failed(format!(
                "{}: nothing to submit; next {}",
                step.message(),
                step.next().as_deref().unwrap_or("none")
            )));
        }
        _ => {}
    }
    let key = step.key.clone();
    let model = own_claim_model(&session, &key)?;
    let agent = signing_agent(args, &baseline, &key)?;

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
        changed
            .iter()
            .filter(|path| !area.is_match(path.as_str()))
            .cloned()
            .collect()
    };
    if mode == "enforce" {
        check_extensions(&outside, &extensions, &scope_answer, &key)?;
    }

    // Lore stages each new parent directory of an added file, so a staged directory added with a changed file below it is the step's;
    // a staged directory move stands for the files below it and stays outside the step.
    let foreign: Vec<&str> = scan
        .staged
        .iter()
        .filter(|path| !changed.contains(path) && !added_parent(&scan, path, &changed))
        .map(String::as_str)
        .collect();
    if !foreign.is_empty() {
        return Err(Fail::Step {
            code: EXIT_STAGED,
            state: "staged-changes".to_string(),
            next: None,
            message: format!(
                "{key}: staged changes outside the step ({}): unstage them first",
                foreign.join(", ")
            ),
        });
    }

    let committed = !changed.is_empty();
    if committed {
        let message = message.as_deref().ok_or_else(|| {
            Fail::usage(format!(
                "{key}: `-m <message>` is required to commit {} changed files",
                changed.len()
            ))
        })?;
        let mut trailers = vec![
            ("Task", key.as_str()),
            ("Agent", agent.as_str()),
            ("Model", model.as_str()),
        ];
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
    Ok(Submitted {
        step,
        model,
        branch,
        mode,
        patterns,
        changed,
        outside,
        extensions,
        committed,
        pushed,
        message,
        desc,
        slot,
    })
}

const OUT_OF_SCOPE: &str = "## Out of scope";

/// `description` without its `## Out of scope` section (the heading to the next `## ` heading or the end).
fn without_out_of_scope(description: &str) -> String {
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in description.lines() {
        if line.trim_end() == OUT_OF_SCOPE {
            skipping = true;
        } else if skipping && line.starts_with("## ") {
            skipping = false;
        }
        if !skipping {
            kept.push(line);
        }
    }
    kept.join("\n").trim().to_string()
}

/// The list lines of `description`'s `## Out of scope` section.
fn section_lines(description: &str) -> Vec<String> {
    let mut inside = false;
    let mut lines = Vec::new();
    for line in description.lines() {
        if line.trim_end() == OUT_OF_SCOPE {
            inside = true;
        } else if inside && line.starts_with("## ") {
            inside = false;
        } else if inside && line.starts_with("- ") {
            lines.push(line.trim_end().to_string());
        }
    }
    lines
}

/// The files of the branch's whole change set against `main` (`lore branch diff main --source <branch>`), directories left out.
fn branch_files(steps: &LoreSteps, branch: &str) -> Result<Vec<String>, Fail> {
    let words = ["--json", "branch", "diff", "main", "--source", branch];
    let (code, stdout) = steps.capture(&words)?;
    if code != 0 {
        return Err(Fail::failed(format!(
            "`lore branch diff main --source {branch}` exited {code}"
        )));
    }
    let mut paths: Vec<String> = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["tagName"] == "branchDiffChange")
        .filter_map(|event| event["data"]["change"]["path"].as_str().map(str::to_string))
        .collect();
    let all = paths.clone();
    paths.retain(|path| {
        let dir = format!("{}/", path.trim_end_matches('/'));
        !all.iter().any(|other| other.starts_with(&dir))
    });
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The `## Out of scope` list lines of the whole request, not of this run: warn lists the branch's files outside the area,
/// enforce keeps the extensions the request's section already holds and adds this run's.
fn out_of_scope_lines(ctx: &Ctx, runner: &dyn Runner, done: &Submitted, earlier: &str) -> Result<Vec<String>, Fail> {
    match done.mode.as_str() {
        "warn" => {
            let steps = LoreSteps {
                runner,
                program: lore::program(ctx),
                token: Some(lore::token(ctx)?),
                dir: done.slot.clone(),
            };
            let area = pattern_set(&done.patterns)?;
            let files = branch_files(&steps, &done.branch)?;
            Ok(files
                .iter()
                .filter(|path| !area.is_match(path.as_str()))
                .map(|path| format!("- `{path}`"))
                .collect())
        }
        "enforce" => {
            let mut lines = section_lines(earlier);
            for ext in &done.extensions {
                let line = format!("- {} `{}`: {}", ext.kind, ext.value, ext.why);
                if !lines.contains(&line) {
                    lines.push(line);
                }
            }
            Ok(lines)
        }
        _ => Ok(Vec::new()),
    }
}

/// The merge request description: `base`, a `Closes <key>` line when it holds none, and the `## Out of scope` section
/// of `lines` (none when nothing is outside).
fn compose_description(base: &str, key: &str, lines: &[String]) -> String {
    let mut text = without_out_of_scope(base);
    if !step::closes(&text, key) {
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(&format!("Closes {key}"));
    }
    if !lines.is_empty() {
        text.push_str(&format!("\n\n{OUT_OF_SCOPE}\n\n{}", lines.join("\n")));
    }
    text
}

fn trim_list(paths: &[String]) -> Value {
    json!(paths.iter().take(MAX_LISTED).collect::<Vec<_>>())
}

/// Paths a step event's `detail` lists; the event holds at most 16 KiB.
const MAX_LISTED: usize = 100;

/// The merge request half: creates or adopts the request, or edits the one the step has. Returns it and what was done.
fn merge_request_half(
    ctx: &Ctx,
    args: &Args,
    runner: &dyn Runner,
    session: &Session,
    done: &Submitted,
) -> Result<(Value, &'static str), Fail> {
    let key = &done.step.key;
    let existing = done.step.view.as_ref().map(|view| &view["merge_request"]);
    let reviewers = args.values("reviewer");
    let subject = done
        .message
        .as_deref()
        .and_then(|message| message.lines().next())
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let current_title = existing.map(|held| text(held, "title"));
    let title = match (subject, current_title.as_deref()) {
        (Some(subject), _) => subject,
        (None, Some(title)) if !title.is_empty() => title,
        _ => {
            return Err(Fail::usage(format!(
                "{key}: `-m <message>` is required to open the merge request: its first line is the title"
            )))
        }
    };
    let base = match (&done.desc, existing) {
        (Some(desc), _) => desc.clone(),
        (None, Some(held)) => text(held, "description"),
        (None, None) => String::new(),
    };
    let earlier = existing.map(|held| text(held, "description")).unwrap_or_default();
    let lines = out_of_scope_lines(ctx, runner, done, &earlier)?;
    let description = compose_description(&base, key, &lines);
    let Some(existing) = existing else {
        // Without --repo and --project the task key's prefix names the project (SWG-91 is in SWG), not the profile's default.
        let repository = match (args.value("repo")?, args.value("project")?, key.rsplit_once('-')) {
            (None, None, Some((prefix, _))) if !prefix.is_empty() => mr::project_repository(session, prefix)?,
            _ => mr::repository(args, session)?,
        };
        let wanted = Open {
            source: &done.branch,
            target: "main",
            title,
            description: &description,
            reviewers: &reviewers,
            draft: false,
        };
        let (opened, adopted) = mr::open(ctx, runner, done.slot.as_deref(), session, &repository, &wanted)?;
        return Ok((opened, if adopted { "adopted" } else { "created" }));
    };
    // One edit, reviewers and ready sequence with its 403 message: `adopt` makes a draft ready and leaves a ready request be.
    let still_ready = existing["draft"].as_i64().unwrap_or(0) == 0;
    let updated = mr::adopt(session, existing, title, &description, &reviewers, still_ready)?;
    Ok((updated, "updated"))
}

/// `tracker step submit <item>`.
pub fn submit(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    err: &mut dyn Write,
    runner: &dyn Runner,
    git: &dyn GitLog,
) -> Result<(), Fail> {
    let done = commit_and_push(ctx, args, rest, runner, git)?;
    let key = done.step.key.clone();
    let session = mr::own_session(ctx)?;
    let (merge_request, action) = merge_request_half(ctx, args, runner, &session, &done)?;
    let state = StepState::WaitingForReview;
    let number = merge_request["number"].as_i64().unwrap_or(0);
    let event = json!({
        "command": "submit",
        "exit_code": 0,
        "state": state.name(),
        "detail": {
            "branch": done.branch,
            "mode": done.mode,
            "merge_request": { "id": text(&merge_request, "id"), "number": number, "action": action },
            "committed": done.committed,
            "pushed": done.pushed,
            "changed": trim_list(&done.changed),
            "changed_total": done.changed.len(),
            "outside": trim_list(&done.outside),
            "outside_total": done.outside.len(),
        },
        "extensions": done.extensions,
        "model": done.model,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
    });
    if let Err(fail) = session.call(route("tracker.recordStepEvent"), &[("key", &key)], Some(&event)) {
        let _ = writeln!(
            err,
            "tracker: warning: the submit event of {key} was not recorded: {}",
            fail.message()
        );
    }
    let next = state.next(&key);
    let what = match (done.committed, done.pushed) {
        (true, _) => format!("committed and pushed {} files", done.changed.len()),
        (false, true) => "nothing to commit; pushed".to_string(),
        (false, false) => "nothing to commit; the branch is pushed".to_string(),
    };
    let mut rendered = format!(
        "{}: {what} on branch {} (scope {})",
        done.step.key, done.branch, done.mode
    );
    if !done.outside.is_empty() {
        rendered.push_str(&format!("\noutside the area: {}", done.outside.join(", ")));
    }
    rendered.push_str(&format!("\nmerge request !{number} {action}"));
    rendered.push_str(&format!(
        "\nstate  {}\nnext  {}",
        state.name(),
        next.as_deref().unwrap_or("none")
    ));
    let document = json!({
        "task": done.step.key,
        "state": state.name(),
        "merge_request": text(&merge_request, "id"),
        "number": number,
        "action": action,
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
#[path = "step_submit_fixtures.rs"]
mod step_submit_fixtures;
#[cfg(test)]
#[path = "step_submit_mr_tests.rs"]
mod step_submit_mr_tests;
#[cfg(test)]
#[path = "step_submit_tests.rs"]
mod step_submit_tests;
