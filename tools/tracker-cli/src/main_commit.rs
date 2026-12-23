//! `tracker main commit --message-file <f> --paths-file <f>`: the main session's commit of named paths, to git and then to
//! Lore, in the main folder under the main-folder lock. A git commit among HEAD's last first-parent commits with the
//! file's message counts as made, and only the Lore part runs.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::args::{self, Args};
use crate::config::Store;
use crate::git::{changes, first_parent_with_message, from_top, staged, Git, GitRunner};
use crate::lore::{self, Runner};
use crate::lore_steps::LoreSteps;
use crate::slots::{self, Cwd, MainFolder};
use crate::step::{EXIT_COPY_BLOCKED, EXIT_LORE_UNFINISHED, EXIT_NOT_CHANGED};
use crate::step_finish::{on_branch, push_refused, revision_info, PUSH_MOVED};
use crate::{Ctx, Fail};

const USAGE: &str = "usage: tracker main commit --message-file <file> --paths-file <file>";

/// The Lore binary and the token it runs with (None: the operator's own credentials).
pub(crate) struct LoreRun<'a> {
    pub(crate) runner: &'a dyn Runner,
    pub(crate) program: &'a str,
    pub(crate) token: Option<&'a str>,
}

/// What the files name: the message as written and the paths relative to the main folder.
pub(crate) struct Request {
    pub(crate) message_file: PathBuf,
    pub(crate) paths_file: PathBuf,
    pub(crate) message: String,
    pub(crate) paths: Vec<String>,
}

/// `main commit` in the process cwd, the main folder.
pub fn main_commit(
    ctx: &Ctx,
    args: &Args,
    rest: &[&str],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Fail> {
    args.only(&["message-file", "paths-file"])?;
    args::no_words(rest)?;
    let message_file = args.value("message-file")?.ok_or_else(|| Fail::usage(USAGE))?;
    let paths_file = args.value("paths-file")?.ok_or_else(|| Fail::usage(USAGE))?;
    let dir = Cwd.dir()?;
    let request = read_request(&dir, Path::new(message_file), Path::new(paths_file))?;
    let store = ctx.store()?;
    let program = lore::program(ctx);
    let lore = LoreRun {
        runner: &lore::Process,
        program: &program,
        token: None,
    };
    commit(&store, &Cwd, &Git(Some(&dir)), &lore, &request, out, err)
}

/// Reads and checks both files before anything runs.
pub(crate) fn read_request(dir: &Path, message_file: &Path, paths_file: &Path) -> Result<Request, Fail> {
    let read = |file: &Path| fs::read_to_string(file).map_err(|err| Fail::failed(format!("{}: {err}", file.display())));
    let message = read(message_file)?;
    if message.trim().is_empty() {
        return Err(Fail::usage(format!("{}: the message is empty", message_file.display())));
    }
    let root = slash(dir);
    let mut paths = Vec::new();
    for line in read(paths_file)?.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let path = line.replace('\\', "/");
        let inside = path.len() > root.len()
            && path.is_char_boundary(root.len())
            && path[..root.len()].eq_ignore_ascii_case(&root)
            && path[root.len()..].starts_with('/');
        let relative = if inside {
            path[root.len() + 1..].to_string()
        } else if Path::new(&path).is_absolute() || path.starts_with('/') {
            return Err(Fail::usage(format!("{path}: not under the main folder {root}")));
        } else {
            path
        };
        if !paths.contains(&relative) {
            paths.push(relative);
        }
    }
    if paths.is_empty() {
        return Err(Fail::usage(format!("{}: no path to commit", paths_file.display())));
    }
    let absolute =
        |file: &Path| std::path::absolute(file).map_err(|err| Fail::failed(format!("{}: {err}", file.display())));
    Ok(Request {
        message_file: absolute(message_file)?,
        paths_file: absolute(paths_file)?,
        message,
        paths,
    })
}

/// On `main` only: the git part unless git already holds the commit, then the Lore part from where an earlier run
/// stopped, under one hold of the main-folder lock.
pub(crate) fn commit(
    store: &Store,
    main: &dyn MainFolder,
    git: &dyn GitRunner,
    lore: &LoreRun,
    request: &Request,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<i32, Fail> {
    slots::require_main_folder(main, "main commit", "tracker main commit")?;
    let dir = main.dir()?;
    // Held across git and Lore so a step finish cannot copy a merge between the two commits.
    let _lock = main.lock(store, "main commit", err)?;
    let steps = LoreSteps {
        runner: lore.runner,
        program: lore.program.to_string(),
        token: lore.token.map(str::to_string),
        dir: Some(dir.clone()),
    };
    let main_id = steps.id("main")?;
    let (_, status) = on_branch(&steps, &main_id, |on, name| {
        format!(
            "main commit: the main folder {} is on {on}, not on {name}: nothing was committed. \
             Once no step works on that branch there, switch the folder to {name}, then rerun `tracker main commit`",
            dir.display()
        )
    })?;
    let sha = match first_parent_with_message(git, &request.message)? {
        Some(sha) => {
            let _ = writeln!(
                out,
                "git commit {sha} already holds the message: only the Lore part runs"
            );
            sha
        }
        None => git_commit(git, request)?,
    };
    let head = status["data"]["revision"].as_str().unwrap_or_default();
    let ahead = status["data"]["isLocalAhead"].as_i64().unwrap_or(0) != 0;
    let holds = !head.is_empty() && same(&revision_info(&steps, head)?.message, &request.message);
    if holds && !ahead {
        let _ = writeln!(out, "already committed: git {sha}, Lore revision {head}");
        return Ok(0);
    }
    if holds {
        let _ = writeln!(
            out,
            "Lore revision {head} holds the message but is not pushed: only the push runs"
        );
        // A remote past the local head refuses this push whatever the rerun, so it is the push refusal, not a rerun.
        if status["data"]["isRemoteAhead"].as_i64().unwrap_or(0) != 0 {
            return Err(main_moved(&sha, "main is ahead of the local revision"));
        }
        lore_steps(&steps, &[vec!["push"]], request, &sha)?;
        let _ = writeln!(out, "committed: git {sha}, Lore pushed");
        return Ok(0);
    }
    let targets = slots_dir(store)?.join(format!("main-commit-{}.targets", std::process::id()));
    let listed: Vec<String> = request
        .paths
        .iter()
        .map(|path| format!("{}/{path}", slash(&dir)))
        .collect();
    fs::write(&targets, listed.join("\n") + "\n")
        .map_err(|err| Fail::failed(format!("{}: {err}", targets.display())))?;
    let listed = targets.display().to_string();
    let ran = lore_steps(
        &steps,
        &[
            vec!["sync", "main@LATEST"],
            // Staging is local work. Online, Lore can end while it renews an expired login and lose the refresh token.
            vec!["stage", "--targets", listed.as_str(), "--offline"],
            vec!["commit", request.message.as_str()],
            vec!["push"],
        ],
        request,
        &sha,
    );
    let _ = fs::remove_file(&targets);
    ran?;
    let _ = writeln!(out, "committed: git {sha}, Lore pushed");
    Ok(0)
}

fn git_commit(git: &dyn GitRunner, request: &Request) -> Result<String, Fail> {
    let status = git.run(&["status", "--porcelain", "-z", "--untracked-files=all"])?;
    let changed: Vec<String> = changes(&status)?
        .into_iter()
        .flat_map(|change| std::iter::once(change.path).chain(change.from))
        .collect();
    let unchanged: Vec<&str> = request
        .paths
        .iter()
        .filter(|path| !changed.contains(path))
        .map(String::as_str)
        .collect();
    if !unchanged.is_empty() {
        return Err(Fail::Step {
            code: EXIT_NOT_CHANGED,
            state: "not-changed".to_string(),
            next: None,
            message: format!("not changed in git: {}; nothing was committed", unchanged.join(", ")),
        });
    }
    let foreign: Vec<String> = staged(git)?
        .into_iter()
        .filter(|path| !request.paths.contains(path))
        .collect();
    if !foreign.is_empty() {
        return Err(Fail::Step {
            code: EXIT_COPY_BLOCKED,
            state: "staged-outside".to_string(),
            next: None,
            message: format!(
                "staged changes outside the paths file ({}): unstage them, then rerun `tracker main commit`; nothing was committed",
                foreign.join(", ")
            ),
        });
    }
    let pathspecs: Vec<String> = request.paths.iter().map(|path| from_top(path)).collect();
    let mut add = vec!["add", "--"];
    add.extend(pathspecs.iter().map(String::as_str));
    git.run(&add)?;
    let message_file = request.message_file.display().to_string();
    let mut commit = vec!["commit", "--cleanup=verbatim", "-F", message_file.as_str(), "--"];
    commit.extend(pathspecs.iter().map(String::as_str));
    git.run(&commit)?;
    first_parent_with_message(git, &request.message)?
        .ok_or_else(|| Fail::failed("git committed but `git log` finds no first-parent commit with the message"))
}

fn lore_steps(steps: &LoreSteps, words: &[Vec<&str>], request: &Request, sha: &str) -> Result<(), Fail> {
    for words in words {
        let code = steps.run_code(words)?;
        if words[0] == "push" && PUSH_MOVED.contains(&code) {
            return Err(main_moved(
                sha,
                &format!("the push was refused (lore exited {code}): main moved"),
            ));
        }
        if code != 0 {
            return Err(Fail::Step {
                code: EXIT_LORE_UNFINISHED,
                state: "lore-unfinished".to_string(),
                next: Some(format!(
                    "tracker main commit --message-file {} --paths-file {}",
                    request.message_file.display(),
                    request.paths_file.display()
                )),
                message: format!(
                    "`lore {}` exited {code}; git commit {sha} is made, the Lore commit is not finished: rerun the command, it goes on from there",
                    words[0]
                ),
            });
        }
    }
    Ok(())
}

/// The push refusal: a rerun repeats the refused push, so next is the sync recovery in the main folder.
fn main_moved(sha: &str, why: &str) -> Fail {
    push_refused(
        "tracker lore --",
        "main",
        format!(
            "git commit {sha} is made and the Lore revision is committed locally, but {why}. \
             Do not rerun `tracker main commit`, it would push again: `tracker lore -- sync main@LATEST`, resolve any conflicts \
             and commit in the main folder, then `tracker lore -- push`. The recovery is untested: if sync drops the local \
             revision, stop and report"
        ),
    )
}

fn same(held: &str, message: &str) -> bool {
    held.trim_end_matches(['\r', '\n']) == message.trim_end_matches(['\r', '\n'])
}

fn slots_dir(store: &Store) -> Result<PathBuf, Fail> {
    let dir = store.slots_dir();
    fs::create_dir_all(&dir).map_err(|err| Fail::failed(format!("{}: {err}", dir.display())))?;
    Ok(dir)
}

fn slash(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

#[cfg(test)]
#[path = "main_commit_tests.rs"]
mod main_commit_tests;
