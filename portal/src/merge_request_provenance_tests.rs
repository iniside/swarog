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
    let source = Source {
        name: "feature".to_string(),
        id: "",
        head: "",
    };
    let row = |e: &TimelineEvent| timeline_row(e, &source, "/r", 0);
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

mod page {
    use axum::http::StatusCode;
    use serde_json::json;

    use super::super::tests::{fixture, BOB, BOB_HANDLE};
    use crate::fake_gateway::review::NOW;
    use crate::fake_issuer::{HANDLE, USER_ID};

    const CHIP: &str = r#"<span class="prov">core-reviewer · claude-opus-5-5</span>"#;

    /// A comment, a reply, a reviewer and a reviewed timeline row, each with `provenance` or none.
    async fn page_with(agent_type: &str, model: &str) -> String {
        let f = fixture().await;
        {
            let mut state = f.gateway.state.lock().unwrap();
            let comments = state.reviews.comments.entry(f.mine.clone()).or_default();
            for (id, root, body) in [("c-1", "", "Root text"), ("c-2", "c-1", "Reply text")] {
                comments.push(json!({
                    "id": id, "author_id": USER_ID, "author_handle": HANDLE, "body": body, "file": "", "line": 0,
                    "side": "", "revision": "", "thread_root": root, "resolved": 0, "created_at": NOW,
                    "model": model, "agent_type": agent_type,
                }));
            }
            state.reviews.reviewers.insert(
                f.mine.clone(),
                vec![json!({
                    "user_id": BOB, "handle": BOB_HANDLE, "state": "approved", "current": true, "rounds": 1,
                    "model": model, "agent_type": agent_type,
                })],
            );
            state.reviews.timeline_events.insert(
                f.mine.clone(),
                vec![json!({
                    "id": "e1", "kind": "reviewed", "actor_id": BOB, "actor_handle": BOB_HANDLE, "detail": "approve",
                    "created_at": NOW, "model": model, "agent_type": agent_type,
                })],
            );
        }
        let (status, body) = f.page(&f.path(&f.mine)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body
    }

    #[tokio::test]
    async fn the_chip_follows_the_author_of_each_comment_the_reviewer_and_the_reviewed_row() {
        let body = page_with("core-reviewer", "claude-opus-5-5").await;
        assert_eq!(body.matches(CHIP).count(), 4, "{body}");
        let author = format!("<b>{HANDLE}</b> {CHIP} ·");
        assert_eq!(body.matches(&author).count(), 2, "root and reply: {body}");
        assert!(body.contains(&format!("{BOB_HANDLE} {CHIP}</span>")), "{body}");
        assert!(body.contains(&format!("<b>{BOB_HANDLE}</b> {CHIP} approved")), "{body}");
    }

    #[tokio::test]
    async fn without_provenance_no_chip_is_drawn() {
        let body = page_with("", "").await;
        assert_eq!(body.matches(r#"<span class="prov">"#).count(), 0, "{body}");
        assert!(body.contains(&format!("<b>{HANDLE}</b> ·")), "{body}");
        assert!(body.contains(&format!("<b>{BOB_HANDLE}</b> approved")), "{body}");
    }

    #[tokio::test]
    async fn a_half_provenance_shows_its_present_part() {
        let body = page_with("core-reviewer", "").await;
        assert_eq!(
            body.matches(r#"<span class="prov">core-reviewer</span>"#).count(),
            4,
            "{body}"
        );
    }
}
