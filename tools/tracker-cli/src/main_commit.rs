//! `tracker main commit --message-file <f> --paths-file <f>`: the main session's commit of named paths, to git and then to
//! Lore, in the main folder under the main-folder lock. A git commit among HEAD's last first-parent commits with the
//! file's message counts as made, and only the Lore part runs.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::args::{self, Args};
use crate::config::Store;
use crate::git::{changes, first_parent_with_message, from_top, staged, Git, GitRunner};
use crate::lore::{self, Runner, REMOVED_VARS, TOKEN_VAR};
use crate::slots::{self, Cwd, MainFolder};
use crate::step::EXIT_COPY_BLOCKED;
use crate::{Ctx, Fail};

const USAGE: &str = "usage: tracker main commit --message-file <file> --paths-file <file>";

/// The Lore binary and the profile's token it runs with.
pub(crate) struct LoreRun<'a> {
    pub(crate) runner: &'a dyn Runner,
    pub(crate) program: &'a str,
    pub(crate) token: &'a str,
}

/// What the files name: the message as written and the paths relative to the main folder.
pub(crate) struct Request {
    pub(crate) message_file: PathBuf,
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
    let store = Store::open(ctx.env)?;
    let token = lore::token(ctx)?;
    let program = lore::program(ctx);
    let lore = LoreRun {
        runner: &lore::Process,
        program: &program,
        token: &token,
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
    let message_file =
        std::path::absolute(message_file).map_err(|err| Fail::failed(format!("{}: {err}", message_file.display())))?;
    Ok(Request {
        message_file,
        message,
        paths,
    })
}

/// The git part unless git already holds the commit, then the Lore part, under one hold of the main-folder lock.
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
    let targets = slots_dir(store)?.join(format!("main-commit-{}.targets", std::process::id()));
    let listed: Vec<String> = request
        .paths
        .iter()
        .map(|path| format!("{}/{path}", slash(&dir)))
        .collect();
    fs::write(&targets, listed.join("\n") + "\n")
        .map_err(|err| Fail::failed(format!("{}: {err}", targets.display())))?;
    let ran = lore_part(lore, &dir, &targets, &request.message, &sha);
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
        return Err(Fail::usage(format!(
            "not changed in git: {}; nothing was committed",
            unchanged.join(", ")
        )));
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

fn lore_part(lore: &LoreRun, dir: &Path, targets: &Path, message: &str, sha: &str) -> Result<(), Fail> {
    let targets = targets.display().to_string();
    let steps: [Vec<&str>; 4] = [
        vec!["sync", "main@LATEST"],
        vec!["stage", "--targets", targets.as_str()],
        vec!["commit", message],
        vec!["push"],
    ];
    for words in steps {
        let words: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        let code = lore.runner.run(
            lore.program,
            &words,
            &[(TOKEN_VAR, lore.token)],
            REMOVED_VARS,
            Some(dir),
        )?;
        if code != 0 {
            return Err(Fail::failed(format!(
                "`lore {}` exited {code}; git commit {sha} is made, the Lore commit is not finished",
                words[0]
            )));
        }
    }
    Ok(())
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
