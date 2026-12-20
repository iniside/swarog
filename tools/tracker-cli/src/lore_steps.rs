//! The Lore CLI as the profile's agent, one command at a time, and the readers of the `lore branch info`
//! output; `tracker mr` and `tracker step` both run Lore through it.

use std::path::PathBuf;

use crate::lore::{Runner, REMOVED_VARS, TOKEN_VAR};
use crate::Fail;

/// The Lore CLI as the profile's agent, one command at a time; a non-zero exit stops the sequence.
pub(crate) struct LoreSteps<'a> {
    pub(crate) runner: &'a dyn Runner,
    pub(crate) program: String,
    /// The profile's Lore token; None runs Lore with the operator's own credentials: no token variable is set and
    /// the operator's environment stays as it is.
    pub(crate) token: Option<String>,
    /// The process cwd for Lore (None: inherit).
    pub(crate) dir: Option<PathBuf>,
}

impl LoreSteps<'_> {
    pub(crate) fn env(&self) -> Vec<(&str, &str)> {
        self.token.iter().map(|token| (TOKEN_VAR, token.as_str())).collect()
    }

    pub(crate) fn removed(&self) -> &'static [&'static str] {
        match self.token {
            Some(_) => REMOVED_VARS,
            None => &[],
        }
    }

    pub(crate) fn capture(&self, words: &[&str]) -> Result<(i32, String), Fail> {
        let args: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        self.runner
            .capture(&self.program, &args, &self.env(), self.removed(), self.dir.as_deref())
    }

    pub(crate) fn run_code(&self, words: &[&str]) -> Result<i32, Fail> {
        let args: Vec<String> = words.iter().map(|word| word.to_string()).collect();
        self.runner
            .run(&self.program, &args, &self.env(), self.removed(), self.dir.as_deref())
    }

    pub(crate) fn run(&self, words: &[&str]) -> Result<(), Fail> {
        match self.run_code(words)? {
            0 => Ok(()),
            code => Err(stopped(words, code)),
        }
    }

    /// The Latest revision `lore branch info <branch>` prints; a missing line is a refusal.
    pub(crate) fn latest(&self, branch: &str) -> Result<String, Fail> {
        self.info(branch).map(|(latest, _)| latest)
    }

    /// The Latest revision and, when printed, the branch name of `lore branch info <branch>`.
    pub(crate) fn info(&self, branch: &str) -> Result<(String, Option<String>), Fail> {
        let words = ["branch", "info", branch];
        let (code, stdout) = self.capture(&words)?;
        if code != 0 {
            return Err(stopped(&words, code));
        }
        let latest = latest_line(&stdout)
            .ok_or_else(|| Fail::failed(format!("`lore branch info {branch}` printed no Latest line")))?;
        Ok((latest, name_line(&stdout)))
    }

    /// The id of branch `name` from `lore branch info <name>`; an id is returned as given.
    pub(crate) fn id(&self, name: &str) -> Result<String, Fail> {
        if is_lore_id(name) {
            return Ok(name.to_string());
        }
        self.find(name)?.ok_or_else(|| {
            Fail::failed(format!(
                "unknown branch {name}: `lore branch info {name}` exited {LORE_NOT_FOUND}"
            ))
        })
    }

    /// The id of branch `name` from `lore branch info <name>`; none when Lore knows no such branch.
    pub(crate) fn find(&self, name: &str) -> Result<Option<String>, Fail> {
        let args: Vec<String> = ["branch", "info", name].map(String::from).to_vec();
        let (code, stdout, stderr) =
            self.runner
                .capture_all(&self.program, &args, &self.env(), self.removed(), self.dir.as_deref())?;
        match code {
            0 => {}
            LORE_NOT_FOUND => return Ok(None),
            _ => {
                return Err(Fail::failed(format!(
                    "cannot resolve branch {name}: `lore branch info {name}` exited {code}{}",
                    if stderr.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", stderr.trim_end())
                    }
                )))
            }
        }
        id_line(&stdout)
            .map(Some)
            .ok_or_else(|| Fail::failed(format!("`lore branch info {name}` printed no ID line")))
    }
}

/// Lore's exit code for `NotFound` (lore-base/src/error.rs:416 at v0.16.0, `#[ffi_code(79)]`).
pub(crate) const LORE_NOT_FOUND: i32 = 79;

pub(crate) fn stopped(words: &[&str], code: i32) -> Fail {
    Fail::failed(format!(
        "`lore {}` exited {code}; the merge stopped there",
        words.join(" ")
    ))
}

/// The value of the `  Latest: <revision>` line of `lore branch info` (lore-client
/// src/cli/commands/branch.rs:746-751, v0.16.0), its colour codes removed; `Remote Latest:` is not it.
pub(crate) fn latest_line(output: &str) -> Option<String> {
    output
        .lines()
        .map(without_escapes)
        .find_map(|line| {
            line.trim()
                .strip_prefix("Latest:")
                .map(|value| value.trim().to_string())
        })
        .filter(|value| !value.is_empty())
}

/// The branch name of the `Branch <name>` line `lore branch info` prints first (lore-client
/// src/cli/commands/branch.rs:733-739, v0.16.0), its colour codes removed.
pub(crate) fn name_line(output: &str) -> Option<String> {
    output
        .lines()
        .map(without_escapes)
        .find_map(|line| line.strip_prefix("Branch ").map(|value| value.trim().to_string()))
        .filter(|value| !value.is_empty())
}

/// The value of the `  ID: <id>` line of `lore branch info`, its colour codes removed, when it is a Lore id.
pub(crate) fn id_line(output: &str) -> Option<String> {
    output
        .lines()
        .map(without_escapes)
        .find_map(|line| line.trim().strip_prefix("ID:").map(|value| value.trim().to_string()))
        .filter(|value| is_lore_id(value))
}

/// A Lore id as `--source`, `--target` and `--repo` take them: 32 lowercase hex.
pub(crate) fn is_lore_id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The line without its ANSI CSI sequences (`ESC [ ... letter`).
pub(crate) fn without_escapes(line: &str) -> String {
    let mut kept = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            kept.push(c);
        } else if chars.next() == Some('[') {
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    kept
}
