//! The merge box's approvals line over the number review asks of the target branch.

use axum::http::StatusCode;
use serde_json::json;

use super::{branch_hex, fixture, merge_box, Fixture};

impl Fixture {
    fn asks_of_main(&self, approvals: i64) {
        self.gateway.state.lock().unwrap().reviews.approvals = (vec![(branch_hex("main"), approvals)], 1);
    }

    fn round_limit(&self, round_limit: i64) {
        self.gateway.state.lock().unwrap().reviews.rules = Some(json!({
            "review_required": true, "round_limit": round_limit, "approvals_required": 1,
            "override_allowed": true, "revision": 1,
        }));
    }

    async fn own_box(&self) -> String {
        let (status, body) = self.page(&self.path(&self.mine)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        merge_box(&body).to_string()
    }
}

#[tokio::test]
async fn a_branch_that_asks_for_more_blocks_with_its_name_and_the_count() {
    let f = fixture().await;
    f.round_limit(20);
    f.asks_of_main(2);
    let shown = f.own_box().await;
    for text in [
        "Not ready to merge",
        r#"<span class="ref">main</span> needs 2 approvals; it has 1."#,
        "1 of 2 approvals for main",
        "After one reviewer has given as many verdicts as the round limit, the merge stops waiting for approvals; \
         changes requested still block.",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
    assert!(!shown.contains("required approvals at the current head"), "{shown}");
}

#[tokio::test]
async fn the_round_limit_lifts_the_number_and_the_box_says_so() {
    let f = fixture().await;
    f.round_limit(1);
    f.asks_of_main(2);
    let shown = f.own_box().await;
    for text in [
        "Ready to merge",
        r#"The round limit is reached, so the merge no longer waits for the 2 approvals <span class="ref">main</span> asks for. Changes requested still block."#,
        "1 of 2 approvals for main: round limit reached",
        "Run with the Lore client",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
}

#[tokio::test]
async fn beside_changes_requested_the_approvals_line_is_red_only_until_the_round_limit() {
    for (round_limit, class, text) in [
        (1, "ok", "0 of 2 approvals for main: round limit reached"),
        (20, "err", "0 of 2 approvals for main"),
    ] {
        let f = fixture().await;
        f.round_limit(round_limit);
        f.asks_of_main(2);
        let bob = json!({ "user_id": "bob-id", "handle": "Bob#5678", "state": "changes_requested", "current": true, "rounds": 1 });
        f.gateway
            .state
            .lock()
            .unwrap()
            .reviews
            .reviewers
            .insert(f.mine.clone(), vec![bob]);
        let shown = f.own_box().await;
        assert!(shown.contains("Changes requested"), "{shown}");
        let at = shown.find(text).unwrap_or_else(|| panic!("{text} missing: {shown}"));
        let line = &shown[shown[..at].rfind(r#"<div class="mbox-check "#).unwrap()..];
        assert!(
            line.starts_with(&format!(r#"<div class="mbox-check {class}">"#)),
            "{line}"
        );
        assert_eq!(shown.contains("round limit reached"), round_limit == 1, "{shown}");
    }
}

#[tokio::test]
async fn where_nobody_else_can_review_the_box_says_why_it_waits_for_nobody() {
    let alone = async |required_check: bool| {
        let f = fixture().await;
        f.asks_of_main(2);
        {
            let reviews = &mut f.gateway.state.lock().unwrap().reviews;
            reviews.nobody_else = true;
            reviews.reviewers.insert(f.mine.clone(), Vec::new());
            if required_check {
                reviews.required_checks = (vec!["ci/build".to_string()], 1);
            }
        }
        f.own_box().await
    };
    let line = "0 of 2 approvals for main: nobody else can review";
    let ready = alone(false).await;
    for text in [
        "Ready to merge",
        r#"Nobody but the author can review in this repository, so the merge does not wait for the 2 approvals <span class="ref">main</span> asks for."#,
        line,
        "Run with the Lore client",
    ] {
        assert!(ready.contains(text), "{text} missing: {ready}");
    }
    assert!(!ready.contains("round limit is reached"), "{ready}");

    let blocked = alone(true).await;
    assert!(
        blocked.contains("Not ready to merge") && blocked.contains(line),
        "{blocked}"
    );
    assert!(!blocked.contains("needs 2 approvals"), "{blocked}");
}

#[tokio::test]
async fn a_branch_that_asks_for_none_says_so() {
    let f = fixture().await;
    f.asks_of_main(0);
    let shown = f.own_box().await;
    for text in [
        "Ready to merge",
        r#"<span class="ref">main</span> needs no approvals."#,
        "No approvals needed for main",
    ] {
        assert!(shown.contains(text), "{text} missing: {shown}");
    }
}

#[tokio::test]
async fn a_merged_request_and_a_gateway_without_the_number_show_none() {
    let f = fixture().await;
    f.asks_of_main(3);
    f.set(&f.mine, "state", json!("merged"));
    let shown = f.own_box().await;
    assert!(!shown.contains("approvals"), "{shown}");

    let f = fixture().await;
    f.asks_of_main(3);
    f.gateway.state.lock().unwrap().reviews.without_approvals = true;
    let shown = f.own_box().await;
    assert!(
        shown.contains("1 approval") && !shown.contains("approvals for main"),
        "{shown}"
    );
}
