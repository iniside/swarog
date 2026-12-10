//! The merge box at the foot of a merge request's Conversation page: its state from the merge request, its reviewers,
//! whether the source merges into the target cleanly, and the locks other players hold on the source branch, with
//! the Lore client commands that merge it. Everything here is read; the portal never merges.

use std::time::Instant;

use serde::Serialize;
use tonic::codegen::Bytes;

use crate::gateway::review::{MergeRequest, Reviewer};
use crate::gateway::{Lock, LockPage, OpError, LOCK_PAGE};
use crate::lore::browse::{not_found, Repo};
use crate::lore::history::{Diff, RevisionRef, DIFF_CAP};
use crate::lore::{BranchQuery, RepositoryId};
use crate::pages::encode_path;
use crate::pages_history::unhex;
use crate::session::Session;
use crate::views::initials;
use crate::Portal;

const _: () = assert!(DIFF_CAP == 1000, "the merge box's cut note names 1,000");

/// Why the portal cannot tell whether the source merges cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unknown {
    /// The diff had more entries than the portal reads.
    Cut,
    /// The target head or the diff could not be read.
    Failed,
}

/// Whether the source branch merges into the target (I8): a diff cut short or not read is never clean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mergeability {
    Clean,
    /// The conflicting paths, each once; `cut` when the diff had more entries than were read.
    Conflicts { paths: Vec<String>, cut: bool },
    Unknown(Unknown),
}

impl Mergeability {
    fn of(diff: &Diff) -> Mergeability {
        let mut paths: Vec<String> = Vec::new();
        for conflict in &diff.conflicts {
            let half = conflict.change_to.as_ref().or(conflict.change_from.as_ref());
            if let Some(path) = half.map(|change| change.path.clone()) {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        match (paths.is_empty(), diff.cut) {
            (false, cut) => Mergeability::Conflicts { paths, cut },
            (true, true) => Mergeability::Unknown(Unknown::Cut),
            (true, false) => Mergeability::Clean,
        }
    }
}

/// What the box reads for an open merge request: mergeability, and the locks others hold on the source branch,
/// `None` when `lore.locks` could not be read.
pub(crate) struct Reads {
    mergeability: Mergeability,
    locks: Option<Held>,
}

struct Held {
    others: Vec<Lock>,
    /// The branch holds more locks than the one page read.
    more: bool,
}

/// The diff from the target branch's head to the merge request's source head, as `session`'s user reads
/// `repository`.
async fn mergeability(portal: &Portal, session: &Session, repository: RepositoryId, mr: &MergeRequest) -> Mergeability {
    let read = async {
        let source = unhex(&mr.source_head).ok_or_else(|| not_found(format_args!("source head {:?} is not hex", mr.source_head)))?;
        let repo = Repo::open(portal, Some(session), repository, Instant::now()).await?;
        let target = repo.branch(BranchQuery::Name(mr.target_branch.clone())).await?;
        repo.diff(RevisionRef::Signature(target.latest), RevisionRef::Signature(Bytes::from(source))).await
    };
    match read.await {
        Ok(diff) => Mergeability::of(&diff),
        Err(error) => {
            tracing::warn!("the mergeability of merge request {} could not be read: {error}", mr.id);
            Mergeability::Unknown(Unknown::Failed)
        }
    }
}

/// The first page of the locks on the source branch, less those `session`'s user holds.
async fn locks(portal: &Portal, session: &Session, token: &str, repository: &RepositoryId, mr: &MergeRequest) -> Option<Held> {
    let page: Result<LockPage, OpError> = portal.gateway.locks(Some(token), repository, &mr.source_branch, "").await;
    match page {
        Ok(page) => {
            let others = page.locks.into_iter().filter(|lock| !lock.owner_id.eq_ignore_ascii_case(&session.player_id)).collect();
            Some(Held { others, more: !page.next.is_empty() })
        }
        Err(error) => {
            tracing::warn!("the locks on {:?} could not be read: {error}", mr.source_branch);
            None
        }
    }
}

/// The box's reads for `mr`, both at once; `None` for a merge request that is not open, which reads nothing.
pub(crate) async fn read(portal: &Portal, session: &Session, token: &str, repository: RepositoryId, mr: &MergeRequest) -> Option<Reads> {
    if mr.state != "open" {
        return None;
    }
    let (mergeability, locks) =
        tokio::join!(mergeability(portal, session, repository, mr), locks(portal, session, token, &repository, mr));
    Some(Reads { mergeability, locks })
}

#[derive(Serialize)]
struct Check {
    class: &'static str,
    text: String,
}

#[derive(Serialize)]
struct HeldRow {
    path: String,
    /// Empty for a holder accounts does not know.
    handle: String,
    initials: String,
    when: String,
}

#[derive(Serialize)]
struct Line {
    text: String,
    note: bool,
}

/// The box as the template draws it; `kind` picks its head: `merged`, `closed`, `draft`, `conflicts`,
/// `changes`, `unknown`, `locked` or `ready`.
#[derive(Serialize)]
pub(crate) struct MergeBox {
    kind: &'static str,
    icon: &'static str,
    source: String,
    target: String,
    /// The merger or the closer, by handle; empty for none known.
    by: String,
    when: String,
    revision: Option<String>,
    revision_short: String,
    mergeable: &'static str,
    unknown: &'static str,
    conflicts: Vec<String>,
    conflicts_cut: bool,
    approvals: Check,
    approved: Vec<String>,
    changes: Vec<String>,
    locks: Option<Check>,
    held: Vec<HeldRow>,
    held_more: bool,
    commands: Vec<Line>,
}

/// `word` as one shell word: as it is when it holds only characters no shell treats specially, else single-quoted.
fn shell_word(word: &str) -> String {
    let plain = !word.is_empty() && word.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'));
    if plain {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', "'\\''"))
}

fn command(text: String) -> Line {
    Line { text, note: false }
}

/// The Lore client lines that merge `mr`, or with conflicts bring the target into the source first.
fn commands(mr: &MergeRequest, conflicts: bool) -> Vec<Line> {
    let (source, target) = (shell_word(&mr.source_branch), shell_word(&mr.target_branch));
    if conflicts {
        return vec![
            command(format!("lore branch switch {source}")),
            command(format!("lore branch merge {target}")),
            Line { text: "resolve the conflicts".to_string(), note: true },
            command(format!("lore commit {}", shell_word(&format!("Merge {}", mr.target_branch)))),
            command("lore push".to_string()),
        ];
    }
    vec![
        command(format!("lore branch switch {target}")),
        command("lore sync".to_string()),
        command(format!("lore branch merge {source} --message {}", shell_word(&format!("Merge request {}", mr.id)))),
        command("lore push".to_string()),
    ]
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

/// What the box draws for `mr`, its `reviewers` and `approvals` text, with `reads` for an open one; `when` writes
/// an RFC3339 time as how long ago it was.
pub(crate) fn merge_box(
    mr: &MergeRequest,
    reviewers: &[Reviewer],
    approvals: &str,
    reads: Option<Reads>,
    repo_href: &str,
    when: impl Fn(&str) -> String,
) -> MergeBox {
    let handles = |state: &str| -> Vec<String> {
        reviewers.iter().filter(|r| r.state == state).map(|r| r.handle.clone()).filter(|h| !h.is_empty()).collect()
    };
    let (approved, changes) = (handles("approved"), handles("changes_requested"));
    let changes_requested = reviewers.iter().any(|r| r.state == "changes_requested");
    let mut shown = MergeBox {
        kind: "ready",
        icon: "ok",
        source: mr.source_branch.clone(),
        target: mr.target_branch.clone(),
        by: String::new(),
        when: String::new(),
        revision: None,
        revision_short: String::new(),
        mergeable: "",
        unknown: "",
        conflicts: Vec::new(),
        conflicts_cut: false,
        approvals: Check { class: if approved.is_empty() { "muted" } else { "ok" }, text: approvals.to_string() },
        approved,
        changes,
        locks: None,
        held: Vec::new(),
        held_more: false,
        commands: Vec::new(),
    };
    match mr.state.as_str() {
        "merged" => {
            (shown.kind, shown.icon) = ("merged", "merged");
            shown.by = mr.merged_by_handle.clone();
            shown.when = when(&mr.merged_at);
            if unhex(&mr.source_head).is_some() {
                shown.revision = Some(format!("{repo_href}/rev/{}", encode_path(&mr.source_head)));
                shown.revision_short = mr.source_head.chars().take(7).collect();
            }
            return shown;
        }
        "closed" => {
            (shown.kind, shown.icon) = ("closed", "muted");
            shown.by = mr.closed_by_handle.clone();
            shown.when = when(&mr.closed_at);
            return shown;
        }
        _ => {}
    }
    let Some(Reads { mergeability, locks }) = reads else {
        (shown.kind, shown.icon) = ("unknown", "muted");
        return shown;
    };
    let conflicts = matches!(mergeability, Mergeability::Conflicts { .. });
    match mergeability {
        Mergeability::Clean => shown.mergeable = "clean",
        Mergeability::Conflicts { paths, cut } => {
            shown.mergeable = "conflicts";
            shown.conflicts = paths;
            shown.conflicts_cut = cut;
        }
        Mergeability::Unknown(why) => {
            shown.mergeable = "unknown";
            shown.unknown = match why {
                Unknown::Cut => "cut",
                Unknown::Failed => "failed",
            };
        }
    }
    let locked = match locks {
        None => {
            let text = "The locks on the source branch could not be read right now.".to_string();
            shown.locks = Some(Check { class: "muted", text });
            false
        }
        Some(Held { others, more }) => {
            shown.locks = Some(match others.len() {
                0 if !more => Check { class: "ok", text: "No files locked by others".to_string() },
                n => {
                    let past = if more { format!("; the branch holds more than the {LOCK_PAGE} locks read") } else { String::new() };
                    let text = format!("{} by others{past}", plural(n, "file locked", "files locked"));
                    Check { class: "warn", text }
                }
            });
            shown.held_more = more;
            shown.held = others
                .into_iter()
                .map(|lock| HeldRow {
                    initials: initials(&lock.owner_handle),
                    when: lock.locked_at.as_deref().map(&when).unwrap_or_else(|| "—".to_string()),
                    path: lock.path,
                    handle: lock.owner_handle,
                })
                .collect();
            !shown.held.is_empty() || more
        }
    };
    (shown.kind, shown.icon) = if mr.draft {
        ("draft", "muted")
    } else if conflicts {
        ("conflicts", "err")
    } else if changes_requested {
        ("changes", "err")
    } else if shown.mergeable == "unknown" {
        ("unknown", "warn")
    } else if locked {
        ("locked", "warn")
    } else {
        ("ready", "ok")
    };
    if !matches!(shown.kind, "draft" | "changes") {
        shown.commands = commands(mr, conflicts);
    }
    shown
}

#[cfg(test)]
#[path = "merge_box_tests.rs"]
mod tests;
