//! The fake's merge gate follows review's `merge_blockers`: a counting reviewer's current changes requested block at
//! any round, and the round limit lifts only the approvals requirement.

use serde_json::{json, Value};

use super::Reviews;

const SOURCE: &str = "11111111111111111111111111111111";
const TARGET: &str = "22222222222222222222222222222222";

fn reviewer(state: &str, rounds: i64) -> Value {
    json!({ "user_id": "user-bob", "handle": "Bob#5678", "state": state, "current": true, "rounds": rounds })
}

fn blockers(reviews: &Reviews, reviewers: &[Value]) -> Vec<String> {
    let approvals = reviewers
        .iter()
        .filter(|r| r["state"] == "approved" && r["current"] == true)
        .count();
    reviews.blockers(&reviews.merge_requests[0], reviewers, approvals)
}

fn open() -> Reviews {
    let mut reviews = Reviews::default();
    reviews.add("repo", SOURCE, TARGET, "Title", "user-ann", "open");
    reviews
}

#[test]
fn changes_requested_at_the_round_limit_still_block() {
    let reviews = open();
    assert_eq!(
        blockers(&reviews, &[reviewer("changes_requested", 2)]),
        vec!["Bob#5678 requested changes at the current head".to_string()],
    );
}

#[test]
fn the_round_limit_lifts_only_the_approvals_requirement() {
    let reviews = open();
    assert_eq!(
        blockers(&reviews, &[reviewer("changes_requested", 1)]),
        vec![
            "Bob#5678 requested changes at the current head".to_string(),
            "0 of 1 required approvals at the current head".to_string(),
        ],
    );
    assert!(blockers(&reviews, &[reviewer("commented", 2)]).is_empty());
}

#[test]
fn review_off_lifts_both_blockers() {
    let mut reviews = open();
    reviews.rules = Some(json!({ "review_required": false, "round_limit": 2, "approvals_required": 1 }));
    assert!(blockers(&reviews, &[reviewer("changes_requested", 2)]).is_empty());
}
