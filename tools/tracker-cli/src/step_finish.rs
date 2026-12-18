//! `tracker step finish <item>`: merges the step's merge request when review allows it, then copies the merge
//! revision into git with the paths it changed and its message, plus the agent's `Co-Authored-By` line.
//!
//! Without a slot lease for the task everything runs in the current directory. With one, the merge runs in the slot
//! and the copy in the main folder (the current directory, synced to the merge revision, or to LATEST when it is
//! already past it: it only moves forward), both under the main-folder lock ([`slots::main_lock`]); then the lease is freed and `TRACKER_SLOT_SWEEP`, when set, runs on the slot's
//! `target`. A copy git already holds skips the lock and only frees the lease.

use std::io::Write;
use std::path::Path;

use serde_json::{json, Value};

use crate::args::{self, Args};
use crate::git::{from_top, is_copy, task_commits, GitRunner, TaskLog};
use crate::http::Session;
use crate::items::on_behalf_of;
use crate::lore::{self, Runner};
use crate::lore_steps::{stopped, LoreSteps};
use crate::mr::{self, MergeStop, Merged, Signature};
use crate::routes::route;
use crate::slots::{self, MainFolder};
use crate::step::{self, StepState, EXIT_CONFLICT, EXIT_COPY_BLOCKED, EXIT_PUSH_REFUSED, EXIT_WRONG_BRANCH};
use crate::step_submit::{one_line, own_claim_model, saved_baseline, signing_agent, StepBranches};
use crate::{emit, session, Ctx, Fail};

/// Lore's exit codes for a push the remote refused because the branch moved on it (`BranchAdvanced` 41, `Divergent` 42,
/// lore-base/src/error.rs:263-268).
const PUSH_MOVED: [i32; 2] = [41, 42];

/// Lore's exit code for a sync an incoming change to a locally modified file refused; it changed nothing.
const SYNC_DIRTY: i32 = 44;

fn text(value: &Value, name: &str) -> String {
    value[name].as_str().unwrap_or_default().to_string()
}

fn events(output: &str) -> Vec<Value> {
    output
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect()
}

fn unreadable(words: &[&str], what: &str) -> Fail {
    Fail::failed(format!("`lore {}` printed {what}: cannot read it", words.join(" ")))
}

fn lore_json(steps: &LoreSteps, words: &[&str]) -> Result<Vec<Value>, Fail> {
    let (code, stdout) = steps.capture(words)?;
    if code != 0 {
        return Err(Fail::failed(format!("`lore {}` exited {code}", words.join(" "))));
    }
    let events = events(&stdout);
    if !events
        .iter()
        .any(|event| event["tagName"] == "complete" && event["data"]["status"] == 0)
    {
        return Err(unreadable(words, "no successful complete event"));
    }
    Ok(events)
}

/// A merge revision as `lore --json revision info` prints it.
pub(crate) struct Revision {
    pub(crate) number: i64,
    pub(crate) first_parent: String,
    /// The merged side: the source head the merge took; empty when the revision has one parent.
    pub(crate) second_parent: String,
    pub(crate) message: String,
}

pub(crate) fn revision_info(steps: &LoreSteps, revision: &str) -> Result<Revision, Fail> {
    let words = ["--json", "revision", "info", revision];
    let events = lore_json(steps, &words)?;
    let info = events
        .iter()
        .find(|event| event["tagName"] == "revisionInfo")
        .ok_or_else(|| unreadable(&words, "no revisionInfo"))?;
    let first_parent = info["data"]["parent"][0]
        .as_str()
        .filter(|parent| !parent.is_empty())
        .ok_or_else(|| unreadable(&words, "no parent"))?;
    let message = events
        .iter()
        .filter(|event| event["tagName"] == "metadata" && event["data"]["key"] == "message")
        .find_map(|event| event["data"]["value"]["data"].as_str())
        .ok_or_else(|| unreadable(&words, "no message"))?;
    let second_parent = info["data"]["parent"][1].as_str().unwrap_or_default().to_string();
    Ok(Revision {
        number: info["data"]["revisionNumber"].as_i64().unwrap_or(0),
        first_parent: first_parent.to_string(),
        second_parent,
        message: message.to_string(),
    })
}

/// The files `revision` changes against `parent` (`lore --json revision diff`): each path that is a file on either side,
/// and the old path of a move; directory entries are left out, so `git add` never takes a whole directory.
pub(crate) fn revision_paths(steps: &LoreSteps, parent: &str, revision: &str) -> Result<Vec<String>, Fail> {
    let words = ["--json", "revision", "diff", parent, "--target", revision];
    let mut paths = Vec::new();
    for event in lore_json(steps, &words)?
        .iter()
        .filter(|event| event["tagName"] == "revisionDiffFile")
    {
        let data = &event["data"];
        let (Some(path), Some(old), Some(new)) = (
            data["path"].as_str(),
            data["oldIsFile"].as_i64(),
            data["newIsFile"].as_i64(),
        ) else {
            return Err(unreadable(
                &words,
                &format!("a revisionDiffFile without path, oldIsFile or newIsFile: {data}"),
            ));
        };
        if old == 1 || new == 1 {
            paths.push(path.to_string());
        }
        if let Some(from) = data["fromPath"].as_str().filter(|from| !from.is_empty()) {
            paths.push(from.to_string());
        }
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The paths `git status --porcelain -z` shows staged: the index column is neither blank nor `?`/`!`; a rename or copy
/// counts both its paths.
fn staged(git: &dyn GitRunner) -> Result<Vec<String>, Fail> {
    let output = git.run(&["status", "--porcelain", "-z"])?;
    let mut entries = output.split('\0').filter(|entry| !entry.is_empty());
    let mut paths = Vec::new();
    while let Some(entry) = entries.next() {
        let (Some(index), Some(path)) = (entry.chars().next(), entry.get(3..)) else {
            return Err(Fail::failed(format!(
                "`git status --porcelain -z` printed an entry it cannot read: {entry:?}"
            )));
        };
        let staged = !matches!(index, ' ' | '?' | '!');
        if staged {
            paths.push(path.to_string());
        }
        if matches!(index, 'R' | 'C') {
            if let Some(from) = entries.next() {
                paths.push(from.to_string());
            }
        }
    }
    Ok(paths)
}

/// The name of branch `id`, the id itself when Lore names none.
/// The working copy's branch id and revision number, with the status event they come from.
fn folder_status(steps: &LoreSteps) -> Result<(String, i64, Value), Fail> {
    let words = ["--json", "status"];
    let events = lore_json(steps, &words)?;
    let status = events
        .into_iter()
        .find(|event| event["tagName"] == "repositoryStatusRevision")
        .ok_or_else(|| unreadable(&words, "no repositoryStatusRevision"))?;
    Ok((
        text(&status["data"], "branch"),
        status["data"]["revisionNumber"].as_i64().unwrap_or(0),
        status,
    ))
}

fn branch_name(steps: &LoreSteps, id: &str) -> Result<String, Fail> {
    Ok(steps.info(id)?.1.unwrap_or_else(|| id.to_string()))
}

/// Refuses a copy from a working copy that is not on the target exactly at the merge revision `info`: git would take
/// the files as the working copy holds them, so a later revision would copy later steps' edits with this one.
/// With `later`, a working copy past the merge revision passes: the main folder synced to LATEST because it had already
/// moved past the merge.
fn on_merge(steps: &LoreSteps, key: &str, target: &str, info: &Revision, later: bool) -> Result<(), Fail> {
    let (branch, number, status) = folder_status(steps)?;
    if branch != target {
        let name = branch_name(steps, target)?;
        return Err(Fail::Step {
            code: EXIT_WRONG_BRANCH,
            state: "wrong-branch".to_string(),
            next: Some(format!("tracker lore -- branch switch {name}")),
            message: format!("{key}: the working copy is on {}, not on the merge's target {name}: switch to it, then `tracker step finish {key}`", text(&status["data"], "branchName")),
        });
    }
    let name = text(&status["data"], "branchName");
    let name = if name.is_empty() { target.to_string() } else { name };
    if number < info.number {
        return Err(Fail::Step {
            code: EXIT_WRONG_BRANCH,
            state: "behind-merge".to_string(),
            next: Some(format!("tracker lore -- sync {name}@LATEST")),
            message: format!("{key}: the working copy is at revision {number}, before the merge revision {}: sync, then `tracker step finish {key}`", info.number),
        });
    }
    if number > info.number && !later {
        return Err(Fail::Step {
            code: EXIT_WRONG_BRANCH,
            state: "after-merge".to_string(),
            next: Some(format!("tracker lore -- sync {name}@{}", info.number)),
            message: format!(
                "{key}: the working copy is at revision {number}, after the merge revision {}: the copy would take the later revisions' edits. Sync to the merge revision, `tracker step finish {key}`, then `tracker lore -- sync {name}@LATEST`",
                info.number
            ),
        });
    }
    Ok(())
}

/// Refuses to copy a revision that is not the merge of the request's source: its message must start with "Merge " and
/// its second parent must be the reviewed source head. A revision recorded after a refused push and its recovery is
/// the case this guards; that recovery is untested (lore-merge-request, Implementer step 6).
fn is_merge_of(key: &str, merge_request: &Value, revision: &str, info: &Revision) -> Result<(), Fail> {
    let head = text(merge_request, "source_head");
    let subject = info.message.lines().next().unwrap_or_default();
    if subject.starts_with("Merge ") && !head.is_empty() && info.second_parent == head {
        return Ok(());
    }
    Err(Fail::failed(format!(
        "{key}: revision {revision} is not the merge of !{}'s source (subject {subject:?}, second parent {:?}, reviewed head {head}): nothing copied. If it comes from a refused-push recovery, that recovery is untested: stop and report",
        merge_request["number"].as_i64().unwrap_or(0),
        info.second_parent
    )))
}

fn merge_stopped(stop: MergeStop, key: &str, steps: &LoreSteps, target: &str) -> Fail {
    match stop {
        MergeStop::Conflict { target, before } => Fail::Step {
            code: EXIT_CONFLICT,
            state: "merge-conflict".to_string(),
            next: None,
            message: format!(
                "{key}: the merge has conflicts ({target} is still at {before}): nothing was pushed: stop and report, do not resolve it by hand"
            ),
        },
        MergeStop::Push { code } if PUSH_MOVED.contains(&code) => {
            let name = branch_name(steps, target).unwrap_or_else(|_| target.to_string());
            let (lore, place, resolve) = match &steps.dir {
                Some(slot) => (
                    format!("tracker lore -- --repository {}", slot.display()),
                    format!("in the slot {}", slot.display()),
                    format!(
                        "with the slot as the working directory (`cd {}` first: `lore stage` paths resolve against the cwd)",
                        slot.display()
                    ),
                ),
                None => ("tracker lore --".to_string(), "locally".to_string(), "there".to_string()),
            };
            Fail::Step {
                code: EXIT_PUSH_REFUSED,
                state: "push-refused".to_string(),
                next: Some(format!("{lore} sync {name}@LATEST")),
                message: format!(
                    "{key}: the merge is committed {place} but the push was refused (lore exited {code}): {name} moved. \
                     Do not rerun the merge: `{lore} sync {name}@LATEST`, resolve any conflicts and commit {resolve}, `{lore} push`, \
                     then `tracker step finish {key}`. The recovery is untested: if sync drops the local merge commit, stop and report"
                ),
            }
        }
        stop => stop.into_fail(),
    }
}

/// The merge revision `revision` of `merge_request`, read in `steps` and checked to be the merge of its source.
fn merge_of(steps: &LoreSteps, key: &str, merge_request: &Value, revision: &str) -> Result<(String, Revision), Fail> {
    if revision.is_empty() {
        return Err(Fail::failed(format!(
            "{key}: merge request !{} is merged but names no merge revision",
            merge_request["number"].as_i64().unwrap_or(0)
        )));
    }
    let info = revision_info(steps, revision)?;
    is_merge_of(key, merge_request, revision, &info)?;
    Ok((revision.to_string(), info))
}

/// The sha of `key`'s git copy of the merge with `message`, if git holds one.
fn copy_sha(git: &dyn GitRunner, key: &str, message: &str) -> Result<Option<String>, Fail> {
    Ok(task_commits(git, key)?
        .into_iter()
        .find(|(_, held)| is_copy(held, message))
        .map(|(sha, _)| sha))
}

/// Refuses a main folder that is not both the Lore working copy and the git toplevel.
fn main_folder(main: &dyn MainFolder, key: &str) -> Result<(), Fail> {
    let dir = main.dir()?;
    if dir.join(".lore").exists() && dir.join(".git").exists() {
        return Ok(());
    }
    Err(Fail::Step {
        code: EXIT_WRONG_BRANCH,
        state: "not-main-folder".to_string(),
        next: None,
        message: format!(
            "{key}: {} is not the main folder: it must hold `.lore` and be the git toplevel; run `tracker step finish {key}` there",
            dir.display()
        ),
    })
}

/// Syncs the main folder `folder` to revision `number` of `target`, the merge, or to LATEST when the folder is already
/// past it (true): the main folder only moves forward. A folder on another branch is 111 before any sync: a sync onto
/// the target could land behind a later copied merge and would pull a step working there off its branch. A sync
/// refused over local edits is 140.
fn sync_main(steps: &LoreSteps, folder: &Path, key: &str, target: &str, number: i64) -> Result<bool, Fail> {
    let (branch, at_now, status) = folder_status(steps)?;
    if branch != target {
        let name = branch_name(steps, target)?;
        return Err(Fail::Step {
            code: EXIT_WRONG_BRANCH,
            state: "wrong-branch".to_string(),
            next: None,
            message: format!(
                "{key}: the main folder {} is on {}, not on the merge's target {name}: nothing was synced; the merge is pushed. \
                 Once no step works on that branch there, switch the folder to {name}, then `tracker step finish {key}`",
                folder.display(),
                text(&status["data"], "branchName")
            ),
        });
    }
    let later = at_now > number;
    let at = if later {
        format!("{target}@LATEST")
    } else {
        format!("{target}@{number}")
    };
    let words = ["sync", at.as_str()];
    match steps.run_code(&words)? {
        0 => Ok(later),
        SYNC_DIRTY => Err(Fail::Step {
            code: EXIT_COPY_BLOCKED,
            state: "main-folder-dirty".to_string(),
            next: None,
            message: format!(
                "{key}: the main folder has local edits to files the merge changes: commit or move them, then `tracker step finish {key}`; the merge is pushed"
            ),
        }),
        code => Err(stopped(&words, code)),
    }
}

/// The commands `finish` runs through: Lore, git and the main folder.
pub(crate) struct Runs<'a> {
    pub(crate) runner: &'a dyn Runner,
    pub(crate) git: &'a dyn GitRunner,
    pub(crate) main: &'a dyn MainFolder,
}

/// `tracker step finish <item> --co-author <who>`: the last command of a step.
pub fn finish(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    err: &mut dyn Write,
    runner: &dyn Runner,
    git: &dyn GitRunner,
) -> Result<(), Fail> {
    let runs = Runs {
        runner,
        git,
        main: &slots::Cwd,
    };
    finish_with(ctx, args, rest, out, err, &runs)
}

pub(crate) fn finish_with(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    err: &mut dyn Write,
    runs: &Runs,
) -> Result<(), Fail> {
    let (runner, git) = (runs.runner, runs.git);
    args.only(&["co-author", "override", "agent", "on-behalf-of"])?;
    let key = args::one_word(rest, "an item key")?;
    let co_author = one_line(args, "co-author")?.ok_or_else(|| {
        Fail::usage("`step finish` needs --co-author \"<Name> <email>\": the Co-Authored-By line of the git copy")
    })?;
    let reason = args.value("override")?;
    let session = Session::open(ctx)?;
    let lease = slots::leased(session.store(), key)?;
    let steps = LoreSteps {
        runner,
        program: lore::program(ctx),
        token: lore::token(ctx)?,
        dir: None,
    };
    let in_slot = LoreSteps {
        runner,
        program: steps.program.clone(),
        token: steps.token.clone(),
        dir: lease.as_ref().map(|lease| lease.path.clone()),
    };
    let step = step::compute(&session, key, &TaskLog(git), &StepBranches(&in_slot))?;
    let key = step.key.clone();
    let view = step.view.clone().unwrap_or(Value::Null);
    let merge_request = &view["merge_request"];
    let already_merged = text(merge_request, "state") == "merged";
    let mergeable = match step.state {
        StepState::MergeAllowed => true,
        StepState::WaitingForReview | StepState::ChangesRequested => reason.is_some(),
        _ => false,
    };
    if !already_merged && !mergeable {
        return Err(step.refusal().unwrap_or_else(|| {
            Fail::failed(format!(
                "{}: nothing to finish; next {}",
                step.message(),
                step.next().as_deref().unwrap_or("none")
            ))
        }));
    }

    let target = text(merge_request, "target_branch");
    let known = if already_merged {
        Some(merge_of(
            &in_slot,
            &key,
            merge_request,
            &text(merge_request, "merge_revision"),
        )?)
    } else {
        None
    };
    let copied_before = match (&lease, &known) {
        (Some(_), Some((_, info))) => copy_sha(git, &key, &info.message)?,
        _ => None,
    };
    let lock = match &lease {
        Some(_) if copied_before.is_none() => {
            main_folder(runs.main, &key)?;
            Some(runs.main.lock(session.store(), &format!("step finish {key}"), err)?)
        }
        _ => None,
    };

    let merged: Option<Merged> = if already_merged {
        None
    } else {
        let model = own_claim_model(&session, &key)?;
        let agent = match one_line(args, "agent")? {
            Some(agent) => agent,
            None => {
                let stem = session::key(ctx.env)
                    .ok_or_else(|| Fail::usage("no session key to read the baseline's agent: pass `--agent <type>`"))?
                    .stem();
                signing_agent(args, &saved_baseline(&session, &stem, &key)?, &key)?
            }
        };
        let mr_session = mr::own_session(ctx)?;
        let view = mr::allowed(&mr_session, &text(merge_request, "id"), view.clone(), reason)?;
        let signature = Signature {
            task: &key,
            agent: &agent,
            model: &model,
        };
        Some(
            mr::merge_view(ctx, runner, in_slot.dir.as_deref(), &view, &signature)
                .map_err(|stop| merge_stopped(stop, &key, &in_slot, &target))?,
        )
    };
    let (revision, info) = match known {
        Some(known) => known,
        None => {
            let revision = merged
                .as_ref()
                .map(|merged| merged.revision.clone())
                .unwrap_or_default();
            merge_of(&in_slot, &key, merge_request, &revision)?
        }
    };
    let message = merged
        .as_ref()
        .map_or(info.message.clone(), |merged| merged.message.clone());
    let copy = lore::with_trailers(&message, &[("Co-Authored-By", co_author.as_str())]);

    let found = match &lease {
        Some(_) => copied_before,
        None => copy_sha(git, &key, &message)?,
    };
    let (sha, paths, copied_now) = match found {
        Some(sha) => (sha, Vec::new(), false),
        None => {
            if lease.is_some() {
                let later = sync_main(&steps, &runs.main.dir()?, &key, &target, info.number)?;
                on_merge(&steps, &key, &target, &info, later)?;
            } else if merged.is_none() {
                on_merge(&steps, &key, &target, &info, false)?;
            }
            let paths = revision_paths(&steps, &info.first_parent, &revision)?;
            if paths.is_empty() {
                return Err(Fail::failed(format!(
                    "{key}: merge revision {revision} changes no file: nothing to copy"
                )));
            }
            let foreign: Vec<String> = staged(git)?.into_iter().filter(|path| !paths.contains(path)).collect();
            if !foreign.is_empty() {
                return Err(Fail::Step {
                    code: EXIT_COPY_BLOCKED,
                    state: "staged-outside".to_string(),
                    next: None,
                    message: format!("{key}: staged changes outside the merge's files ({}): unstage them, then `tracker step finish {key}`", foreign.join(", ")),
                });
            }
            let pathspecs: Vec<String> = paths.iter().map(|path| from_top(path)).collect();
            let mut add = vec!["add", "--"];
            add.extend(pathspecs.iter().map(String::as_str));
            git.run(&add)?;
            let mut commit = vec!["commit", "--cleanup=verbatim", "-m", copy.as_str(), "--"];
            commit.extend(pathspecs.iter().map(String::as_str));
            git.run(&commit)?;
            let sha = copy_sha(git, &key, &message)?.ok_or_else(|| {
                Fail::failed(format!(
                    "{key}: git committed the copy but `git log` finds no commit with its message"
                ))
            })?;
            (sha, paths, true)
        }
    };
    drop(lock);
    if let Some(lease) = &lease {
        slots::free(session.store(), &key)?;
        slots::sweep(ctx.env, runner, &lease.path, err);
    }

    let state = if text(&step.item, "state") == "done" {
        StepState::Done
    } else {
        StepState::Merged
    };
    let number = merge_request["number"].as_i64().unwrap_or(0);
    let event = json!({
        "command": "finish",
        "exit_code": 0,
        "state": state.name(),
        "detail": {
            "merge_request": { "id": text(merge_request, "id"), "number": number },
            "merged": merged.is_some(),
            "merge_revision": revision,
            "revision_number": info.number,
            "sha": sha,
            "copied": copied_now,
            "paths_total": paths.len(),
        },
        "extensions": [],
        "model": lore::trailer_value(&message, "Model").unwrap_or_default(),
        "on_behalf_of": on_behalf_of(ctx, args, &session)?,
    });
    if let Err(fail) = session.call(route("tracker.recordStepEvent"), &[("key", &key)], Some(&event)) {
        let _ = writeln!(
            err,
            "tracker: warning: the finish event of {key} was not recorded: {}",
            fail.message()
        );
    }
    let next = state.next(&key);
    let mut rendered = match &merged {
        Some(merged) => format!(
            "{key}: merged !{number} into {} at revision {} ({revision}) and pushed",
            merged.target, info.number
        ),
        None => format!(
            "{key}: merge request !{number} was already merged at revision {} ({revision})",
            info.number
        ),
    };
    if copied_now {
        rendered.push_str(&format!("\ncopied {} files to git as {sha}", paths.len()));
    } else {
        rendered.push_str(&format!("\nalready copied to git as {sha}"));
    }
    rendered.push_str(&format!(
        "\nstate  {}\nnext  {}",
        state.name(),
        next.as_deref().unwrap_or("none")
    ));
    let document = json!({
        "task": key,
        "state": state.name(),
        "merge_request": text(merge_request, "id"),
        "number": number,
        "merged": merged.is_some(),
        "merge_revision": revision,
        "revision_number": info.number,
        "sha": sha,
        "copied": copied_now,
        "paths": paths,
        "next": next,
    });
    emit(ctx, out, &rendered, &document)
}

#[cfg(test)]
#[path = "step_finish_tests.rs"]
mod step_finish_tests;
