//! What the merge box says of a merge from this page (D4 to D9 of the portal merge): the merge under way, why the
//! last one did not happen, the answer of the button, who may press it and the confirmation it opens. The state and
//! texts are UILayout/portal/merge-box-states.html's. `None` leaves the box as [`crate::merge_box`] draws it.

use serde::Serialize;

use crate::branch_names::Ends;
use crate::gateway::review::{MergeRefusal, MergeRequest, RefusedPath, RunningMerge};
use crate::merge_box::{commands, Line};
use crate::merge_request_forms::sentence;
use crate::source_branch::{self, Segment};

/// The dialog that confirms the merge, and `?confirm=` naming it.
pub(crate) const MERGE_DIALOG: &str = "merge";
/// The same of the squash.
pub(crate) const SQUASH_DIALOG: &str = "squash";

/// Whether the squash is offered beside the merge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Squash {
    Offered,
    /// The request implements a step in the tracker.
    Step,
    /// Whether it does was not read.
    Unknown,
}

/// What one press of the button came to; a press that merged, or that a merge under way took, is a redirect.
pub(crate) enum Outcome {
    /// Review answered why nothing was merged.
    Refused(MergeRefusal),
    /// The merge gate closed while the page was open: review's sentence.
    Closed(String),
    /// The source was pushed since the page was drawn.
    SourceMoved,
    /// Review refuses the caller: its sentence.
    Forbidden(String),
    /// The gateway has no such op.
    Unoffered,
    /// The server merges but does not squash.
    NoSquash,
    /// The repository token could not be had, so nothing was sent.
    NoSignIn,
    /// No answer: the merge may have happened or may still run.
    Unanswered,
}

/// What the box is drawn for.
pub(crate) struct Situation<'a> {
    pub(crate) mr: &'a MergeRequest,
    pub(crate) ends: &'a Ends,
    /// The box's head as [`crate::merge_box`] chose it.
    pub(crate) kind: &'a str,
    pub(crate) running: Option<&'a RunningMerge>,
    /// The kept reason the last merge at this source head did not happen.
    pub(crate) last: Option<&'a MergeRefusal>,
    pub(crate) outcome: Option<&'a Outcome>,
    pub(crate) merge_allowed: bool,
    /// The handle of the signed-in user who may act here; none for a visitor or a public reader.
    pub(crate) viewer: Option<&'a str>,
    /// Whether that user was read to hold `write`.
    pub(crate) writes: bool,
    /// Whether the repository deletes a merged source branch; none when its rules were not read.
    pub(crate) cleanup: Option<bool>,
    pub(crate) squash: Squash,
    /// The source's own revisions as the page counts them: "18", "100+".
    pub(crate) revisions: Option<&'a str>,
    /// The active override's reason.
    pub(crate) overridden: Option<&'a str>,
    /// How long ago an RFC3339 time was.
    pub(crate) when: &'a dyn Fn(&str) -> String,
}

#[derive(Serialize)]
pub(crate) struct Head {
    /// The icon's colour class.
    class: &'static str,
    /// `merged`, `err`, `clock` or `warn`.
    icon: &'static str,
    /// `alert` for a refusal, `status` while it runs.
    role: &'static str,
    title: Vec<Segment>,
    detail: Vec<Segment>,
}

#[derive(Serialize)]
pub(crate) struct FileRow {
    path: String,
    note: String,
}

/// The button and the dialog that confirms it.
#[derive(Serialize)]
pub(crate) struct Button {
    /// `merge` or `squash`: the kind sent and the dialog's id.
    kind: &'static str,
    label: &'static str,
    title: String,
    submit: String,
    source: String,
    head: String,
    head_short: String,
    target: String,
    message: String,
    /// What becomes of the source branch; none when the rules were not read.
    branch: Option<String>,
    overridden: Option<String>,
}

#[derive(Default, Serialize)]
pub(crate) struct Action {
    /// Replaces the box's head, checks and feet.
    pub(crate) head: Option<Head>,
    /// The page's own URL with its comment page: what a reload reads, never the address a press posted to.
    pub(crate) page: String,
    pub(crate) files: Vec<FileRow>,
    /// The words beside the button or the link, empty for none.
    pub(crate) hint: String,
    /// A link that reads the page again.
    pub(crate) reload: bool,
    pub(crate) button: Option<Button>,
    /// The second button; never without the first.
    pub(crate) squash: Option<Button>,
    /// What a press came to that the box as it is now no longer lets retry: said over the page.
    pub(crate) refused: Option<Vec<Segment>>,
    /// The running state reloads the page on its own.
    pub(crate) live: bool,
    /// The Lore client commands drawn under the box, with their heading.
    pub(crate) solve: Vec<Line>,
}

/// What a refusal is told as: `past` after a reload, the rest right after the press.
struct Told {
    title: Vec<Segment>,
    detail: Vec<Segment>,
    past: Vec<Segment>,
    hint: String,
    /// The button is offered again.
    retry: bool,
    reload: bool,
    /// The commands shown: with the conflicts to solve, or the plain merge.
    commands: Option<bool>,
}

fn text(text: impl Into<String>) -> Segment {
    source_branch::plain(text)
}

fn branch(name: &str) -> Segment {
    source_branch::branch(name)
}

/// The holders of the locks in the way, each once; "Somebody" for none known.
pub(crate) fn holders(paths: &[RefusedPath]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for path in paths {
        if !path.owner_handle.is_empty() && !names.contains(&path.owner_handle.as_str()) {
            names.push(&path.owner_handle);
        }
    }
    match names.split_last() {
        None => "Somebody".to_string(),
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

fn told(refusal: &MergeRefusal, source: &str, target: &str) -> Told {
    let mut told = Told {
        title: vec![text("Not merged")],
        detail: vec![text(sentence(&refusal.text))],
        past: vec![text("Nothing was merged.")],
        hint: String::new(),
        retry: true,
        reload: false,
        commands: None,
    };
    let titled = |told: &mut Told, title: Vec<Segment>, detail: Vec<Segment>, past: Vec<Segment>, hint: &str| {
        told.title = title;
        told.detail = detail;
        told.past = past;
        told.hint = hint.to_string();
    };
    let all = |kind: &str| !refusal.paths.is_empty() && refusal.paths.iter().all(|p| p.kind == kind);
    match refusal.reason.as_str() {
        "conflicts" => {
            told.retry = false;
            told.commands = Some(true);
            if all("binary") {
                titled(
                    &mut told,
                    vec![text("Not merged: a binary file changed on both sides")],
                    vec![text("A binary file cannot be combined. One version has to be chosen.")],
                    vec![text("A binary file changed on both sides, so nothing was merged.")],
                    "Choose the version in your working copy, push, then merge again.",
                );
            } else if all("link") {
                titled(
                    &mut told,
                    vec![text("Not merged: a link changed")],
                    vec![
                        text("This request and "),
                        branch(target),
                        text(" disagree on a link to another repository. This page cannot merge that."),
                    ],
                    vec![text(
                        "A link to another repository changed on both sides, so nothing was merged.",
                    )],
                    "",
                );
                told.hint =
                    format!("Merge {target} into the source branch with the Lore client, push, then merge again.");
            } else {
                titled(
                    &mut told,
                    vec![text("Not merged: conflicts with "), branch(target)],
                    vec![text("These files changed on both sides.")],
                    vec![text("Both branches changed the same files, so nothing was merged.")],
                    "",
                );
                told.hint = format!("Bring {target} into the source branch, resolve them, push, then merge again.");
            }
        }
        "locked" => {
            let who = holders(&refusal.paths);
            told.retry = false;
            titled(
                &mut told,
                vec![text("Not merged: a file is locked")],
                vec![text(format!("{who} holds a lock on a file this request changes."))],
                vec![text(format!(
                    "{who} holds a lock on a file it changes, so nothing was merged."
                ))],
                "",
            );
            told.hint = format!("Ask {who} to release it, then merge again.");
        }
        "target_moved" => titled(
            &mut told,
            vec![text("Not merged: "), branch(target), text(" moved")],
            vec![
                branch(target),
                text(" got a new revision while merging. Nothing was merged."),
            ],
            vec![
                branch(target),
                text(" got a new revision while merging, so nothing was merged."),
            ],
            "Try again.",
        ),
        "source_moved" => {
            told.retry = false;
            told.reload = true;
            titled(
                &mut told,
                vec![text("Not merged: the source branch moved")],
                vec![branch(source), text(" has new revisions since you opened this page.")],
                vec![branch(source), text(" got new revisions, so nothing was merged.")],
                "Reload, look at the new revisions, then merge again.",
            );
        }
        "unreachable" | "not_sent" => titled(
            &mut told,
            vec![text("Not merged: the Lore server is not reachable")],
            vec![text("Nothing was merged.")],
            vec![text("The Lore server was not reachable, so nothing was merged.")],
            "Try again in a moment.",
        ),
        "busy" => titled(
            &mut told,
            vec![text("Not merged: the server is busy")],
            vec![text("It is building other merges. Nothing was merged.")],
            vec![text("The server was building other merges, so nothing was merged.")],
            "Try again in a moment.",
        ),
        "too_slow" | "too_late" | "timed_out" => titled(
            &mut told,
            vec![text("Not merged: preparing the merge took too long")],
            vec![text("Nothing was merged.")],
            vec![text("Preparing the merge took too long, so nothing was merged.")],
            "Try again. If it stays so, merge with the Lore client.",
        ),
        "no_common_history" => titled(
            &mut told,
            vec![text("Not merged: no common history found")],
            vec![
                text("No common revision of "),
                branch(source),
                text(" and "),
                branch(target),
                text(" was found."),
            ],
            vec![text(
                "No common revision of the two branches was found, so nothing was merged.",
            )],
            "Try again, and merge with the Lore client if it stays so.",
        ),
        "not_found" => {
            told.retry = false;
            told.reload = true;
            titled(
                &mut told,
                vec![text("Not merged: the repository or a branch is gone")],
                vec![text("The repository or one of the branches is not on the server.")],
                vec![text(
                    "The repository or one of the branches was not on the server, so nothing was merged.",
                )],
                "Reload the page.",
            );
        }
        "target_gone" => {
            told.retry = false;
            titled(
                &mut told,
                vec![text("Not merged: "), branch(target), text(" was deleted")],
                vec![text("Nothing was merged.")],
                vec![branch(target), text(" was deleted, so nothing was merged.")],
                "",
            );
        }
        "token_refused" => titled(
            &mut told,
            vec![text("Not merged: sign in again")],
            vec![text("The Lore server did not accept your sign-in for this repository.")],
            vec![text(
                "The Lore server did not accept the sign-in, so nothing was merged.",
            )],
            "Sign in again, then merge.",
        ),
        "not_allowed" => {
            told.retry = false;
            let by = if refusal.by_handle.is_empty() {
                "That user"
            } else {
                &refusal.by_handle
            };
            titled(
                &mut told,
                vec![text("Not merged: you cannot push to "), branch(target)],
                vec![text("The Lore server refused the push. Your rights may have changed.")],
                vec![
                    text(format!("The Lore server refused the push: {by} may not push to ")),
                    branch(target),
                    text("."),
                ],
                "Ask a lead or an admin of this repository to merge it.",
            );
        }
        "not_set_up" => {
            told.retry = false;
            told.commands = Some(false);
            titled(
                &mut told,
                vec![text("Not merged: merging from this page is not set up")],
                vec![text("This server cannot merge from the portal.")],
                vec![text("Merging from this page is not set up on this server.")],
                "Merge with the Lore client.",
            );
        }
        _ => told.hint = "Try again, and merge with the Lore client if it stays so.".to_string(),
    }
    told
}

pub(crate) fn head(
    class: &'static str,
    icon: &'static str,
    role: &'static str,
    title: Vec<Segment>,
    detail: Vec<Segment>,
) -> Option<Head> {
    Some(Head {
        class,
        icon,
        role,
        title,
        detail,
    })
}

fn refused(title: Vec<Segment>, detail: Vec<Segment>) -> Option<Head> {
    head("err", "err", "alert", title, detail)
}

pub(crate) fn files(paths: &[RefusedPath], total: i64) -> Vec<FileRow> {
    let mut rows: Vec<FileRow> = paths
        .iter()
        .map(|p| FileRow {
            path: p.path.clone(),
            note: match p.kind.as_str() {
                "link" => "link".to_string(),
                _ => p.owner_handle.clone(),
            },
        })
        .collect();
    let more = total - rows.len() as i64;
    if more > 0 {
        rows.push(FileRow {
            path: format!("and {more} more"),
            note: String::new(),
        });
    }
    rows
}

/// The message review gives the merge revision's first line.
fn message(source: &str, mr: &MergeRequest) -> String {
    let fold = |words: &str| words.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("Merge {}: {} (!{})", fold(source), fold(&mr.title), mr.number)
}

impl Situation<'_> {
    /// The source branch after a squash, whose own revisions the target never gets.
    fn squashed_branch(&self, target: &str) -> String {
        let become_one = match self.revisions {
            Some("1") => format!("Its revision becomes one new revision on {target}."),
            Some(count) => format!("All {count} revisions become one revision on {target}."),
            None => format!("All its revisions become one revision on {target}."),
        };
        let unused = format!("its own revisions are not on {target}.");
        match self.cleanup {
            Some(true) => format!(
                "{become_one} The source branch is deleted after the merge (branch cleanup is on). It can be brought \
                 back, but do not use it further: {unused}"
            ),
            Some(false) => format!("{become_one} The source branch stays. Do not use it further: {unused}"),
            None => format!("{become_one} Do not use the source branch further: {unused}"),
        }
    }

    /// `action` with the squash beside its button, and the hint beside both where it has none.
    fn with_squash(&self, mut action: Action) -> Action {
        let Some(button) = &action.button else {
            return action;
        };
        let target = &button.target;
        let overridden = button.overridden.is_some();
        let mut hint = Vec::new();
        if overridden {
            hint.push("Locks and required checks still apply.".to_string());
        }
        let squash = match self.squash {
            Squash::Offered => {
                if !overridden {
                    hint.push(format!("Squash makes one revision on {target}."));
                }
                Some(Button {
                    kind: SQUASH_DIALOG,
                    label: if overridden { "Squash with override" } else { "Squash" },
                    title: format!("Squash and merge !{}?", self.mr.number),
                    submit: format!("Squash into {target}{}", if overridden { " with override" } else { "" }),
                    source: button.source.clone(),
                    head: button.head.clone(),
                    head_short: button.head_short.clone(),
                    target: target.clone(),
                    message: button.message.clone(),
                    branch: Some(self.squashed_branch(target)),
                    overridden: button.overridden.clone(),
                })
            }
            Squash::Step => {
                hint.push(
                    "No Squash: this request implements a step in the tracker, and finishing the step needs a merge."
                        .to_string(),
                );
                None
            }
            Squash::Unknown => {
                hint.push(
                    "No Squash: whether this request implements a step in the tracker could not be read.".to_string(),
                );
                None
            }
        };
        action.squash = squash;
        if action.hint.is_empty() {
            action.hint = hint.join(" ");
        }
        action
    }

    fn button(&self) -> Option<Button> {
        // The view alone says whether it may be merged, the box whether it is ready now, and only a user who may
        // write is offered it.
        if self.kind != "ready" || !self.merge_allowed || !self.writes || self.viewer.is_none() {
            return None;
        }
        let (source, target) = (self.ends.source_name(self.mr), self.ends.target_name());
        let overridden = self.overridden.map(str::to_string);
        let (label, with) = match overridden {
            Some(_) => ("Merge with override", " with override"),
            None => ("Merge", ""),
        };
        Some(Button {
            kind: MERGE_DIALOG,
            label,
            title: format!("Merge !{}?", self.mr.number),
            submit: format!("Merge into {target}{with}"),
            head: self.mr.source_head.clone(),
            head_short: self.mr.source_head.chars().take(7).collect(),
            message: message(&source, self.mr),
            branch: self.cleanup.map(|deletes| {
                if deletes {
                    "The source branch is deleted after the merge (branch cleanup is on). It can be brought back."
                } else {
                    "The source branch stays. You can delete it from this page afterwards."
                }
                .to_string()
            }),
            source,
            target,
            overridden,
        })
    }

    fn running_action(&self, running: &RunningMerge) -> Action {
        let target = self.ends.target_name();
        let mine = self.viewer.is_some_and(|viewer| viewer == running.by_handle);
        let (title, detail) = if mine {
            (
                vec![text("Still merging into "), branch(&target)],
                vec![text(
                    "No answer yet. The result shows here once it is known. The request cannot be closed while this runs.",
                )],
            )
        } else {
            let title = if running.by_handle.is_empty() {
                "A merge is running".to_string()
            } else {
                format!("{} is merging this request", running.by_handle)
            };
            (
                vec![text(title)],
                vec![text(format!(
                    "Started {}. It cannot be merged again or closed while this runs.",
                    (self.when)(&running.started_at)
                ))],
            )
        };
        Action {
            head: head("muted", "clock", "status", title, detail),
            reload: true,
            live: true,
            ..Action::default()
        }
    }

    /// The box as it is now under what the press came to, when that could be tried again but the box is not ready any
    /// more; the target that moved may have brought conflicts.
    fn not_ready(&self, title: &[Segment], detail: &[Segment]) -> Option<Action> {
        if self.kind == "ready" {
            return None;
        }
        let said = title.iter().chain([&text(". ")]).chain(detail).cloned().collect();
        Some(Action {
            refused: Some(said),
            ..Action::default()
        })
    }

    fn refusal_action(&self, refusal: &MergeRefusal, kept: bool) -> Action {
        let (source, target) = (self.ends.source_name(self.mr), self.ends.target_name());
        let mut told = told(refusal, &source, &target);
        if told.retry && !kept {
            if let Some(action) = self.not_ready(&told.title, &told.detail) {
                return action;
            }
        }
        let button = if told.retry || (kept && refusal.reason != "not_set_up") {
            self.button()
        } else {
            None
        };
        told.reload |= told.retry && button.is_none();
        let (title, detail, hint) = if kept {
            let who = if refusal.by_handle.is_empty() {
                "Somebody"
            } else {
                &refusal.by_handle
            };
            let mut detail = vec![text(format!("{who} started it {}. ", (self.when)(&refusal.at)))];
            detail.extend(told.past);
            let hint = match refusal.reason.as_str() {
                "locked" | "not_allowed" => told.hint,
                _ if button.is_some() => "Try again.".to_string(),
                _ => told.hint,
            };
            (vec![text("The last merge did not go through")], detail, hint)
        } else {
            (told.title, told.detail, told.hint)
        };
        let head = if kept {
            head("warn", "warn", "status", title, detail)
        } else {
            refused(title, detail)
        };
        Action {
            head,
            files: files(&refusal.paths, refusal.paths_total),
            hint,
            reload: told.reload,
            button,
            solve: told
                .commands
                .map_or_else(Vec::new, |conflicts| commands(self.mr, self.ends, conflicts)),
            ..Action::default()
        }
    }

    fn outcome_action(&self, outcome: &Outcome) -> Action {
        match outcome {
            Outcome::Refused(refusal) => self.refusal_action(refusal, false),
            Outcome::SourceMoved => {
                let refusal = MergeRefusal {
                    reason: "source_moved".to_string(),
                    ..MergeRefusal::default()
                };
                self.refusal_action(&refusal, false)
            }
            Outcome::Closed(reason) => {
                let why = reason
                    .strip_prefix("the merge request may not be merged: ")
                    .map(|why| format!("Something changed since you opened this page: {why}."))
                    .unwrap_or_else(|| sentence(reason));
                Action {
                    head: refused(
                        vec![text("Not merged: this request may no longer be merged")],
                        vec![text(why)],
                    ),
                    hint: "Reload to see what stands in the way.".to_string(),
                    reload: true,
                    ..Action::default()
                }
            }
            Outcome::Forbidden(reason) => Action {
                head: refused(vec![text("Not merged")], vec![text(sentence(reason))]),
                ..Action::default()
            },
            Outcome::Unoffered => Action {
                head: head(
                    "warn",
                    "warn",
                    "alert",
                    vec![text("Merging from this page is not available")],
                    vec![text("This server does not offer it. Merge with the Lore client.")],
                ),
                solve: commands(self.mr, self.ends, false),
                ..Action::default()
            },
            Outcome::NoSquash => {
                let title = vec![text("Not merged: this server does not squash")];
                let detail = vec![text("Nothing was merged.")];
                self.not_ready(&title, &detail).unwrap_or_else(|| Action {
                    head: refused(title, detail),
                    hint: "Merge the request instead.".to_string(),
                    button: self.button(),
                    ..Action::default()
                })
            }
            Outcome::NoSignIn => {
                let title = vec![text("Not merged: your sign-in could not be renewed")];
                let detail = vec![text("Nothing was merged.")];
                self.not_ready(&title, &detail).unwrap_or_else(|| Action {
                    head: refused(title, detail),
                    hint: "Try again. If it stays so, sign in again.".to_string(),
                    button: self.button(),
                    ..Action::default()
                })
            }
            Outcome::Unanswered => Action {
                head: head(
                    "warn",
                    "warn",
                    "alert",
                    vec![text("No answer from the server")],
                    vec![text(
                        "The merge may have happened, or may still be running. Reload to see before you merge again.",
                    )],
                ),
                reload: true,
                ..Action::default()
            },
        }
    }

    /// What the box says and offers, `None` to leave it as it is.
    pub(crate) fn action(&self) -> Option<Action> {
        if self.mr.state != "open" {
            return None;
        }
        if let Some(running) = self.running {
            return Some(self.running_action(running));
        }
        if let Some(outcome) = self.outcome {
            let action = self.outcome_action(outcome);
            return Some(match outcome {
                Outcome::NoSquash => action,
                _ => self.with_squash(action),
            });
        }
        // What the box reads now comes before what was kept: a kept refusal is said on a ready request only.
        if self.kind != "ready" {
            return None;
        }
        if let Some(refusal) = self.last {
            return Some(self.with_squash(self.refusal_action(refusal, true)));
        }
        self.button().map(|button| {
            self.with_squash(Action {
                button: Some(button),
                ..Action::default()
            })
        })
    }
}
