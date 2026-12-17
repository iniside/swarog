//! The Lore side: the `Target` the import loop writes to, and its one real implementation that
//! drives the `lore` CLI with the instance directory as its working directory.
//!
//! The event names and flags below are read from the Lore source (v0.16.0, serde of
//! `LoreEvent`: `{"tagName": "<camelCase variant>", "data": {...}}`, one JSON object per
//! line with the global `--json` flag). Lines marked REHEARSAL are behaviours still open that
//! the rehearsal against a throwaway Lore repository must confirm before the tool is trusted
//! on the real one: `history 1` on an empty branch, staging a deleted path whose directory is
//! gone, the first push of an empty clone, empty directories.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::git::Sha;

/// What `commit` did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Committed {
    Done,
    /// Nothing was staged: Lore sees no change.
    Nothing,
}

/// Where the import writes. The loop only talks to this trait.
pub(crate) trait Target {
    /// The sha in the newest Lore revision's `git-commit:` trailer; `None` for an empty branch.
    fn last_copied(&mut self) -> Result<Option<Sha>>;
    /// Whether Lore holds staged changes (the tool must be the only one staging). The disk is
    /// not looked at: the instance is the git checkout and is always ahead of Lore.
    fn has_staged(&mut self) -> Result<bool>;
    /// Stage exactly these instance-relative paths (a missing file stages its delete).
    /// `case_rename` is set when the paths hold a case-only rename.
    fn stage(&mut self, paths: &[String], case_rename: bool) -> Result<()>;
    fn commit(&mut self, message: &str) -> Result<Committed>;
    fn push(&mut self) -> Result<()>;
}

/// Drives `lore` with cwd = the instance.
pub(crate) struct LoreCli {
    dir: PathBuf,
}

impl LoreCli {
    pub(crate) fn new(dir: impl Into<PathBuf>) -> Self {
        LoreCli { dir: dir.into() }
    }

    /// Runs `lore <args>`; returns (success, stdout+stderr as text).
    fn run(&self, args: &[&str]) -> Result<(bool, String)> {
        let out = Command::new("lore")
            .current_dir(&self.dir)
            .args(args)
            .output()
            .with_context(|| format!("spawn lore {}", args.join(" ")))?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), text))
    }

    fn run_ok(&self, args: &[&str]) -> Result<String> {
        let (ok, text) = self.run(args)?;
        if !ok {
            bail!("lore {} failed: {}", args.join(" "), text.trim());
        }
        Ok(text)
    }
}

impl Target for LoreCli {
    fn last_copied(&mut self) -> Result<Option<Sha>> {
        let text = self.run_ok(&["--json", "history", "1"])?;
        parse_last_copied(&text)
    }

    fn has_staged(&mut self) -> Result<bool> {
        // No --scan: status then reports only what is staged in Lore, not disk vs the tip.
        let text = self.run_ok(&["--json", "status"])?;
        Ok(status_has_staged(&text))
    }

    fn stage(&mut self, paths: &[String], case_rename: bool) -> Result<()> {
        // The targets file lives outside the instance, so staging cannot see it.
        let file = std::env::temp_dir().join(format!("lore-import-targets-{}.txt", std::process::id()));
        let body = targets_body(&self.dir, paths)?;
        std::fs::write(&file, body).with_context(|| format!("write {}", file.display()))?;
        let file_arg = file.to_string_lossy().into_owned();
        // `--case rename` accepts a case-only rename (Lore source: FileStageCase Keep/Rename).
        let mut args = vec!["--json", "stage"];
        if case_rename {
            args.extend(["--case", "rename"]);
        }
        args.extend(["--targets", &file_arg]);
        let res = self.run_ok(&args);
        let _ = std::fs::remove_file(&file);
        let text = res?;
        if let Some(p) = stage_ignored_path(&text) {
            bail!("lore stage ignored the path {p:?}");
        }
        Ok(())
    }

    fn commit(&mut self, message: &str) -> Result<Committed> {
        let (ok, text) = self.run(&["commit", "--", message])?;
        if ok {
            return Ok(Committed::Done);
        }
        if is_nothing_staged(&text) {
            return Ok(Committed::Nothing);
        }
        bail!("lore commit failed: {}", text.trim())
    }

    fn push(&mut self) -> Result<()> {
        // REHEARSAL: whether the first push of an empty clone needs the branch named.
        self.run_ok(&["push"]).map(|_| ())
    }
}

/// The targets file body: Lore v0.16 resolves relative entries from the targets file's
/// directory (the temp dir), so each instance-relative path is joined onto the absolute instance
/// directory. `std::path::absolute` (not `canonicalize`) avoids `\\?\` verbatim prefixes.
fn targets_body(dir: &Path, paths: &[String]) -> Result<String> {
    let base = std::path::absolute(dir).with_context(|| format!("absolute {}", dir.display()))?;
    Ok(paths
        .iter()
        .map(|p| base.join(p).to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\n"))
}

/// One JSON event per non-empty line; lines that are not JSON objects (plain log text) are skipped.
fn events(text: &str) -> Vec<Value> {
    text.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
        .filter(|v| v.get("tagName").is_some())
        .collect()
}

fn tag(e: &Value) -> &str {
    e.get("tagName").and_then(Value::as_str).unwrap_or("")
}

/// The first string leaf of a JSON value.
fn first_string(v: &Value) -> Option<&str> {
    match v {
        Value::String(s) => Some(s),
        Value::Array(a) => a.iter().find_map(first_string),
        Value::Object(o) => o.values().find_map(first_string),
        _ => None,
    }
}

/// The `git-commit:` trailer of the newest revision in `lore --json history 1` output.
pub(crate) fn parse_last_copied(text: &str) -> Result<Option<Sha>> {
    let mut number: Option<u64> = None;
    let mut message: Option<String> = None;
    for e in events(text) {
        match tag(&e) {
            // The entry is {"tagName":"revisionHistoryEntry","data":{"revisionNumber":..}}.
            "revisionHistoryEntry" => {
                if number.is_some() {
                    break; // the second entry: only the newest is wanted
                }
                number = Some(e["data"]["revisionNumber"].as_u64().unwrap_or(0));
            }
            // The message is {"tagName":"metadata","data":{"key":"message","value":
            // {"tagName":"string","data":"<text>"}}} (lore-revision interface.rs).
            "metadata"
                if number.is_some() && message.is_none() && first_string(&e["data"]["key"]) == Some("message") =>
            {
                let value = &e["data"]["value"];
                match (value["tagName"].as_str(), value["data"].as_str()) {
                    (Some("string"), Some(s)) => message = Some(s.to_string()),
                    _ => bail!(
                        "the message metadata of revision {} is not a string: {value}",
                        number.unwrap_or(0)
                    ),
                }
            }
            _ => {}
        }
    }
    // REHEARSAL: `history 1` on an empty branch (assumed: no entry event, so None).
    let Some(n) = number else { return Ok(None) };
    let message = message.unwrap_or_default();
    trailer_sha(&message, n).map(Some)
}

/// The sha in a Lore message's `git-commit:` trailer line; an error when there is none.
pub(crate) fn trailer_sha(message: &str, revision: u64) -> Result<Sha> {
    match message.lines().rev().find_map(|l| l.strip_prefix("git-commit:")) {
        Some(sha) => Sha::parse(sha),
        None => bail!("the Lore branch has a commit made outside lore-import (revision {revision})"),
    }
}

/// Any `pathIgnore` event of `lore --json stage` output, with its path.
pub(crate) fn stage_ignored_path(text: &str) -> Option<String> {
    events(text)
        .into_iter()
        .find(|e| tag(e) == "pathIgnore")
        .map(|e| first_string(&e["data"]["path"]).unwrap_or("?").to_string())
}

/// Whether `lore --json status` output has a `repositoryStatusFile` event with `flagStaged` true.
pub(crate) fn status_has_staged(text: &str) -> bool {
    events(text)
        .iter()
        .any(|e| tag(e) == "repositoryStatusFile" && e["data"]["flagStaged"].as_bool() == Some(true))
}

/// Whether the failing `lore commit` output is the NothingStaged error
/// ("Nothing staged for commit", lore-base error.rs).
pub(crate) fn is_nothing_staged(text: &str) -> bool {
    text.to_ascii_lowercase().contains("nothing staged for commit")
}

#[cfg(test)]
mod targets_tests {
    use super::*;

    #[test]
    fn targets_lines_are_absolute_under_the_instance() {
        let dir = Path::new("rel-instance");
        let body = targets_body(dir, &["a/b.txt".into(), "c.txt".into()]).unwrap();
        let base = std::path::absolute(dir).unwrap();
        assert_eq!(body.lines().count(), 2);
        for line in body.lines() {
            let p = Path::new(line);
            assert!(p.is_absolute(), "{line}");
            assert!(p.starts_with(&base), "{line}");
            assert!(!line.starts_with(r"\\?\"), "{line}");
        }
    }
}
