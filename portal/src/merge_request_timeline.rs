//! The timeline rows of a merge request's Conversation page.

use serde::Serialize;

use crate::gateway::review::TimelineEvent;
use crate::history_pages::READS_TIME;
use crate::merge_request_pages::{by, when};
use crate::pages::encode_path;
use crate::pages_history::unhex;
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
    rev_short: String,
    rev_href: Option<String>,
    extra: String,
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

pub(crate) fn timeline_row(event: &TimelineEvent, repo_href: &str, now: u64) -> TimelineRow {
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
        rev_short: String::new(),
        rev_href: None,
        extra: String::new(),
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
        other => {
            row.extra = other.to_string();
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
