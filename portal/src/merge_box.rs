//! The merge box at the foot of a merge request's Conversation page: its state from the merge request, its reviewers,
//! whether the source merges into the target cleanly, and the locks other users hold on the source branch, with
//! the Lore client commands that merge it. Everything here is read; the portal never merges.

use std::collections::HashSet;
use std::time::Instant;

use lore_wire::lore::thin_client::v1::{DiffConflict, NodeType};
use serde::Serialize;
use tonic::codegen::Bytes;

use crate::branch_names::Ends;
use crate::browse_pages::COUNT_BUDGET;
use crate::checks::{self, State};
use crate::gateway::review::{CodeOwnersGate, MergeRequest, MergeRequestView, Reviewer};
use crate::gateway::LOCK_PAGE;
use crate::history_pages::gather;
use crate::lock_rows::{held, merged_paths, plural, Held, HeldRow};
use crate::lore::browse::{not_found, BrowseError, Repo};
use crate::lore::history::{Diff, MergeDiff, DIFF_CAP};
use crate::lore::RepositoryId;
use crate::pages::encode_path;
use crate::pages_history::unhex;
use crate::read_budget;
use crate::session::Session;
use crate::source_branch;
use crate::Portal;

const _: () = assert!(DIFF_CAP == 1000, "the merge box's cut note names 1,000");

/// The most conflicting files the box names the kind of, one `ContentDiff` each; the rest are listed by path alone.
pub(crate) const KIND_CAP: usize = 20;

/// Why the portal cannot tell whether the source merges cleanly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unknown {
    /// The diff had more entries than the portal reads.
    Cut,
    /// The target head or the diff could not be read.
    Failed,
}

/// Whether the source branch merges into the target (I8): a diff with any conflict, shown or hidden in linked
/// content, has conflicts; one cut short or not read is never clean.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Mergeability {
    Clean,
    /// `paths` the conflicting paths of this repository, each once, for display; `own` its conflicts, a conflict
    /// naming no path included; `linked` the conflicts hidden in linked content; `cut` when the diff had more
    /// entries than were read.
    Conflicts {
        paths: Vec<String>,
        own: usize,
        linked: usize,
        cut: bool,
    },
    Unknown(Unknown),
}

impl Mergeability {
    /// The one place the box decides I8.
    pub(crate) fn of(diff: &Diff) -> Mergeability {
        if diff.conflicts.is_empty() && diff.hidden_conflicts == 0 {
            return if diff.cut {
                Mergeability::Unknown(Unknown::Cut)
            } else {
                Mergeability::Clean
            };
        }
        let (mut paths, mut unnamed) = (Vec::<String>::new(), 0);
        for conflict in &diff.conflicts {
            match conflict_path(conflict) {
                Some(path) if paths.contains(path) => {}
                Some(path) => paths.push(path.clone()),
                None => unnamed += 1,
            }
        }
        let own = paths.len() + unnamed;
        Mergeability::Conflicts {
            paths,
            own,
            linked: diff.hidden_conflicts,
            cut: diff.cut,
        }
    }
}

/// The path a conflict is listed under: its first half's that names one.
fn conflict_path(conflict: &DiffConflict) -> Option<&String> {
    let halves = conflict.change_to.iter().chain(&conflict.change_from);
    halves.map(|change| &change.path).find(|path| !path.is_empty())
}

/// What the box reads for an open merge request: mergeability, the kind of each conflicting path (in the order of
/// [`Mergeability::Conflicts`]'s `paths`, empty when it is not known), and the locks others hold on the source
/// branch, `None` when `lorehub.locks` could not be read.
pub(crate) struct Reads {
    mergeability: Mergeability,
    kinds: Vec<String>,
    locks: Option<Held>,
}

/// The kind of `conflict` as the box lists it beside its path, from one `ContentDiff` of both sides' contents over
/// the common ancestor's: "binary · both sides changed", or "text · N hunks" for the conflict regions of the merged
/// text. Empty when a half is not a file with content, the merge of the text makes no conflict region, or the read
/// fails.
async fn kind_of(repo: &Repo<'_>, conflict: &DiffConflict) -> String {
    let (Some(from), Some(to)) = (&conflict.change_from, &conflict.change_to) else {
        return String::new();
    };
    let file = NodeType::File as i32;
    if from.node_type != file || to.node_type != file {
        return String::new();
    }
    let (Some(ours), Some(theirs)) = (from.content_to.clone(), to.content_to.clone()) else {
        return String::new();
    };
    match repo.content_diff(ours, theirs, from.content_from.clone()).await {
        Ok(header) if header.binary => "binary · both sides changed".to_string(),
        Ok(header) if header.has_conflicts && header.conflict_count > 0 => {
            format!("text · {}", plural(header.conflict_count as usize, "hunk", "hunks"))
        }
        Ok(_) => String::new(),
        Err(error) => {
            read_budget::failed(&format!("the kind of the conflict on {:?}", to.path), &error);
            String::new()
        }
    }
}

/// The kinds of the first [`KIND_CAP`] of `paths`, the conflicting paths of `diff`, each from the first conflict
/// listed under it, read together within [`COUNT_BUDGET`]; one past the cap or not read in time is empty, so the
/// box lists that path alone.
async fn kinds(repo: &Repo<'_>, diff: &Diff, paths: &[String]) -> Vec<String> {
    let reads: Vec<_> = paths
        .iter()
        .take(KIND_CAP)
        .map(|path| {
            let conflict = diff
                .conflicts
                .iter()
                .find(|conflict| conflict_path(conflict) == Some(path));
            async move {
                match conflict {
                    Some(conflict) => kind_of(repo, conflict).await,
                    None => String::new(),
                }
            }
        })
        .collect();
    let (mut kinds, late) = gather(reads, tokio::time::Instant::now() + COUNT_BUDGET).await;
    if late {
        read_budget::late("the kinds of the conflicting files", COUNT_BUDGET);
    }
    kinds.resize(paths.len(), String::new());
    kinds
}

/// The diff from the target branch's head to the merge request's source head, as `session`'s user (none: a visitor) reads
/// `repository`: its mergeability, the kinds of its conflicting paths ([`kinds`]) and the paths it changes, `None`
/// when they are not all known.
async fn mergeability(
    portal: &Portal,
    session: Option<&Session>,
    repository: RepositoryId,
    mr: &MergeRequest,
    ends: &Ends,
) -> (Mergeability, Vec<String>, Option<HashSet<String>>) {
    let read = async {
        let source = unhex(&mr.source_head)
            .ok_or_else(|| not_found(format_args!("source head {:?} is not hex", mr.source_head)))?;
        let target = ends
            .target
            .as_ref()
            .ok_or_else(|| not_found("the target branch was not read"))?;
        let repo = Repo::open(portal, session, repository, Instant::now()).await?;
        let MergeDiff { diff, changes } = repo.merge_diff(target.latest.clone(), Bytes::from(source)).await?;
        let mergeability = Mergeability::of(&diff);
        let kinds = match &mergeability {
            Mergeability::Conflicts { paths, .. } => kinds(&repo, &diff, paths).await,
            _ => Vec::new(),
        };
        Ok::<_, BrowseError>((mergeability, kinds, merged_paths(&changes)))
    };
    match read.await {
        Ok(read) => read,
        // A target branch or source head that is gone is an answer, not a miss: no banner a Retry could never clear.
        Err(BrowseError::NotFound) => (Mergeability::Unknown(Unknown::Failed), Vec::new(), None),
        Err(error) => {
            read_budget::failed(&format!("the mergeability of merge request {}", mr.id), &error);
            (Mergeability::Unknown(Unknown::Failed), Vec::new(), None)
        }
    }
}

/// The box's reads for `mr` with its branches `ends`, both at once, the locks kept to the paths the merge changes;
/// `None` for a merge request that is not open, which reads nothing. The locks are read with `bearer` (none:
/// `lorehub.publicLocks`).
pub(crate) async fn read(
    portal: &Portal,
    session: Option<&Session>,
    bearer: Option<&str>,
    repository: RepositoryId,
    mr: &MergeRequest,
    ends: &Ends,
) -> Option<Reads> {
    if mr.state != "open" {
        return None;
    }
    let ((mergeability, kinds, changed), locks) = tokio::join!(
        mergeability(portal, session, repository, mr, ends),
        held(
            portal,
            session.map(|session| session.user_id.as_str()),
            bearer,
            &repository,
            ends.source.as_ref().map(|branch| branch.name.as_str())
        ),
    );
    Some(Reads {
        mergeability,
        kinds,
        locks: locks.map(|held| held.on(changed.as_ref())),
    })
}

#[path = "merge_box_owners.rs"]
mod owners;
pub(crate) use owners::asked_notice;
use owners::Owners;

#[derive(Serialize)]
struct Check {
    class: &'static str,
    text: String,
}

/// One required check as a line of the box: "Required check <name> <tail>".
#[derive(Serialize)]
struct CheckLine {
    class: &'static str,
    name: String,
    tail: &'static str,
}

/// One sentence of the blocked head over the checks in one state: "Required checks <names> are missing."
#[derive(Serialize)]
struct CheckSentence {
    lead: &'static str,
    names: Vec<String>,
    tail: &'static str,
}

/// The required checks as the box draws them: `passed` their names when every one passed, else `lines` one per check,
/// `sentences` of the ones that block and `foot` what to do about the worst.
#[derive(Default)]
struct Checks {
    passed: Vec<String>,
    lines: Vec<CheckLine>,
    sentences: Vec<CheckSentence>,
    failed: bool,
    foot: &'static str,
}

fn checks_of(required: &[(String, State)]) -> Checks {
    let mut shown = Checks::default();
    if required.iter().all(|(_, state)| *state == State::Passed) {
        shown.passed = required.iter().map(|(name, _)| name.clone()).collect();
        return shown;
    }
    for (name, state) in required {
        let (class, tail) = match state {
            State::Passed => ("ok", "passed"),
            State::Failed => ("err", "failed"),
            State::Errored => ("err", "reported an error"),
            State::Pending => ("warn", "is pending"),
            State::Missing => ("warn", "is missing: not reported for this revision"),
            State::Unknown => ("warn", "has not passed"),
        };
        shown.lines.push(CheckLine {
            class,
            name: name.clone(),
            tail,
        });
    }
    // Worst first: the sentences keep this order and the foot is the first one's.
    for (state, one, many, foot) in [
        (
            State::Failed,
            "failed",
            "failed",
            "Push a fix, or run the build again so that it reports a new result.",
        ),
        (
            State::Errored,
            "reported an error",
            "reported an error",
            "Run the build again. An error is not a pass.",
        ),
        (
            State::Missing,
            "is missing",
            "are missing",
            "A new push has no results. If none arrive, check that the CI job reports to this repository.",
        ),
        (
            State::Pending,
            "is pending",
            "are pending",
            "Wait for the build to report its result.",
        ),
        (
            State::Unknown,
            "has not passed",
            "have not passed",
            "Wait for the build to report its result.",
        ),
    ] {
        let names: Vec<String> = required
            .iter()
            .filter(|(_, s)| *s == state)
            .map(|(name, _)| name.clone())
            .collect();
        if names.is_empty() {
            continue;
        }
        if shown.sentences.is_empty() {
            shown.foot = foot;
        }
        shown.failed |= matches!(state, State::Failed | State::Errored);
        let (lead, tail) = match names.len() {
            1 => ("Required check", one),
            _ => ("Required checks", many),
        };
        shown.sentences.push(CheckSentence { lead, names, tail });
    }
    shown
}

/// What review says of the merge: `merge_allowed`, its blockers, an override active at the source head and the
/// required checks there.
#[derive(Default)]
pub(crate) struct Gate {
    allowed: bool,
    blockers: Vec<String>,
    /// The override's reason while it is active.
    overridden: Option<String>,
    /// Review says it does not block itself, so what blocks is something else; false from a gateway without checks.
    review_clear: bool,
    /// Each required check with where it stands at the source head.
    required: Vec<(String, State)>,
    code_owners: CodeOwnersGate,
    /// The approvals given at the source head and the number asked of the target branch; none while review is not
    /// required and from a gateway without the number.
    asked: Option<(i64, i64)>,
}

impl Gate {
    pub(crate) fn of(view: &MergeRequestView) -> Gate {
        let active =
            !view.override_head.is_empty() && view.override_head.eq_ignore_ascii_case(&view.merge_request.source_head);
        Gate {
            allowed: view.merge_allowed,
            blockers: view.merge_blockers.clone(),
            overridden: active.then(|| view.override_reason.clone()),
            review_clear: view.required_checks.is_some() && !view.review_blocked,
            asked: view.approvals_required.map(|required| (view.approvals, required)),
            code_owners: view.code_owners.clone(),
            required: view.required_checks.as_deref().map_or_else(Vec::new, |required| {
                checks::required(required, view.statuses.as_deref().unwrap_or_default())
            }),
        }
    }

    /// Whether the review itself holds the merge.
    fn review(&self) -> bool {
        !self.allowed && !self.review_clear
    }

    /// Whether missing approvals are among what holds the merge. The view has no field for it, only the sentence.
    fn awaits_approvals(&self) -> bool {
        self.blockers
            .iter()
            .any(|line| line.ends_with(" required approvals at the current head"))
    }

    /// Whether a required check holds the merge.
    fn checks_block(&self) -> bool {
        self.required.iter().any(|(_, state)| *state != State::Passed)
    }
}

fn approvals_of(number: i64) -> String {
    match number {
        1 => "1 approval".to_string(),
        n => format!("{n} approvals"),
    }
}

#[derive(Serialize)]
struct Line {
    text: String,
    note: bool,
}

#[derive(Serialize)]
struct ChangeRequest {
    handle: String,
    comment: String,
}

/// The box as the template draws it; `kind` picks its head: `merged`, `closed`, `source_deleted`, `draft`, `conflicts`,
/// `changes`, `blocked`, `unknown`, `locked` or `ready`.
#[derive(Serialize)]
pub(crate) struct MergeBox {
    kind: &'static str,
    icon: &'static str,
    source: String,
    target: String,
    /// The merger or the closer, by handle; empty for none known.
    by: String,
    /// A closed merge request's source branch was read: it still exists.
    source_exists: bool,
    /// The source branch of an open or closed merge request was deleted, and the command that brings it back.
    source_deleted: bool,
    restore: Option<String>,
    when: String,
    revision: Option<String>,
    revision_short: String,
    #[serde(flatten)]
    mergeable: Mergeable,
    approvals: Check,
    /// The `blocked` head's "<target> needs <needs>; it has <has>." when missing approvals hold the merge.
    needs: Option<String>,
    has: i64,
    /// The number the round limit lifted, "2 approvals": the merge no longer waits for it.
    lifted: Option<String>,
    /// The target branch asks for no approval.
    needs_none: bool,
    approved: Vec<String>,
    /// The reviewers who have not reviewed yet, by handle.
    pending: Vec<String>,
    /// Reviewers whose approval is of an older revision: not counted.
    stale: Vec<String>,
    /// The blockers review names; the `blocked` head shows them.
    blockers: Vec<String>,
    /// The review itself holds the merge.
    review_blocked: bool,
    /// The required checks by name when every one passed.
    checks_passed: Vec<String>,
    /// One line per required check when not every one passed.
    check_lines: Vec<CheckLine>,
    /// What the `blocked` head says of the required checks that hold the merge.
    check_sentences: Vec<CheckSentence>,
    /// What to do about them.
    check_foot: &'static str,
    /// The author's override is active and a required check still holds the merge.
    override_stops: bool,
    /// "merged despite changes requested by <handle>: <reason>" while an override is active, else empty.
    overridden: String,
    /// The same override as a line of a box that is not ready: "Changes requested by <handle> are overridden: <reason>".
    overridden_line: String,
    changes: Vec<String>,
    change_requests: Vec<ChangeRequest>,
    changes_quoted: bool,
    /// The `locked` head's detail naming who holds the locks; empty when no lock shown names its holder.
    locked_detail: String,
    locks: Option<Check>,
    held: Vec<HeldRow>,
    held_more: bool,
    /// The viewer's own locks on the changed files: listed after `held` in the box, and as "you" in the sidebar.
    mine: Vec<HeldRow>,
    /// The sidebar's "Locks in this merge request": some lock on a changed file is known, and `held` is not the
    /// whole branch's.
    held_side: bool,
    commands: Vec<Line>,
    pub(crate) owners: Owners,
}

/// What `templates/mergeability.html` draws of a [`Mergeability`]: `mergeable` is `clean`, `conflicts` or `unknown`
/// (empty: not read), `unknown` why (`cut` or `failed`).
#[derive(Default, Serialize)]
pub(crate) struct Mergeable {
    mergeable: &'static str,
    unknown: &'static str,
    conflicts: Vec<String>,
    /// The kind of each of `conflicts`, by index; empty, or shorter, where it is not known.
    kinds: Vec<String>,
    conflicts_text: String,
    /// The conflicts head's count of the files changed on both sides, as a sentence.
    both_sides: String,
}

impl From<Mergeability> for Mergeable {
    fn from(mergeability: Mergeability) -> Mergeable {
        match mergeability {
            Mergeability::Clean => Mergeable {
                mergeable: "clean",
                ..Mergeable::default()
            },
            Mergeability::Conflicts {
                paths,
                own,
                linked,
                cut,
            } => {
                let least = if cut { "At least " } else { "" };
                let conflicts_text = if own == 0 {
                    format!("{least}{} in linked content", plural(linked, "conflict", "conflicts"))
                } else if linked > 0 {
                    format!(
                        "{least}{} conflicts, plus {linked} in linked content",
                        plural(own, "file has", "files have")
                    )
                } else {
                    format!("{least}{} conflicts", plural(own, "file has", "files have"))
                };
                let both_sides = if own == 0 {
                    "Files changed on both sides.".to_string()
                } else {
                    format!("{least}{} changed on both sides.", plural(own, "file", "files"))
                };
                Mergeable {
                    mergeable: "conflicts",
                    unknown: "",
                    conflicts: paths,
                    kinds: Vec::new(),
                    conflicts_text,
                    both_sides,
                }
            }
            Mergeability::Unknown(why) => {
                let unknown = match why {
                    Unknown::Cut => "cut",
                    Unknown::Failed => "failed",
                };
                Mergeable {
                    mergeable: "unknown",
                    unknown,
                    ..Mergeable::default()
                }
            }
        }
    }
}

/// The words `lore branch merge` reads as its subcommand, not a branch (lore-client's `BranchMergeCommands` and
/// clap's `help`); `lore branch switch` has no subcommand.
const MERGE_SUBCOMMANDS: [&str; 8] = [
    "unresolve",
    "into",
    "start",
    "restart",
    "resolve",
    "abort",
    "conflicts",
    "help",
];

/// Whether `word` is one argument, unquoted and unchanged, in sh, cmd.exe and PowerShell, and never an option or a
/// subcommand: ASCII letters, digits and `/ . _ -`, not empty, with no leading `-` and none of [`MERGE_SUBCOMMANDS`].
pub(crate) fn shell_safe(word: &str) -> bool {
    !word.is_empty()
        && !word.starts_with('-')
        && !MERGE_SUBCOMMANDS.contains(&word)
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// The merge commit message for merging `source` (already [`shell_safe`]): "Merge <source>: <title>", the title
/// cut to what reads the same inside double quotes in bash, PowerShell and cmd (letters, digits, spaces and
/// `-_./:,()#+=`; any other character becomes a space), runs of spaces folded and at most 72 characters kept.
/// A title with nothing left gives "Merge <source>".
fn merge_message(source: &str, title: &str) -> String {
    let kept: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | ':' | ',' | '(' | ')' | '#' | '+' | '=') {
                c
            } else {
                ' '
            }
        })
        .collect();
    let title: String = kept
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(72)
        .collect();
    let title = title.trim_end();
    if title.is_empty() {
        format!("Merge {source}")
    } else {
        format!("Merge {source}: {title}")
    }
}

fn command(text: String) -> Line {
    Line { text, note: false }
}

/// The Lore client lines that merge `mr` from branch `source` into `target` (by name), or with conflicts bring the
/// target into the source first; a note in their place when a branch was not read or a name is not [`shell_safe`]. Each branch follows `--`, so a name that looks like an option stays
/// a branch; a name that is a merge subcommand is refused all the same, since Windows PowerShell 5.1 may drop the
/// `--`. A message is double-quoted, which reads the same in all three shells when it holds
/// only safe characters and spaces.
fn commands(mr: &MergeRequest, ends: &Ends, conflicts: bool) -> Vec<Line> {
    let (Some(source), Some(target)) = (&ends.source, &ends.target) else {
        return vec![Line {
            text: "The branches could not be read right now.".to_string(),
            note: true,
        }];
    };
    let (source, target) = (&source.name, &target.name);
    if !shell_safe(source) || !shell_safe(target) {
        let named_like_a_subcommand = [source, target]
            .iter()
            .any(|name| MERGE_SUBCOMMANDS.contains(&name.as_str()));
        let text = if named_like_a_subcommand {
            "A branch is named like a Lore client subcommand: write these commands by hand."
        } else {
            "Quote the branch names for your shell."
        };
        return vec![Line {
            text: text.to_string(),
            note: true,
        }];
    }
    if conflicts {
        return vec![
            command(format!("lore branch switch -- {source}")),
            command(format!("lore branch merge -- {target}")),
            Line {
                text: "resolve the conflicts".to_string(),
                note: true,
            },
            command(format!("lore commit \"Merge {target}\"")),
            command("lore push".to_string()),
        ];
    }
    let message = format!(" --message \"{}\"", merge_message(source, &mr.title));
    vec![
        command(format!("lore branch switch -- {target}")),
        command("lore sync".to_string()),
        command(format!("lore branch merge{message} -- {source}")),
        command("lore push".to_string()),
    ]
}

/// The `locked` head's detail for the locks others hold, `held` the ones read (`more`: the branch holds more), each
/// holder named once in the order read and those accounts does not know as "others". Empty when no lock read names
/// its holder.
fn locked_detail(held: &[HeldRow], more: bool) -> String {
    let mut names: Vec<&str> = Vec::new();
    for row in held {
        if !row.handle.is_empty() && !names.contains(&row.handle.as_str()) {
            names.push(&row.handle);
        }
    }
    if names.is_empty() {
        return String::new();
    }
    let unnamed = held.iter().any(|row| row.handle.is_empty());
    let one_holder = names.len() == 1 && !unnamed;
    if unnamed {
        names.push("others");
    }
    let who = match names.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let verb = if one_holder { "holds" } else { "hold" };
    if held.len() == 1 && !more {
        return format!(
            "{who} {verb} a lock on a changed file. Ask them to release it; the merge push may wait on the lock."
        );
    }
    let count = if more {
        String::new()
    } else {
        format!("{} ", held.len())
    };
    format!(
        "{who} {verb} locks on {count}changed files. Ask them to release them; the merge push may wait on the locks."
    )
}

/// What the box draws for `mr` with its branches `ends`, its `reviewers` and `approvals` text, with `reads` for an open one; `when` writes
/// an RFC3339 time as how long ago it was.
#[allow(clippy::too_many_arguments)] // eight unrelated inputs from one caller; a params struct would only rename them
pub(crate) fn merge_box(
    mr: &MergeRequest,
    ends: &Ends,
    reviewers: &[Reviewer],
    gate: &Gate,
    approvals: &str,
    reads: Option<Reads>,
    repo_href: &str,
    when: impl Fn(&str) -> String,
) -> MergeBox {
    let handles = |state: &str, current: bool| -> Vec<String> {
        reviewers
            .iter()
            .filter(|r| r.state == state && r.current == current)
            .map(|r| r.handle.clone())
            .filter(|h| !h.is_empty())
            .collect()
    };
    let (approved, stale, changes) = (
        handles("approved", true),
        handles("approved", false),
        handles("changes_requested", true),
    );
    let change_requests: Vec<ChangeRequest> = reviewers
        .iter()
        .filter(|r| r.state == "changes_requested" && r.current)
        .filter(|r| !r.handle.is_empty() || !r.verdict_comment.trim().is_empty())
        .map(|r| ChangeRequest {
            handle: if r.handle.is_empty() {
                "A reviewer".to_string()
            } else {
                r.handle.clone()
            },
            comment: r.verdict_comment.trim().to_string(),
        })
        .collect();
    let changes_quoted = change_requests.iter().any(|c| !c.comment.is_empty());
    let pending: Vec<String> = reviewers
        .iter()
        .filter(|r| !matches!(r.state.as_str(), "approved" | "changes_requested"))
        .map(|r| r.handle.clone())
        .filter(|h| !h.is_empty())
        .collect();
    let changes_requested = reviewers.iter().any(|r| r.state == "changes_requested" && r.current);
    let overridden = gate.overridden.as_ref().map(|reason| {
        let who = if changes.is_empty() {
            "a reviewer".to_string()
        } else {
            changes.join(", ")
        };
        (who, reason)
    });
    // The ready head of an overridden request says what merging it does; a box that is held only says the review is.
    let overridden_line = overridden
        .as_ref()
        .map(|(who, reason)| format!("Changes requested by {who} are overridden: {reason}"));
    let overridden = overridden.map(|(who, reason)| format!("merged despite changes requested by {who}: {reason}"));
    let required = checks_of(&gate.required);
    let mut shown = MergeBox {
        review_blocked: gate.review(),
        override_stops: gate.overridden.is_some() && gate.checks_block(),
        checks_passed: required.passed,
        check_lines: required.lines,
        check_sentences: required.sentences,
        check_foot: required.foot,
        kind: "ready",
        icon: "ok",
        source: ends.source_name(mr),
        target: ends.target_name(),
        by: String::new(),
        source_exists: false,
        source_deleted: false,
        restore: None,
        when: String::new(),
        revision: None,
        revision_short: String::new(),
        mergeable: Mergeable::default(),
        approvals: Check {
            class: if approved.is_empty() { "muted" } else { "ok" },
            text: approvals.to_string(),
        },
        needs: None,
        has: 0,
        lifted: None,
        needs_none: false,
        approved,
        pending,
        stale,
        blockers: if gate.allowed {
            Vec::new()
        } else {
            gate.blockers.clone()
        },
        overridden: overridden.unwrap_or_default(),
        overridden_line: overridden_line.unwrap_or_default(),
        changes,
        change_requests,
        changes_quoted,
        locked_detail: String::new(),
        locks: None,
        held: Vec::new(),
        held_more: false,
        mine: Vec::new(),
        held_side: false,
        commands: Vec::new(),
        owners: Owners::default(),
    };
    match mr.state.as_str() {
        "merged" => {
            (shown.kind, shown.icon) = ("merged", "merged");
            shown.by = mr.merged_by_handle.clone();
            shown.when = when(&mr.merged_at);
            let rev = if mr.merge_revision.is_empty() {
                &mr.source_head
            } else {
                &mr.merge_revision
            };
            if unhex(rev).is_some() {
                shown.revision = Some(format!("{repo_href}/rev/{}", encode_path(rev)));
                shown.revision_short = rev.chars().take(7).collect();
            }
            return shown;
        }
        "closed" => {
            (shown.kind, shown.icon) = ("closed", "muted");
            shown.by = mr.closed_by_handle.clone();
            shown.when = when(&mr.closed_at);
            shown.source_deleted = !mr.source_deleted_at.is_empty();
            shown.source_exists = !shown.source_deleted && ends.source.is_some();
            if shown.source_deleted {
                shown.restore = source_branch::restore_command(&shown.source, &mr.source_branch);
            }
            return shown;
        }
        // It blocks before anything a read could say, and there is nothing to merge with the client.
        _ if !mr.source_deleted_at.is_empty() => {
            (shown.kind, shown.icon) = ("source_deleted", "err");
            shown.source_deleted = true;
            shown.restore = source_branch::restore_command(&shown.source, &mr.source_branch);
            return shown;
        }
        _ => {}
    }
    let Some(Reads {
        mergeability,
        kinds,
        locks,
    }) = reads
    else {
        (shown.kind, shown.icon) = ("unknown", "muted");
        return shown;
    };
    let conflicts = matches!(mergeability, Mergeability::Conflicts { .. });
    shown.owners = Owners::of(&gate.code_owners, !gate.awaits_approvals());
    shown.mergeable = Mergeable {
        kinds,
        ..Mergeable::from(mergeability)
    };
    let locked = match locks {
        None => {
            let text = "The locks on the source branch could not be read right now.".to_string();
            shown.locks = Some(Check { class: "muted", text });
            false
        }
        Some(Held {
            others,
            mine,
            more,
            whole_branch,
        }) => {
            let (none, one, many, scope) = if whole_branch {
                (
                    "No files locked by others",
                    "file locked",
                    "files locked",
                    " on the branch; the changed files could not be read",
                )
            } else {
                (
                    "No changed files locked by others",
                    "changed file locked",
                    "changed files locked",
                    "",
                )
            };
            // The whole branch's locks are not the viewer's locks in this merge request: the split counts only the
            // changed files.
            let yours = if whole_branch || mine.is_empty() {
                String::new()
            } else {
                format!(", {} by you", mine.len())
            };
            shown.locks = Some(match others.len() {
                0 if !more => Check {
                    class: "ok",
                    text: format!("{none}{yours}"),
                },
                n => {
                    let past = if more {
                        format!("; the branch holds more than the {LOCK_PAGE} locks read")
                    } else {
                        String::new()
                    };
                    let text = format!("{} by others{yours}{scope}{past}", plural(n, one, many));
                    Check { class: "warn", text }
                }
            });
            shown.held_more = more;
            shown.held = others.into_iter().map(|lock| HeldRow::of(lock, &when)).collect();
            shown.locked_detail = locked_detail(&shown.held, more);
            if !whole_branch {
                shown.mine = mine.into_iter().map(|lock| HeldRow::of(lock, &when)).collect();
                shown.held_side = !shown.held.is_empty() || !shown.mine.is_empty();
            }
            !shown.held.is_empty() || more
        }
    };
    (shown.kind, shown.icon) = if mr.draft {
        ("draft", "muted")
    } else if conflicts {
        ("conflicts", "err")
    } else if changes_requested && gate.review() {
        ("changes", "err")
    } else if gate.checks_block() || (!gate.allowed && !gate.blockers.is_empty()) {
        ("blocked", if required.failed { "err" } else { "warn" })
    } else if shown.mergeable.mergeable == "unknown" {
        ("unknown", "warn")
    } else if locked {
        ("locked", "warn")
    } else {
        ("ready", "ok")
    };
    if let Some(icon) = shown
        .owners
        .icon()
        .filter(|_| shown.kind == "blocked" && !required.failed)
    {
        shown.icon = icon;
    }
    // The approvals check warns only when approvals are short: an approval of an older revision stands apart, or none
    // is current while the gate blocks and no current change request explains it.
    let short = !shown.stale.is_empty() || (shown.approved.is_empty() && gate.review() && !changes_requested);
    if !shown.mergeable.mergeable.is_empty() && short {
        let text = if shown.stale.is_empty() || !shown.approved.is_empty() {
            approvals.to_string()
        } else {
            "Not approved at this revision".to_string()
        };
        shown.approvals = Check { class: "warn", text };
    }
    if let Some((given, required)) = gate.asked.filter(|_| gate.overridden.is_none()) {
        let target = &shown.target;
        let count = format!("{given} of {required} approvals for {target}");
        if required == 0 {
            shown.needs_none = true;
            shown.approvals = Check {
                class: "ok",
                text: format!("No approvals needed for {target}"),
            };
        } else if given < required && (!gate.review() || (changes_requested && !gate.awaits_approvals())) {
            // Review asks for the number and does not wait for it: only the round limit does that without an override.
            shown.lifted = Some(approvals_of(required));
            shown.approvals = Check {
                class: "ok",
                text: format!("{count}: round limit reached"),
            };
        } else if given < required && (shown.stale.is_empty() || !shown.approved.is_empty()) {
            shown.approvals = Check {
                class: "err",
                text: count,
            };
            if shown.kind == "blocked" {
                (shown.needs, shown.has) = (Some(approvals_of(required)), given);
            }
        }
    }
    // Code owners that were lifted are said instead of the override of change requests nobody made.
    if shown.owners.shown() {
        let lifted = gate.code_owners.lifted.as_str();
        if lifted == "override" && shown.changes.is_empty() {
            shown.overridden = String::new();
            shown.overridden_line = String::new();
            shown.owners.lifted(lifted, gate.overridden.as_deref());
            if shown.approved.is_empty() {
                shown.approvals = Check {
                    class: "ok",
                    text: "No approvals: overridden".to_string(),
                };
            }
        } else if lifted == "round_limit" && shown.lifted.is_none() {
            shown.owners.lifted(lifted, None);
        }
    }
    if !matches!(shown.kind, "draft" | "changes" | "blocked") {
        shown.commands = commands(mr, ends, conflicts);
    }
    shown
}

#[cfg(test)]
#[path = "merge_box_tests.rs"]
mod tests;
