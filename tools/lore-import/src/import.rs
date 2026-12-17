//! The import loop: copies git's first-parent history onto a Lore `Target`, one commit per
//! revision.

use std::io::Write;
use std::path::Path;

use anyhow::{bail, Context, Result};

use crate::git::{Blobs, Change, Git};
use crate::lore::{Committed, Target};

pub(crate) struct Options {
    pub(crate) upto: String,
    pub(crate) chunk: usize,
    pub(crate) dry_run: bool,
}

/// The Lore message for a git commit: the git message without trailing newlines, then the trailer.
pub(crate) fn lore_message(message: &str, sha: &str, date: &str) -> String {
    let body = message.trim_end_matches('\n');
    format!("{body}\n\ngit-commit: {sha}\ngit-date: {date}")
}

/// Copies every first-parent commit after the target's last copied one, up to `opts.upto`.
pub(crate) fn run(target: &mut dyn Target, instance: &Path, opts: &Options, out: &mut dyn Write) -> Result<()> {
    if !crate::git::is_work_tree(instance)? {
        bail!(
            "{} is not a git work tree; run lore-import in the git checkout that is the Lore instance",
            instance.display()
        );
    }
    let git = &Git::new(instance);
    let upto = git.resolve(&opts.upto)?;
    let last = target.last_copied()?;
    if let Some(l) = &last {
        if !git.is_ancestor(l, &upto)? {
            bail!("the last copied commit {l} is not an ancestor of {upto}; nothing written");
        }
    }
    let shas = git.first_parent(last.as_ref(), &upto)?;
    if shas.is_empty() {
        writeln!(out, "nothing to copy")?;
        if !opts.dry_run {
            target.push()?;
        }
        return Ok(());
    }
    if opts.dry_run {
        writeln!(
            out,
            "would copy {} commits: {} .. {}",
            shas.len(),
            shas[0],
            shas[shas.len() - 1]
        )?;
        return Ok(());
    }
    if crate::git::has_tracked_changes(instance)? {
        bail!(
            "git tree has uncommitted changes ({}); commit them first, nothing written",
            instance.display()
        );
    }
    // The copy rewrites the instance tree commit by commit; the instance is the git checkout, so
    // it must end on HEAD's content and only HEAD may be the end point.
    let head = git.resolve("HEAD")?;
    if head != upto {
        bail!("--upto {upto} is not the instance HEAD {head}; the tree would be left rewritten, nothing written");
    }
    if target.has_staged()? {
        bail!("Lore has staged changes; lore unstage them and run again");
    }

    let mut blobs = Blobs::open(git)?;
    let (mut copied, mut pending) = (0usize, 0usize);
    for sha in &shas {
        let commit = git.commit(sha)?;
        let changes = git.changes(commit.parent.as_ref(), sha)?;
        apply(instance, &changes, &mut blobs).with_context(|| format!("apply commit {sha}"))?;
        let paths: Vec<String> = changes
            .iter()
            .map(|c| match c {
                Change::Delete { path } | Change::Write { path, .. } => path.clone(),
            })
            .collect();
        if !paths.is_empty() {
            target.stage(&paths, has_case_rename(&changes))?;
        }
        match target.commit(&lore_message(&commit.message, sha.as_str(), &commit.author_date))? {
            Committed::Nothing => {
                writeln!(out, "skipped {sha} (no change Lore can see)")?;
                continue;
            }
            Committed::Done => {}
        }
        copied += 1;
        pending += 1;
        if pending == opts.chunk {
            target.push()?;
            writeln!(out, "pushed {pending} commits (up to {sha})")?;
            pending = 0;
        }
    }
    target.push()?;
    if pending > 0 {
        writeln!(out, "pushed {pending} commits")?;
    }
    if copied == 0 {
        writeln!(out, "nothing to copy")?;
    } else {
        writeln!(out, "copied {copied} commits")?;
    }
    Ok(())
}

/// A delete and a write whose paths differ only in case.
fn has_case_rename(changes: &[Change]) -> bool {
    changes.iter().any(|d| match d {
        Change::Delete { path: dp } => changes.iter().any(|w| match w {
            Change::Write { path: wp, .. } => dp != wp && dp.to_lowercase() == wp.to_lowercase(),
            _ => false,
        }),
        _ => false,
    })
}

/// Refuses a git path that would leave the instance or touch `.git` / `.lore`.
pub(crate) fn check_path(path: &str) -> Result<()> {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let mut parts = path.split(['/', '\\']);
    let first = parts.next().unwrap_or("");
    let bad = path.is_empty()
        || drive
        || path.starts_with(['/', '\\'])
        || path.split(['/', '\\']).any(|c| c == "..")
        || first.eq_ignore_ascii_case(".git")
        || first.eq_ignore_ascii_case(".lore");
    if bad {
        bail!("refusing the git path {path:?}: it leaves the instance or touches .git/.lore");
    }
    Ok(())
}

/// Applies the changes to the instance: deletes (and the directories they leave empty) first,
/// then writes with their parent directories.
fn apply(instance: &Path, changes: &[Change], blobs: &mut Blobs) -> Result<()> {
    for c in changes {
        match c {
            Change::Delete { path } => {
                check_path(path)?;
                let file = instance.join(path);
                match std::fs::remove_file(&file) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e).with_context(|| format!("delete {}", file.display())),
                }
                // git keeps no empty directories.
                let mut dir = file.parent();
                while let Some(d) = dir {
                    if d == instance || std::fs::remove_dir(d).is_err() {
                        break;
                    }
                    dir = d.parent();
                }
            }
            Change::Write { path, blob } => {
                check_path(path)?;
                let file = instance.join(path);
                if let Some(parent) = file.parent() {
                    std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
                }
                std::fs::write(&file, blobs.get(blob)?).with_context(|| format!("write {}", file.display()))?;
            }
        }
    }
    Ok(())
}
