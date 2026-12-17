//! The git commands the step commands run in the checkout: `status`, `add`, `commit` and `log`, nothing else.

use std::path::Path;
use std::process::Command;

use crate::step::GitLog;
use crate::Fail;

/// git in the checkout, one command at a time: its stdout when it exits 0, else a failure with its stderr.
pub trait GitRunner {
    fn run(&self, args: &[&str]) -> Result<String, Fail>;
}

/// `git` in `dir`, the current directory when none.
pub struct Git<'a>(pub Option<&'a Path>);

const COMMANDS: [&str; 4] = ["status", "add", "commit", "log"];

impl GitRunner for Git<'_> {
    fn run(&self, args: &[&str]) -> Result<String, Fail> {
        let verb = args.first().copied().unwrap_or_default();
        if !COMMANDS.contains(&verb) {
            return Err(Fail::failed(format!(
                "git {verb}: the step commands run only git {}",
                COMMANDS.join(", ")
            )));
        }
        let mut command = Command::new("git");
        if let Some(dir) = self.0 {
            command.current_dir(dir);
        }
        let output = command
            .args(args)
            .output()
            .map_err(|err| Fail::failed(format!("git {verb}: {err}")))?;
        if !output.status.success() {
            return Err(Fail::failed(format!(
                "git {verb} exited {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

impl GitLog for Git<'_> {
    fn messages(&self, key: &str) -> Result<Vec<String>, Fail> {
        TaskLog(self).messages(key)
    }
}

/// The task's commits through any [`GitRunner`].
pub struct TaskLog<'a>(pub &'a dyn GitRunner);

impl GitLog for TaskLog<'_> {
    fn messages(&self, key: &str) -> Result<Vec<String>, Fail> {
        Ok(task_commits(self.0, key)?
            .into_iter()
            .map(|(_, message)| message)
            .collect())
    }
}

/// (sha, message trimmed) of every commit of the history whose message holds `Task: <key>` (any case), however old, newest first.
pub fn task_commits(git: &dyn GitRunner, key: &str) -> Result<Vec<(String, String)>, Fail> {
    let grep = format!("--grep=Task: {key}");
    let text = git.run(&[
        "log",
        "--fixed-strings",
        "--regexp-ignore-case",
        &grep,
        "--format=%x00%H%n%B",
    ])?;
    Ok(text
        .split('\0')
        .filter_map(|commit| commit.trim_start().split_once('\n'))
        .map(|(sha, message)| (sha.trim().to_string(), message.trim().to_string()))
        .filter(|(sha, message)| !sha.is_empty() && !message.is_empty())
        .collect())
}

/// `path` as a git pathspec from the top of the checkout, taken literally: Lore paths and `git status --porcelain`
/// paths are relative to the repository root, whatever folder git runs in.
pub fn from_top(path: &str) -> String {
    format!(":(top,literal){path}")
}

/// `message` as the merge message it copies, for comparing: git's whitespace cleanup (trailing whitespace off each
/// line, runs of blank lines folded to one, leading and trailing blank lines dropped), with every `Co-Authored-By`
/// line left out.
fn merge_part(message: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in message.lines().map(str::trim_end) {
        if line.trim_start().to_ascii_lowercase().starts_with("co-authored-by:") {
            continue;
        }
        if line.is_empty() && matches!(lines.last(), None | Some(&"")) {
            continue;
        }
        lines.push(line);
    }
    while lines.last() == Some(&"") {
        lines.pop();
    }
    lines.join("\n")
}

/// Whether the git commit message `held` is the copy of the merge revision whose message is `merge`: the whole message
/// matches once both lose their `Co-Authored-By` lines and pass git's whitespace cleanup, so a copy committed without
/// `--cleanup=verbatim` still counts. The one "copied" rule of `step status` and `step finish`.
pub fn is_copy(held: &str, merge: &str) -> bool {
    merge_part(held) == merge_part(merge)
}

#[cfg(test)]
#[path = "git_tests.rs"]
mod git_tests;
