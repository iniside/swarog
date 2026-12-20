//! `tracker step start <item> --agent <type> --model <m>`: the first command of a step, in one of two modes.
//!
//! Without `TRACKER_SLOT_ROOT` the process cwd is the working copy. It refuses staged changes (110, also uncommitted
//! work outside the never paths on the task branch without this session's baseline) and a working copy on neither
//! `main` nor the task's branch (111), saves the files already modified or untracked as the session's baseline for the
//! task (kept when the same task re-runs; on the task branch a session with none adopts the newest step file another
//! session of the profile saved for the task, with that session's claim), then claims the task with the model (114 when
//! someone else holds a live claim).
//!
//! With `TRACKER_SLOT_ROOT` it claims first (114 writes no lease): a claim or step file of another session of the profile
//! on the task is 114 too, unless `--take-over` moves that session's claim and step file to this one. Then it takes the
//! task's slot lease ([`slots::pick`], which gives the lease to this session), clones the slot in the slot root while
//! its lease is `cloning` (a folder left without `.lore` is deleted through Lore, else removed, first) and runs every
//! other Lore command in the slot; the cwd is not read. Unless this session holds a step file for the task (a re-run,
//! the file being written only after the sync), the slot must have no change outside the never paths (else 110
//! `slot-dirty`, the lease freed) and is switched to `main` and synced to `main@LATEST`. The baseline is the slot's
//! scan. `--take-over` changes nothing without `TRACKER_SLOT_ROOT`.
//!
//! Both modes then create and switch to branch `swg-<n>` and log the event. Every stage is skipped when it is already
//! done, so a re-run after a partial success continues.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::claims;
use crate::config::{create_dirs, read_json, write_json, Store};
use crate::http::Session;
use crate::items::on_behalf_of;
use crate::lore::{self, Runner};
use crate::lore_steps::LoreSteps;
use crate::routes::route;
use crate::slots::{self, SlotConfig, SlotLease, SlotState};
use crate::step::{StepState, EXIT_CLAIMED, EXIT_STAGED, EXIT_WRONG_BRANCH};
use crate::step_submit::never;
use crate::{emit, session, Ctx, Fail};

const MAIN: &str = "main";

/// The files modified or untracked in the working copy when the session started `task`.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Baseline {
    #[serde(default)]
    pub task: String,
    pub baseline: Vec<String>,
    #[serde(default)]
    pub agent: String,
}

/// What `lore --json status --scan` reports: the branch, the changed paths (a directory ends in `/`), each changed
/// node and whether the branch has revisions the remote lacks.
#[derive(Debug)]
pub(crate) struct Scan {
    pub(crate) branch: String,
    pub(crate) staged: Vec<String>,
    pub(crate) changed: Vec<String>,
    pub(crate) files: Vec<ScanFile>,
    pub(crate) local_ahead: bool,
    pub(crate) remote_branch: bool,
}

/// One `repositoryStatusFile` event: `from` is the old path of a move or copy, empty otherwise.
#[derive(Debug)]
pub(crate) struct ScanFile {
    pub(crate) path: String,
    pub(crate) from: String,
    pub(crate) action: String,
    pub(crate) directory: bool,
}

fn unreadable(why: &str) -> Fail {
    Fail::failed(format!("unreadable `lore --json status --scan` output: {why}"))
}

/// One JSON event per line: `repositoryStatusRevision` (`branchName`), `repositoryStatusFile` (`path`, `type`,
/// `flagStaged`) and a closing `complete` with `status` 0; any other line shape or a missing part is refused.
pub(crate) fn parse_scan(output: &str) -> Result<Scan, Fail> {
    let (mut branch, mut complete) = (None, false);
    let (mut staged, mut changed, mut files) = (Vec::new(), Vec::new(), Vec::new());
    let (mut local_ahead, mut remote_branch) = (false, false);
    for line in output.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let event: Value = serde_json::from_str(line).map_err(|err| unreadable(&format!("{err} in {line:.80}")))?;
        let data = &event["data"];
        match event["tagName"]
            .as_str()
            .ok_or_else(|| unreadable("an event without tagName"))?
        {
            "repositoryStatusRevision" => {
                let name = data["branchName"]
                    .as_str()
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| unreadable("no branchName"))?;
                if branch.is_none() {
                    local_ahead = data["isLocalAhead"].as_i64().unwrap_or(0) != 0;
                    remote_branch = data["remoteBranchExist"].as_i64().unwrap_or(0) != 0;
                }
                branch.get_or_insert_with(|| name.to_string());
            }
            "repositoryStatusFile" => {
                let path = data["path"]
                    .as_str()
                    .filter(|path| !path.is_empty())
                    .ok_or_else(|| unreadable("a file without path"))?;
                let flag = data["flagStaged"]
                    .as_bool()
                    .ok_or_else(|| unreadable("a file without flagStaged"))?;
                let directory = data["type"].as_str() == Some("directory");
                files.push(ScanFile {
                    path: path.trim_end_matches('/').to_string(),
                    from: data["fromPath"].as_str().unwrap_or_default().to_string(),
                    action: data["action"].as_str().unwrap_or_default().to_string(),
                    directory,
                });
                let path = if directory && !path.ends_with('/') {
                    format!("{path}/")
                } else {
                    path.to_string()
                };
                if flag {
                    staged.push(path.clone());
                }
                changed.push(path);
            }
            "complete" => {
                if data["status"].as_i64() != Some(0) {
                    return Err(unreadable(&format!("it completed with status {}", data["status"])));
                }
                complete = true;
            }
            _ => {}
        }
    }
    let branch = branch.ok_or_else(|| unreadable("no repositoryStatusRevision"))?;
    if !complete {
        return Err(unreadable("no complete event"));
    }
    Ok(Scan {
        branch,
        staged,
        changed,
        files,
        local_ahead,
        remote_branch,
    })
}

fn flag(args: &Args, name: &str) -> Result<String, Fail> {
    match args.value(name)?.map(str::trim) {
        Some(value) if !value.is_empty() && !value.contains(['\n', '\r']) => Ok(value.to_string()),
        _ => Err(Fail::usage(format!("`--{name} <value>` is required"))),
    }
}

/// A Lore command that must exit 0; a failing one is exit 1 with Lore's code in the message.
pub(crate) fn lore_ok(steps: &LoreSteps, words: &[&str]) -> Result<(), Fail> {
    match steps.run_code(words)? {
        0 => Ok(()),
        code => Err(Fail::failed(format!("`lore {}` exited {code}", words.join(" ")))),
    }
}

/// Session `stem`'s step for `task` and the file it was read from: its per-task file, else the legacy session file when
/// that names `task` (a step started by an older binary). New writes go to the per-task file only.
pub(crate) fn session_step(
    store: &Store,
    profile: &str,
    stem: &str,
    task: &str,
) -> Result<Option<(PathBuf, Baseline)>, Fail> {
    for path in [
        store.step_path(profile, stem, task),
        store.legacy_step_path(profile, stem),
    ] {
        if let Some(saved) = read_json::<Baseline>(&path)?.filter(|saved| saved.task.eq_ignore_ascii_case(task)) {
            return Ok(Some((path, saved)));
        }
    }
    Ok(None)
}

/// The step file another session of the profile saved for `task` (the newest when several; a file for another task,
/// also of this session, is left alone): that session, the file and its baseline.
fn other_step(
    store: &Store,
    profile: &str,
    own: &str,
    task: &str,
) -> Result<Option<(String, PathBuf, Baseline)>, Fail> {
    let mut found: Vec<(std::time::SystemTime, String, PathBuf, Baseline)> = Vec::new();
    for from in store.step_sessions(profile)? {
        if from == own {
            continue;
        }
        // A file another session is writing or left broken is skipped, not an error of this session.
        let Some((path, saved)) = session_step(store, profile, &from, task).ok().flatten() else {
            continue;
        };
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        found.push((modified, from, path, saved));
    }
    Ok(found
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)))
        .map(|(_, from, path, saved)| (from, path, saved)))
}

/// Moves session `from`'s claim on `task` and its step file (when there is one) to session `own`.
fn move_step(
    store: &Store,
    profile: &str,
    own: &str,
    task: &str,
    from: &str,
    step: Option<(PathBuf, Baseline)>,
) -> Result<Option<Baseline>, Fail> {
    // The lease moves first, then the own file is written, then the old one goes: a failure after any step leaves a state a re-run
    // finishes (no lease in the old file and no own file adopts again, the move being a no-op; own file and a lease elsewhere never arises).
    claims::move_claim(store, profile, from, own, task)?;
    let Some((path, saved)) = step else {
        return Ok(None);
    };
    write_json(&store.step_path(profile, own, task), &saved)?;
    std::fs::remove_file(&path).map_err(|err| Fail::failed(format!("{}: {err}", path.display())))?;
    Ok(Some(saved))
}

/// Cwd mode: another session's step file for `task` moves to session `own` with that session's claim, so a step continues in
/// a new session of the same profile.
fn adopt(store: &Store, profile: &str, own: &str, task: &str) -> Result<Option<Baseline>, Fail> {
    match other_step(store, profile, own, task)? {
        Some((from, path, saved)) => move_step(store, profile, own, task, &from, Some((path, saved))),
        None => Ok(None),
    }
}

/// What the step's working copy needs from `start`.
struct Request<'a> {
    ctx: &'a Ctx<'a>,
    session: &'a Session,
    stem: String,
    key: &'a str,
    agent: &'a str,
    model: &'a str,
    task_branch: &'a str,
    take_over: bool,
}

/// The claim, the baseline and the working copy after the checks: `branch` is the branch it is on now.
struct Prepared<'a> {
    key: String,
    claimed: bool,
    adopted: bool,
    baseline: Baseline,
    branch: String,
    steps: LoreSteps<'a>,
    slot: Option<PathBuf>,
}

pub fn start(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    err: &mut dyn Write,
    runner: &dyn Runner,
) -> Result<(), Fail> {
    args.only(&["agent", "model", "on-behalf-of", "take-over"])?;
    let key = args::one_word(rest, "an item key")?;
    let agent = flag(args, "agent")?;
    let model = flag(args, "model")?;
    let session_key = session::key(ctx.env).ok_or_else(|| {
        Fail::usage(
            "no session key (TRACKER_SESSION_ID, CODEX_THREAD_ID or CLAUDE_CODE_SESSION_ID): set TRACKER_SESSION_ID",
        )
    })?;
    let session = Session::open(ctx)?;
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: Some(lore::token(ctx)?),
        dir: None,
    };
    let task_branch = key.to_ascii_lowercase();
    let request = Request {
        ctx,
        session: &session,
        stem: session_key.stem(),
        key,
        agent: &agent,
        model: &model,
        task_branch: &task_branch,
        take_over: args.has("take-over"),
    };
    let prepared = match SlotConfig::from_env(ctx.env)? {
        None => in_cwd(&request, steps)?,
        Some(config) => in_slot(&request, &config, steps)?,
    };
    let Prepared {
        key,
        claimed,
        adopted,
        baseline,
        branch,
        steps,
        slot,
    } = prepared;

    if steps.find(&task_branch)?.is_none() {
        lore_ok(&steps, &["branch", "create", &task_branch])?;
    }
    if branch != task_branch {
        lore_ok(&steps, &["branch", "switch", &task_branch])?;
    }

    let mut detail = json!({ "agent": agent, "branch": task_branch, "baseline": baseline.baseline.len(), "claimed": claimed, "adopted": adopted });
    if let Some(slot) = &slot {
        detail["slot"] = json!(slot.display().to_string());
    }
    let event = json!({
        "command": "start",
        "exit_code": 0,
        "state": StepState::InProgress.name(),
        "detail": detail,
        "extensions": [],
        "model": model,
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
    });
    if let Err(fail) = session.call(route("tracker.recordStepEvent"), &[("key", &key)], Some(&event)) {
        let _ = writeln!(
            err,
            "tracker: warning: the start event of {key} was not recorded: {}",
            fail.message()
        );
    }

    let next = StepState::InProgress.next(&key);
    let mut rendered = format!(
        "started {key} on branch {task_branch}; {} paths in the baseline\nstate  {}\nnext  {}",
        baseline.baseline.len(),
        StepState::InProgress.name(),
        next.as_deref().unwrap_or("none")
    );
    let mut document = json!({
        "task": key,
        "state": StepState::InProgress.name(),
        "branch": task_branch,
        "claimed": claimed,
        "adopted": adopted,
        "baseline": baseline.baseline,
        "next": next,
    });
    if let Some(slot) = &slot {
        rendered.push_str(&format!("\nslot  {}", slot.display()));
        document["slot"] = json!(slot.display().to_string());
    }
    emit(ctx, out, &rendered, &document)
}

/// The claim: the session's own live one, else a new one; someone else's live claim is 114.
fn claim(request: &Request) -> Result<(String, bool), Fail> {
    let Request {
        ctx,
        session,
        key,
        model,
        ..
    } = request;
    if let Some(held) = claims::held_here(ctx, session.store(), session.name(), key)? {
        return Ok((held.key, false));
    }
    match claims::acquire(ctx, key, model, 0, "") {
        Ok(answer) => Ok((
            answer["item"]["key"]
                .as_str()
                .filter(|held| !held.is_empty())
                .unwrap_or(key)
                .to_string(),
            true,
        )),
        Err(Fail::Failed {
            status: Some(409),
            message,
        }) => Err(Fail::Step {
            code: EXIT_CLAIMED,
            state: "claimed-by-other".to_string(),
            next: None,
            message: format!("{key}: {message} (claimed by someone else, or by you from another session)"),
        }),
        Err(fail) => Err(fail),
    }
}

fn status_scan(steps: &LoreSteps) -> Result<Scan, Fail> {
    let (code, stdout) = steps.capture(&["--json", "status", "--scan"])?;
    if code != 0 {
        return Err(Fail::failed(format!("`lore --json status --scan` exited {code}")));
    }
    parse_scan(&stdout)
}

fn save_baseline(request: &Request, changed: Vec<String>) -> Result<Baseline, Fail> {
    let first = Baseline {
        task: request.key.to_string(),
        baseline: changed,
        agent: request.agent.to_string(),
    };
    write_json(
        &request
            .session
            .store()
            .step_path(request.session.name(), &request.stem, request.key),
        &first,
    )?;
    Ok(first)
}

/// Today's mode: the process cwd is the working copy; the baseline is saved before the claim.
fn in_cwd<'a>(request: &Request, steps: LoreSteps<'a>) -> Result<Prepared<'a>, Fail> {
    let Request {
        session,
        key,
        task_branch,
        ..
    } = request;
    let scan = status_scan(&steps)?;
    let on_main = scan.branch == MAIN;
    if !on_main && scan.branch != *task_branch {
        return Err(Fail::Step {
            code: EXIT_WRONG_BRANCH,
            state: "wrong-branch".to_string(),
            next: None,
            message: format!("{key}: the working copy is on branch {}, not {MAIN}: switch with `tracker lore -- branch switch {MAIN}`", scan.branch),
        });
    }
    if on_main && !scan.staged.is_empty() {
        return Err(Fail::Step {
            code: EXIT_STAGED,
            state: "staged-changes".to_string(),
            next: None,
            message: format!("{key}: staged changes ({}): unstage them first", scan.staged.join(", ")),
        });
    }

    let own = session_step(session.store(), session.name(), &request.stem, key)?.map(|(_, saved)| saved);
    let (own, adopted) = match own {
        Some(own) => (Some(own), false),
        // A step continues only on its own branch: on main an old file is an abandoned attempt, never a step in progress.
        None if on_main => (None, false),
        None => match adopt(session.store(), session.name(), &request.stem, key)? {
            Some(adopted) => (Some(adopted), true),
            None => (None, false),
        },
    };
    let baseline = match own {
        Some(first) => first,
        None => {
            if !on_main && scan.changed.iter().any(|path| !never(path)) {
                return Err(Fail::Step {
                    code: EXIT_STAGED,
                    state: "uncommitted-work".to_string(),
                    next: None,
                    message: format!("{key}: the task branch {task_branch} has uncommitted work and this session holds no baseline for it: commit or discard that work, or continue from the session that started the step"),
                });
            }
            save_baseline(request, scan.changed)?
        }
    };

    let (key, claimed) = claim(request)?;
    Ok(Prepared {
        key,
        claimed,
        adopted,
        baseline,
        branch: scan.branch,
        steps,
        slot: None,
    })
}

/// Slot mode: claim, then the slot's lease, its clone, and for a newly taken slot the clean check and `main@LATEST`.
/// Every Lore command runs in the slot (the clone in the slot root); the process cwd is not read.
fn in_slot<'a>(request: &Request, config: &SlotConfig, cwd: LoreSteps<'a>) -> Result<Prepared<'a>, Fail> {
    let Request { session, key, .. } = request;
    let store = session.store();
    let mut own = session_step(store, session.name(), &request.stem, key)?.map(|(_, saved)| saved);
    let mut adopted = false;
    if own.is_none() {
        let step = other_step(store, session.name(), &request.stem, key)?;
        let holder = match &step {
            Some((from, ..)) => Some(from.clone()),
            None => claims::live_elsewhere(store, session.name(), &request.stem, key)?,
        };
        if let Some(from) = holder {
            if !request.take_over {
                return Err(Fail::Step {
                    code: EXIT_CLAIMED,
                    state: "claimed-by-other".to_string(),
                    next: None,
                    message: format!(
                        "{key}: session {from} of profile {} holds this task (a claim or a step file): when that session is gone, adopt its step with `tracker step start {key} --take-over`",
                        session.name()
                    ),
                });
            }
            own = move_step(
                store,
                session.name(),
                &request.stem,
                key,
                &from,
                step.map(|(_, path, saved)| (path, saved)),
            )?;
            adopted = true;
        }
    }
    // A re-run is known by this session's step file, which start writes only after the sync.
    let rerun = own.is_some();

    let (key, claimed) = claim(request)?;
    let lease = slots::pick(store, config, &request.stem, session.name(), &key)?;
    let lease = cloned(store, config, lease, &cwd)?;
    let steps = LoreSteps {
        dir: Some(lease.path.clone()),
        ..cwd
    };
    let scan = status_scan(&steps)?;
    let mut branch = scan.branch.clone();
    if !rerun {
        let dirty: Vec<&str> = scan
            .changed
            .iter()
            .map(String::as_str)
            .filter(|path| !never(path))
            .collect();
        if !dirty.is_empty() {
            slots::free(store, &key)?;
            return Err(Fail::Step {
                code: EXIT_STAGED,
                state: "slot-dirty".to_string(),
                next: None,
                message: format!(
                    "{key}: slot-{} ({}) has uncommitted changes ({}): commit or discard them there; the slot was not taken",
                    lease.slot,
                    lease.path.display(),
                    dirty.join(", ")
                ),
            });
        }
        if scan.branch != MAIN {
            lore_ok(&steps, &["branch", "switch", MAIN])?;
        }
        lore_ok(&steps, &["sync", "main@LATEST"])?;
        branch = MAIN.to_string();
    }
    let baseline = match own {
        Some(own) => own,
        None => save_baseline(request, scan.changed)?,
    };
    Ok(Prepared {
        key,
        claimed,
        adopted,
        baseline,
        branch,
        steps,
        slot: Some(lease.path),
    })
}

/// The lease once its folder holds a clone: a `cloning` lease without `.lore` is cloned again from scratch.
fn cloned(store: &Store, config: &SlotConfig, lease: SlotLease, cwd: &LoreSteps) -> Result<SlotLease, Fail> {
    if lease.state == SlotState::Ready {
        return Ok(lease);
    }
    if !lease.path.join(".lore").exists() {
        let at_root = LoreSteps {
            runner: cwd.runner,
            program: cwd.program.clone(),
            token: cwd.token.clone(),
            dir: Some(config.root.clone()),
        };
        remove_partial(&at_root, &lease.path)?;
        create_dirs(&config.root).map_err(|err| Fail::failed(format!("{}: {err}", config.root.display())))?;
        let (target, shared) = (lease.path.display().to_string(), config.store.display().to_string());
        lore_ok(
            &at_root,
            &[
                "clone",
                &config.remote,
                &target,
                "--branch",
                MAIN,
                "--use-shared-store",
                "--shared-store-path",
                &shared,
            ],
        )?;
    }
    slots::ready(store, lease.slot)
}

/// Removes a slot folder a clone left without `.lore`: `repository instance delete` (run in the slot root) first, so the
/// shared store forgets a registration the half clone made, then the directory when the delete failed or left it.
fn remove_partial(at_root: &LoreSteps, path: &Path) -> Result<(), Fail> {
    if !path.exists() {
        return Ok(());
    }
    let target = path.display().to_string();
    at_root.run_code(&["repository", "instance", "delete", "--repository", &target])?;
    if !path.exists() {
        return Ok(());
    }
    std::fs::remove_dir_all(path).map_err(|err| Fail::failed(format!("{}: {err}", path.display())))
}

#[cfg(test)]
#[path = "step_start_tests.rs"]
mod step_start_tests;
