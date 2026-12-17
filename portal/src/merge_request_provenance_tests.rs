//! The "by" text of the conversation page models: `<agent type> · <model>`, a missing part left out, none for both empty.

use super::*;
use crate::gateway::review::{ReviewComment, Reviewer, TimelineEvent};
use crate::merge_request_timeline::timeline_row;

fn comment(agent_type: &str, model: &str) -> ReviewComment {
    ReviewComment {
        id: "c1".to_string(),
        author_handle: "ann".to_string(),
        body: "text".to_string(),
        file: String::new(),
        line: 0,
        side: String::new(),
        revision: String::new(),
        thread_root: String::new(),
        resolved: false,
        resolved_by_handle: String::new(),
        created_at: String::new(),
        model: model.to_string(),
        agent_type: agent_type.to_string(),
    }
}

fn reviewer(agent_type: &str, model: &str) -> Reviewer {
    Reviewer {
        user_id: "u1".to_string(),
        handle: "ann".to_string(),
        state: "approved".to_string(),
        reviewed_head: String::new(),
        reviewed_at: String::new(),
        rounds: 1,
        current: true,
        verdict_comment: String::new(),
        model: model.to_string(),
        agent_type: agent_type.to_string(),
    }
}

fn event(kind: &str, detail: &str, agent_type: &str, model: &str) -> TimelineEvent {
    TimelineEvent {
        id: "e1".to_string(),
        kind: kind.to_string(),
        actor_id: "u1".to_string(),
        actor_handle: "ann".to_string(),
        detail: detail.to_string(),
        created_at: String::new(),
        model: model.to_string(),
        agent_type: agent_type.to_string(),
    }
}

#[test]
fn by_joins_the_present_parts_and_is_none_for_none() {
    assert_eq!(
        by("core-reviewer", "claude-opus-5-5").as_deref(),
        Some("core-reviewer · claude-opus-5-5")
    );
    assert_eq!(by("core-reviewer", "").as_deref(), Some("core-reviewer"));
    assert_eq!(by("", "claude-opus-5-5").as_deref(), Some("claude-opus-5-5"));
    assert_eq!(by("", ""), None);
    assert_eq!(by("  ", " "), None);
}

#[test]
fn a_comment_carries_its_provenance_whole_half_or_not() {
    let shown = |c: &ReviewComment| shown_comment(c, "/r", 0).by;
    assert_eq!(
        shown(&comment("core-reviewer", "claude-opus-5-5")).as_deref(),
        Some("core-reviewer · claude-opus-5-5")
    );
    assert_eq!(shown(&comment("core-reviewer", "")).as_deref(), Some("core-reviewer"));
    assert_eq!(shown(&comment("", "")), None);
}

#[test]
fn a_reviewer_row_carries_the_verdict_provenance_whole_half_or_not() {
    assert_eq!(
        reviewer_row(&reviewer("core-reviewer", "claude-opus-5-5"))
            .by
            .as_deref(),
        Some("core-reviewer · claude-opus-5-5")
    );
    assert_eq!(
        reviewer_row(&reviewer("", "claude-opus-5-5")).by.as_deref(),
        Some("claude-opus-5-5")
    );
    assert_eq!(reviewer_row(&reviewer("", "")).by, None);
}

#[test]
fn only_a_reviewed_timeline_row_carries_provenance() {
    let row = |e: &TimelineEvent| timeline_row(e, "/r", 0);
    assert_eq!(
        row(&event("reviewed", "approve", "core-reviewer", "claude-opus-5-5"))
            .by
            .as_deref(),
        Some("core-reviewer · claude-opus-5-5")
    );
    assert_eq!(
        row(&event("reviewed", "approve", "core-reviewer", "")).by.as_deref(),
        Some("core-reviewer")
    );
    assert_eq!(row(&event("reviewed", "approve", "", "")).by, None);
    assert_eq!(row(&event("opened", "", "core-reviewer", "claude-opus-5-5")).by, None);
}
