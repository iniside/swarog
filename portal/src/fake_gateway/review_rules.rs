//! The settings ops of the fake gateway's review: the merge rules, required checks, branch cleanup, approvals per
//! branch and code owners.

use axum::extract::State as Extract;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

use super::{read_fault, texts, FakeRule};
use crate::fake_gateway::{record, FakeGateway, Head};

/// review's defaults: review required, round limit 2, one approval, override allowed, revision 0.
pub(super) fn default_rules() -> Value {
    json!({ "review_required": true, "round_limit": 2, "approvals_required": 1, "override_allowed": true, "revision": 0 })
}

pub(super) async fn rules(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(fault) = read_fault(&fake, &uri, &head, &body).await {
        return fault;
    }
    let state = fake.state.lock().unwrap();
    let mut rules = state.reviews.rules.clone().unwrap_or_else(default_rules);
    if !state.reviews.without_checks {
        let (contexts, revision) = &state.reviews.required_checks;
        rules["required_checks"] = json!({ "contexts": contexts, "revision": revision });
    }
    if !state.reviews.without_cleanup {
        let (enabled, revision) = state.reviews.cleanup;
        rules["branch_cleanup"] = json!({ "enabled": enabled, "revision": revision });
    }
    if !state.reviews.without_approvals {
        rules["branch_approvals"] = approvals_json(&state.reviews.approvals);
    }
    if !state.reviews.without_owners {
        rules["path_owners"] = owners_json(&state.reviews.owners, &state.reviews.owners_unread);
    }
    Json(rules).into_response()
}

/// `review.setBranchCleanup`: Forbidden comes from the `cleanup_refusal` knob and the `revision` must be the stored
/// one (Conflict).
pub(super) async fn set_branch_cleanup(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.cleanup_refusal {
        return refusal.into_response();
    }
    if body["revision"].as_i64() != Some(state.reviews.cleanup.1) {
        return (
            StatusCode::CONFLICT,
            "the branch cleanup rule changed since it was read",
        )
            .into_response();
    }
    let next = (body["enabled"] == true, state.reviews.cleanup.1 + 1);
    state.reviews.cleanup = next;
    Json(json!({ "enabled": next.0, "revision": next.1 })).into_response()
}

/// `review.setRequiredChecks`: Forbidden comes from the `checks_refusal` knob and the `revision` must be the stored
/// one (Conflict).
pub(super) async fn set_required_checks(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.checks_refusal {
        return refusal.into_response();
    }
    if body["revision"].as_i64() != Some(state.reviews.required_checks.1) {
        return (StatusCode::CONFLICT, "the required checks changed since they were read").into_response();
    }
    let next = state.reviews.required_checks.1 + 1;
    state.reviews.required_checks = (texts(&body, "contexts"), next);
    Json(json!({ "contexts": state.reviews.required_checks.0, "revision": next })).into_response()
}

/// `review.setRules`: Forbidden comes from the `rules_refusal` knob, a `round_limit` or `approvals_required` out of
/// range is Invalid (review's `check_rules` wording), the `revision` must be the stored one (Conflict), and the
/// stored revision rises by one.
pub(super) async fn set_rules(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.rules_refusal {
        return refusal.into_response();
    }
    let (limit, approvals) = (
        body["rules"]["round_limit"].as_i64(),
        body["rules"]["approvals_required"].as_i64(),
    );
    if !limit.is_some_and(|n| (1..=20).contains(&n)) {
        return (StatusCode::BAD_REQUEST, "round_limit must be 1 to 20").into_response();
    }
    if !approvals.is_some_and(|n| (0..=10).contains(&n)) {
        return (StatusCode::BAD_REQUEST, "approvals_required must be 0 to 10").into_response();
    }
    let stored = state.reviews.rules.clone().unwrap_or_else(default_rules);
    let revision = stored["revision"].as_i64().unwrap_or(0);
    if body["revision"].as_i64() != Some(revision) {
        return (StatusCode::CONFLICT, "the rules changed since they were read").into_response();
    }
    let mut next = body["rules"].clone();
    next["revision"] = json!(revision + 1);
    state.reviews.rules = Some(next.clone());
    Json(next).into_response()
}

/// An owner in `unread` has `right_unread` and no `may_review`.
fn owners_json((rules, revision): &(Vec<FakeRule>, i64), unread: &[String]) -> Value {
    let rules: Vec<Value> = rules
        .iter()
        .map(|(pattern, owners)| {
            let owners: Vec<Value> = owners
                .iter()
                .map(|(handle, may_review)| match unread.contains(handle) {
                    true => json!({ "handle": handle, "right_unread": true }),
                    false => json!({ "handle": handle, "may_review": may_review }),
                })
                .collect();
            json!({ "pattern": pattern, "owners": owners })
        })
        .collect();
    json!({ "rules": rules, "revision": revision })
}

/// `review.setPathOwners`: any refusal comes from the `owners_refusal` knob and the `revision` must be the stored one
/// (Conflict). An owner keeps the right the stored list gave their handle; a new one may review.
pub(super) async fn set_path_owners(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if let Some(refusal) = state.reviews.owners_refusal {
        return refusal.into_response();
    }
    if body["revision"].as_i64() != Some(state.reviews.owners.1) {
        return (StatusCode::CONFLICT, "the code owners changed; reload them").into_response();
    }
    let lost: Vec<String> = state
        .reviews
        .owners
        .0
        .iter()
        .flat_map(|(_, owners)| owners.iter().filter(|(_, may)| !may).map(|(handle, _)| handle.clone()))
        .collect();
    let rules = body["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|rule| {
            let owners = texts(rule, "owners")
                .into_iter()
                .map(|handle| {
                    let may = !lost.contains(&handle);
                    (handle, may)
                })
                .collect();
            (rule["pattern"].as_str().unwrap_or_default().to_string(), owners)
        })
        .collect();
    state.reviews.owners = (rules, state.reviews.owners.1 + 1);
    Json(owners_json(&state.reviews.owners, &[])).into_response()
}

fn approvals_json((branches, revision): &(Vec<(String, i64)>, i64)) -> Value {
    let branches: Vec<Value> = branches
        .iter()
        .map(|(branch, approvals)| json!({ "branch": branch, "approvals": approvals }))
        .collect();
    json!({ "branches": branches, "revision": revision })
}

/// `review.setBranchApprovals`: Forbidden comes from the `approvals_refusal` knob and the `revision` must be the stored
/// one (Conflict).
pub(super) async fn set_branch_approvals(
    Extract(fake): Extract<FakeGateway>,
    uri: Uri,
    head: Head,
    Json(body): Json<Value>,
) -> Response {
    if let Some(status) = record(&fake, uri.path().to_string(), &head, &body) {
        return status.into_response();
    }
    let mut state = fake.state.lock().unwrap();
    if state.reviews.without_approvals {
        return StatusCode::NOT_FOUND.into_response();
    }
    if let Some(refusal) = state.reviews.approvals_refusal {
        return refusal.into_response();
    }
    if body["revision"].as_i64() != Some(state.reviews.approvals.1) {
        return (
            StatusCode::CONFLICT,
            "the approvals of the branches changed; reload them",
        )
            .into_response();
    }
    let branches = body["branches"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|b| {
            (
                b["branch"].as_str().unwrap_or_default().to_string(),
                b["approvals"].as_i64().unwrap_or(0),
            )
        })
        .collect();
    state.reviews.approvals = (branches, state.reviews.approvals.1 + 1);
    Json(approvals_json(&state.reviews.approvals)).into_response()
}
