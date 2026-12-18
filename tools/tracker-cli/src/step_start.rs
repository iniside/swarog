//! `tracker step start <item> --agent <type> --model <m>`: the first command of a step. It refuses staged
//! changes (110, also uncommitted work outside the never paths on the task branch without this session's baseline) and a working copy on neither `main` nor the task's branch (111), saves the files already
//! modified or untracked as the session's baseline for the task (kept when the same task re-runs; a session with none adopts the newest step file another session of the profile saved for the task, with that session's lease), claims the task with the model
//! (114 when someone else holds a live claim), creates and switches to branch `swg-<n>` and logs the event.
//! Every stage is skipped when it is already done, so a re-run after a partial success continues.

use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::claims;
use crate::config::{read_json, write_json, Store};
use crate::http::Session;
use crate::items::on_behalf_of;
use crate::lore::{self, Runner};
use crate::lore_steps::LoreSteps;
use crate::routes::route;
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

/// The step file another session of the profile saved for `task` (the newest when several), moved to session `own` together with
/// that session's lease on the task: a step continues in a new session of the same profile. A file for another task is left alone.
fn adopt(store: &Store, profile: &str, own: &str, task: &str) -> Result<Option<Baseline>, Fail> {
    let mut found: Vec<(std::time::SystemTime, PathBuf, Baseline)> = Vec::new();
    for path in store.step_files(profile)? {
        if path.file_stem().and_then(|stem| stem.to_str()) == Some(own) {
            continue;
        }
        let Some(saved) = read_json::<Baseline>(&path)
            .ok()
            .flatten()
            .filter(|saved| saved.task.eq_ignore_ascii_case(task))
        else {
            continue;
        };
        let modified = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        found.push((modified, path, saved));
    }
    let Some((_, path, saved)) = found
        .into_iter()
        .max_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)))
    else {
        return Ok(None);
    };
    let from = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_string();
    // The lease moves first, then the own file is written, then the old one goes: a failure after any step leaves a state a re-run
    // finishes (no lease in the old file and no own file adopts again, the move being a no-op; own file and a lease elsewhere never arises).
    claims::move_claim(store, profile, &from, own, task)?;
    write_json(&store.step_path(profile, own), &saved)?;
    std::fs::remove_file(&path).map_err(|err| Fail::failed(format!("{}: {err}", path.display())))?;
    Ok(Some(saved))
}

pub fn start(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    err: &mut dyn Write,
    runner: &dyn Runner,
) -> Result<(), Fail> {
    args.only(&["agent", "model", "on-behalf-of"])?;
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
        token: lore::token(ctx)?,
        dir: None,
    };
    let task_branch = key.to_ascii_lowercase();

    let (code, stdout) = steps.capture(&["--json", "status", "--scan"])?;
    if code != 0 {
        return Err(Fail::failed(format!("`lore --json status --scan` exited {code}")));
    }
    let scan = parse_scan(&stdout)?;
    let on_main = scan.branch == MAIN;
    if !on_main && scan.branch != task_branch {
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

    let baseline_path = session.store().step_path(session.name(), &session_key.stem());
    let own = read_json::<Baseline>(&baseline_path)?.filter(|saved| saved.task.eq_ignore_ascii_case(key));
    let (own, adopted) = match own {
        Some(own) => (Some(own), false),
        // A step continues only on its own branch: on main an old file is an abandoned attempt, never a step in progress.
        None if on_main => (None, false),
        None => match adopt(session.store(), session.name(), &session_key.stem(), key)? {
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
            let first = Baseline {
                task: key.to_string(),
                baseline: scan.changed,
                agent: agent.clone(),
            };
            write_json(&baseline_path, &first)?;
            first
        }
    };

    let held = claims::held_here(ctx, session.store(), session.name(), key)?;
    let claimed = held.is_none();
    let key = match held {
        Some(held) => held.key,
        None => match claims::acquire(ctx, key, &model, 0, "") {
            Ok(answer) => answer["item"]["key"]
                .as_str()
                .filter(|held| !held.is_empty())
                .unwrap_or(key)
                .to_string(),
            Err(Fail::Failed {
                status: Some(409),
                message,
            }) => {
                return Err(Fail::Step {
                    code: EXIT_CLAIMED,
                    state: "claimed-by-other".to_string(),
                    next: None,
                    message: format!("{key}: {message} (claimed by someone else, or by you from another session)"),
                });
            }
            Err(fail) => return Err(fail),
        },
    };

    if steps.find(&task_branch)?.is_none() {
        lore_ok(&steps, &["branch", "create", &task_branch])?;
    }
    if scan.branch != task_branch {
        lore_ok(&steps, &["branch", "switch", &task_branch])?;
    }

    let event = json!({
        "command": "start",
        "exit_code": 0,
        "state": StepState::InProgress.name(),
        "detail": { "agent": agent, "branch": task_branch, "baseline": baseline.baseline.len(), "claimed": claimed, "adopted": adopted },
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
    let rendered = format!(
        "started {key} on branch {task_branch}; {} paths in the baseline\nstate  {}\nnext  {}",
        baseline.baseline.len(),
        StepState::InProgress.name(),
        next.as_deref().unwrap_or("none")
    );
    let document = json!({
        "task": key,
        "state": StepState::InProgress.name(),
        "branch": task_branch,
        "claimed": claimed,
        "adopted": adopted,
        "baseline": baseline.baseline,
        "next": next,
    });
    emit(ctx, out, &rendered, &document)
}

#[cfg(test)]
#[path = "step_start_tests.rs"]
mod step_start_tests;
