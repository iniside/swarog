//! The timeline rows of a merge request's Conversation page.

use serde::Serialize;

use crate::gateway::review::TimelineEvent;
use crate::history_pages::READS_TIME;
use crate::merge_request_pages::{by, when};
use crate::pages::encode_path;
use crate::pages_history::unhex;
use crate::source_branch::{self, branch, history_stays, mono, person, plain, rev, Segment};
use crate::{read_budget, Portal};

/// Timeline events per page.
const TIMELINE_LIMIT: i64 = 100;

#[derive(Serialize)]
pub(crate) struct TimelineRow {
    tone: &'static str,
    icon: &'static str,
    actor: String,
    lead: &'static str,
    handles: Vec<String>,
    removed: Vec<String>,
    file: String,
    /// The rest of a row about the source branch.
    tail: Vec<Segment>,
    rev_short: String,
    rev_href: Option<String>,
    when: String,
    /// `<agent type> · <model>` of a verdict; none without provenance.
    pub(crate) by: Option<String>,
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

fn timeline_rev(detail: &str, repo_href: &str) -> (String, Option<String>) {
    if detail.is_empty() {
        return (String::new(), None);
    }
    let short: String = detail.chars().take(7).collect();
    let href = unhex(detail).map(|_| format!("{repo_href}/rev/{}", encode_path(detail)));
    (short, href)
}

/// The source branch of the merge request a timeline is of.
pub(crate) struct Source<'a> {
    pub(crate) name: String,
    pub(crate) id: &'a str,
    /// The source head, which is what a merged request merged.
    pub(crate) head: &'a str,
}

/// What the rule is called in Settings.
const RULE: &str = "the repository rule “Delete the source branch after a merge”";

/// "The source branch <name> was deleted[ at rev:X]" of a delete, or "<lead> ... but it had moved" when `head`, the one
/// it was deleted at, is not the merged one: a push landed in the same moment.
fn deletion(source: &Source<'_>, head: &str, by_rule: bool, actor: &str) -> Vec<Segment> {
    let moved = !head.is_empty() && !head.eq_ignore_ascii_case(source.head);
    let mut tail = Vec::new();
    if actor.is_empty() {
        tail.push(plain("The source branch "));
        tail.push(branch(&source.name));
        tail.push(plain(" was deleted"));
    } else {
        tail.push(plain("deleted the source branch "));
        tail.push(branch(&source.name));
    }
    if moved {
        if by_rule {
            tail.push(plain(format!(" by {RULE}")));
        }
        tail.extend([
            plain(", but it had moved: "),
            mono(rev(head)),
            plain(" was archived, not the merged "),
            mono(rev(source.head)),
            plain(". "),
        ]);
        tail.extend(history_stays(&source.name, source.id));
        return tail;
    }
    if !head.is_empty() {
        tail.push(plain(" at "));
        tail.push(mono(rev(head)));
    }
    if by_rule {
        tail.push(plain(format!(" by {RULE}")));
    }
    tail
}

/// A branch found gone after a delete was asked for, its answer lost: who deleted it is not known, so it says who asked,
/// never who deleted.
fn asked(source: &Source<'_>, head: &str, by: Option<Segment>) -> Vec<Segment> {
    let mut tail = vec![plain("The source branch "), branch(&source.name), plain(" was deleted")];
    if !head.is_empty() {
        tail.push(plain(" at "));
        tail.push(mono(rev(head)));
    }
    if let Some(by) = by {
        tail.push(plain(", asked for by "));
        tail.push(by);
    }
    tail
}

pub(crate) fn timeline_row(event: &TimelineEvent, source: &Source<'_>, repo_href: &str, now: u64) -> TimelineRow {
    let actor = event.actor_handle.trim().to_string();
    let empty = actor.is_empty();
    let when = when(&event.created_at, now);
    let mut row = TimelineRow {
        tone: "",
        icon: "branch",
        actor,
        lead: "",
        handles: Vec::new(),
        removed: Vec::new(),
        file: String::new(),
        tail: Vec::new(),
        rev_short: String::new(),
        rev_href: None,
        when,
        by: None,
    };
    match event.kind.as_str() {
        "opened" => {
            row.lead = if empty { "Opened" } else { "opened" };
        }
        "ready" => {
            row.icon = "ok";
            row.lead = if empty {
                "Marked ready for review"
            } else {
                "marked ready for review"
            };
        }
        "edited" => {
            row.icon = "edit";
            row.lead = if empty {
                "Edited title or description"
            } else {
                "edited title or description"
            };
        }
        "reviewers" => {
            row.icon = "user";
            let mut added = Vec::new();
            let mut removed = Vec::new();
            for part in event.detail.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                if let Some(handle) = part.strip_prefix('+') {
                    if !handle.is_empty() {
                        added.push(handle.to_string());
                    }
                } else if let Some(handle) = part.strip_prefix('-') {
                    if !handle.is_empty() {
                        removed.push(handle.to_string());
                    }
                }
            }
            if !added.is_empty() {
                row.lead = if empty {
                    "Requested review from"
                } else {
                    "requested review from"
                };
                row.handles = added;
                row.removed = removed;
            } else if !removed.is_empty() {
                row.lead = if empty { "Removed reviewer" } else { "removed reviewer" };
                row.handles = removed;
            } else {
                row.lead = if empty {
                    "Updated reviewers"
                } else {
                    "updated reviewers"
                };
            }
        }
        "pushed" => {
            row.icon = "commit";
            row.lead = if empty { "Pushed" } else { "pushed" };
            (row.rev_short, row.rev_href) = timeline_rev(&event.detail, repo_href);
        }
        "reviewed" => {
            row.by = by(&event.agent_type, &event.model);
            match event.detail.as_str() {
                "approve" => {
                    row.tone = " ok";
                    row.icon = "ok";
                    row.lead = if empty { "Approved" } else { "approved" };
                }
                "request_changes" => {
                    row.tone = " err";
                    row.icon = "err";
                    row.lead = if empty {
                        "Requested changes"
                    } else {
                        "requested changes"
                    };
                }
                _ => {
                    row.icon = "user";
                    row.lead = if empty { "Reviewed" } else { "reviewed" };
                }
            }
        }
        "resolved" => {
            row.tone = " ok";
            row.icon = "ok";
            row.lead = if empty {
                "Resolved a thread"
            } else {
                "resolved a thread"
            };
            if !event.detail.is_empty() && !is_uuid(&event.detail) {
                row.file = event.detail.clone();
            }
        }
        "closed" => {
            row.tone = " err";
            row.icon = "err";
            row.lead = if empty { "Closed" } else { "closed" };
        }
        "reopened" => {
            row.lead = if empty { "Reopened" } else { "reopened" };
        }
        "merged" => {
            row.tone = " ok";
            row.icon = "merged";
            (row.rev_short, row.rev_href) = timeline_rev(&event.detail, repo_href);
            row.lead = match (empty, row.rev_short.is_empty()) {
                (true, true) => "Merged",
                (true, false) => "Merged as",
                (false, true) => "merged",
                (false, false) => "merged as",
            };
        }
        "overridden" => {
            row.tone = " warn";
            row.icon = "warn";
            (row.rev_short, row.rev_href) = timeline_rev(&event.detail, repo_href);
            row.lead = match (empty, row.rev_short.is_empty()) {
                (true, true) => "Overrode review blockers",
                (true, false) => "Overrode review blockers at",
                (false, true) => "overrode review blockers",
                (false, false) => "overrode review blockers at",
            };
        }
        "source_deleted" => {
            row.tone = " err";
            row.icon = "err";
            row.actor.clear();
            row.tail = vec![plain("The source branch "), branch(&source.name), plain(" was deleted")];
        }
        "source_restored" => {
            row.actor.clear();
            row.tail = vec![
                plain("The source branch "),
                branch(&source.name),
                plain(" was restored"),
            ];
            if !event.detail.is_empty() {
                row.tail.extend([plain(" at "), mono(rev(&event.detail))]);
            }
        }
        "branch_deleted" => {
            row.tail = deletion(source, &event.detail, false, &row.actor);
        }
        "branch_deleted_by_rule" => {
            row.actor.clear();
            row.tail = deletion(source, &event.detail, true, "");
        }
        "branch_deletion_asked" => {
            let by = (!row.actor.is_empty()).then(|| person(&row.actor));
            row.actor.clear();
            row.tail = asked(source, &event.detail, by);
        }
        "branch_deletion_asked_by_rule" => {
            row.actor.clear();
            row.tail = asked(source, &event.detail, Some(plain(RULE)));
        }
        "branch_kept" => {
            row.tone = " err";
            row.icon = "err";
            row.actor.clear();
            row.tail = vec![
                plain("The repository rule did not delete "),
                branch(&source.name),
                plain(format!(": {}", source_branch::kept(&event.detail))),
            ];
        }
        // A kind this portal does not know: a line that says nothing wrong, never the kind's own name.
        _ => {
            row.lead = if row.actor.is_empty() {
                "Updated the merge request"
            } else {
                "updated the merge request"
            };
        }
    }
    row
}

/// The first page of merge request `mr`'s timeline, read with `bearer` (none: `review.publicTimeline`); empty when
/// the read fails or runs late, which marks the page partial.
pub(crate) async fn read_timeline(portal: &Portal, bearer: Option<&str>, mr: &str) -> Vec<TimelineEvent> {
    let review = portal.gateway.review_as(bearer);
    let what = format!("the timeline of merge request {mr}");
    read_budget::within(READS_TIME, &what, review.timeline(mr, "", TIMELINE_LIMIT))
        .await
        .map(|page| page.items)
        .unwrap_or_default()
}
