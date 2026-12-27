//! The merge box at the foot of a merge request's Conversation page: its state from the merge request and its
//! reviewers, the required checks and the locks, with the Lore client commands that merge it. What the box says of a
//! merge from the page, and its button, is [`crate::merge_action`]'s.

use serde::Serialize;

use crate::branch_names::Ends;
use crate::checks::{self, State};
use crate::gateway::review::{CodeOwnersGate, MergeRequest, MergeRequestView, Reviewer};
use crate::gateway::LOCK_PAGE;
use crate::lock_rows::{plural, Held, HeldRow};
use crate::merge_action::Action;
use crate::pages::encode_path;
use crate::pages_history::unhex;
use crate::source_branch;

#[path = "merge_box_commands.rs"]
mod commands;
#[path = "merge_box_reads.rs"]
mod reads;

use commands::locked_detail;
pub(crate) use commands::shell_safe;
pub(crate) use commands::{commands, Line};
#[cfg(test)]
use commands::{merge_message, MERGE_SUBCOMMANDS};
#[cfg(test)]
pub(crate) use reads::KIND_CAP;
pub(crate) use reads::{read, Mergeability, Mergeable, Reads, Unknown};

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
    /// Review does not wait for the missing ones, since nobody but the author may give one.
    waived: bool,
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
            waived: view.approvals_waived,
            code_owners: view.code_owners.clone(),
            required: view.required_checks.as_deref().map_or_else(Vec::new, |required| {
                checks::required(required, view.statuses.as_deref().unwrap_or_default())
            }),
        }
    }

    /// The override's reason while it is active.
    pub(crate) fn overridden(&self) -> Option<&str> {
        self.overridden.as_deref()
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
struct ChangeRequest {
    handle: String,
    comment: String,
}

/// The box as the template draws it; `kind` picks its head: `merged`, `closed`, `source_deleted`, `draft`, `conflicts`,
/// `changes`, `blocked`, `unknown`, `locked` or `ready`.
#[derive(Serialize)]
pub(crate) struct MergeBox {
    pub(crate) kind: &'static str,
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
    /// The number not waited for because nobody but the author may review, "2 approvals".
    waived: Option<String>,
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
    /// What the box says and offers of a merge from the page.
    pub(crate) action: Option<Action>,
    /// Merged from the page by a squash: the source's own revisions are not in the target.
    pub(crate) squashed: bool,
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
        waived: None,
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
        action: None,
        squashed: false,
    };
    match mr.state.as_str() {
        "merged" => {
            (shown.kind, shown.icon) = ("merged", "merged");
            shown.by = mr.merged_by_handle.clone();
            // The head says where it went without a time rather than with an unknown one.
            if !mr.merged_at.is_empty() {
                shown.when = when(&mr.merged_at);
            }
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
        } else if given < required && gate.waived {
            shown.waived = Some(approvals_of(required));
            shown.approvals = Check {
                class: "ok",
                text: format!("{count}: nobody else can review"),
            };
        } else if given < required && (!gate.review() || (changes_requested && !gate.awaits_approvals())) {
            // Review asks for the number and does not wait for it: what is left without an override is the round limit.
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
