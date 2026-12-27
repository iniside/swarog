//! `describe()` for `review`: the routed op set, each op's path wildcard and its retry mode.

use crate::{user_rpc, RepositoryCount, MAX_COUNTED_REPOSITORIES, MAX_FILE_BYTES, MAX_VIEWED_CURSOR_BYTES};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use opsapi::{ArgSource, AuthReq, RetryMode};
use std::collections::{BTreeMap, BTreeSet};

const READS: [&str; 12] = [
    "review.activity",
    "review.byMergeRevisions",
    "review.drafts",
    "review.get",
    "review.list",
    "review.mergedBySource",
    "review.openCounts",
    "review.revisionComments",
    "review.revisionStatuses",
    "review.rules",
    "review.timeline",
    "review.viewedFiles",
];

const PUBLIC_READS: [&str; 5] = [
    "review.publicGet",
    "review.publicList",
    "review.publicMergedBySource",
    "review.publicRevisionStatuses",
    "review.publicTimeline",
];

/// The one write without a signed-in user: a token in the body authorises it.
const TOKEN_WRITE: &str = "review.reportStatus";

const BRANCH_AND_OWNER_WRITES: [&str; 4] = [
    "review.deleteSourceBranches",
    "review.setBranchApprovals",
    "review.setBranchCleanup",
    "review.setPathOwners",
];

const MUTATIONS: [&str; 25] = [
    "review.applySuggestion",
    "review.close",
    "review.comment",
    "review.commentRevision",
    "review.create",
    "review.deleteDraft",
    "review.deleteSourceBranches",
    "review.edit",
    "review.mergeNow",
    "review.overrideReview",
    "review.proposeChange",
    "review.ready",
    "review.reopen",
    "review.resolve",
    "review.review",
    "review.saveDraft",
    "review.setBranchApprovals",
    "review.setBranchCleanup",
    "review.setPathOwners",
    "review.setRequiredChecks",
    "review.askOwners",
    "review.setReviewers",
    "review.setRules",
    "review.updateBranch",
    "review.viewed",
];

#[test]
fn describe_covers_exactly_the_user_ops() {
    let described: BTreeSet<String> = user_rpc::describe()
        .ops
        .into_iter()
        .filter(|o| o.auth == AuthReq::User)
        .map(|o| o.method)
        .collect();
    let expected: BTreeSet<String> = READS.iter().chain(MUTATIONS.iter()).map(|m| m.to_string()).collect();
    assert_eq!(described, expected);
    let public: BTreeSet<String> = user_rpc::describe()
        .ops
        .into_iter()
        .filter(|o| o.auth == AuthReq::None)
        .map(|o| o.method)
        .collect();
    assert_eq!(
        public,
        PUBLIC_READS
            .iter()
            .chain([&TOKEN_WRITE])
            .map(|m| m.to_string())
            .collect::<BTreeSet<_>>()
    );
    let routed: BTreeSet<String> = user_rpc::route_bindings()
        .into_iter()
        .map(|b| b.operation.method)
        .collect();
    let all: BTreeSet<String> = expected.union(&public).cloned().collect();
    assert_eq!(routed, all);
}

#[test]
fn only_reads_are_retry_safe() {
    let reads: BTreeSet<&str> = READS.into_iter().collect();
    let overlap: Vec<&str> = MUTATIONS.into_iter().filter(|m| reads.contains(m)).collect();
    assert!(overlap.is_empty(), "listed as both a read and a mutation: {overlap:?}");
    let by_method: BTreeMap<String, RetryMode> = user_rpc::describe()
        .ops
        .into_iter()
        .map(|o| (o.method, o.retry_mode))
        .collect();
    let expected: BTreeMap<String, RetryMode> = READS
        .iter()
        .chain(PUBLIC_READS.iter())
        .map(|m| (m.to_string(), RetryMode::OnceAfterReconnect))
        .chain(
            MUTATIONS
                .iter()
                .chain([&TOKEN_WRITE])
                .map(|m| (m.to_string(), RetryMode::Never)),
        )
        .collect();
    assert_eq!(by_method, expected);
}

#[test]
fn every_op_is_a_user_post_and_ids_ride_the_path() {
    for op in user_rpc::describe().ops {
        if op.method.ends_with("evisionStatuses")
            || op.method.ends_with("ergedBySource")
            || BRANCH_AND_OWNER_WRITES.contains(&op.method.as_str())
            || op.method == TOKEN_WRITE
        {
            continue;
        }
        if op.auth == AuthReq::None {
            assert!(PUBLIC_READS.contains(&op.method.as_str()), "{}", op.method);
            assert_eq!(op.verb, "POST", "{}", op.method);
            let path_args: Vec<_> = op
                .args
                .iter()
                .filter(|a| matches!(a.source, ArgSource::Path { .. }))
                .collect();
            if op.method == "review.publicList" {
                assert!(path_args.is_empty(), "{}", op.method);
                assert_eq!(op.path, "/review/public/merge-requests/list");
            } else {
                assert_eq!(path_args.len(), 1, "{}", op.method);
                assert_eq!(path_args[0].param, "merge_request_id", "{}", op.method);
                let wildcard = if op.method == "review.publicGet" {
                    "id"
                } else {
                    "merge_request_id"
                };
                assert_eq!(
                    path_args[0].source,
                    ArgSource::Path {
                        wildcard: wildcard.into()
                    },
                    "{}",
                    op.method
                );
                assert!(op.path.starts_with("/review/public/merge-requests/{"), "{}", op.path);
            }
            continue;
        }
        assert_eq!(op.auth, AuthReq::User, "{}", op.method);
        assert_eq!(op.verb, "POST", "{}", op.method);
        let path_args: Vec<_> = op
            .args
            .iter()
            .filter(|a| matches!(a.source, ArgSource::Path { .. }))
            .collect();
        if ["review.create", "review.list", "review.openCounts"].contains(&op.method.as_str()) {
            assert!(path_args.is_empty(), "{}", op.method);
            continue;
        }
        if op.method == "review.proposeChange" {
            assert!(path_args.is_empty(), "{}", op.method);
            assert_eq!(op.path, "/review/changes");
            continue;
        }
        if op.method == "review.activity" {
            assert!(path_args.is_empty(), "{}", op.method);
            assert_eq!(op.path, "/review/activity");
            continue;
        }
        if ["review.revisionComments", "review.commentRevision"].contains(&op.method.as_str()) {
            assert_eq!(path_args.len(), 2, "{}", op.method);
            assert_eq!(path_args[0].param, "repository", "{}", op.method);
            assert_eq!(
                path_args[0].source,
                ArgSource::Path {
                    wildcard: "repository".into()
                },
                "{}",
                op.method
            );
            assert_eq!(path_args[1].param, "revision", "{}", op.method);
            assert_eq!(
                path_args[1].source,
                ArgSource::Path {
                    wildcard: "revision".into()
                },
                "{}",
                op.method
            );
            assert!(
                op.path
                    .starts_with("/review/repositories/{repository}/revisions/{revision}/comments"),
                "{}",
                op.path
            );
            continue;
        }
        assert_eq!(path_args.len(), 1, "{}", op.method);
        if op.method == "review.byMergeRevisions" {
            assert_eq!(path_args[0].param, "repository", "{}", op.method);
            assert_eq!(
                path_args[0].source,
                ArgSource::Path {
                    wildcard: "repository".into()
                },
                "{}",
                op.method
            );
            assert_eq!(op.path, "/review/repositories/{repository}/merge-revisions");
            continue;
        }
        if op.method == "review.timeline" {
            assert_eq!(path_args[0].param, "merge_request_id", "{}", op.method);
            assert_eq!(
                path_args[0].source,
                ArgSource::Path {
                    wildcard: "merge_request_id".into()
                },
                "{}",
                op.method
            );
            assert_eq!(op.path, "/review/merge-requests/{merge_request_id}/timeline");
            continue;
        }
        if op.method == "review.setRequiredChecks" {
            assert_eq!(path_args[0].param, "repository");
            assert_eq!(op.path, "/review/repositories/{id}/required-checks");
            continue;
        }
        if ["review.rules", "review.setRules"].contains(&op.method.as_str()) {
            assert_eq!(path_args[0].param, "repository", "{}", op.method);
            assert_eq!(
                path_args[0].source,
                ArgSource::Path { wildcard: "id".into() },
                "{}",
                op.method
            );
            assert!(op.path.starts_with("/review/repositories/{id}/rules"), "{}", op.path);
            continue;
        }
        assert_eq!(path_args[0].param, "merge_request_id", "{}", op.method);
        assert_eq!(
            path_args[0].source,
            ArgSource::Path { wildcard: "id".into() },
            "{}",
            op.method
        );
        assert!(op.path.starts_with("/review/merge-requests/{id}/"), "{}", op.path);
    }
}

#[test]
fn a_status_op_is_a_post_with_the_repository_and_revision_on_the_path_and_the_token_in_the_body() {
    let ops: BTreeMap<String, _> = user_rpc::describe()
        .ops
        .into_iter()
        .map(|op| (op.method.clone(), op))
        .collect();
    let on_revision = "review/repositories/{repository}/revisions/{revision}/statuses";
    for (method, path) in [
        (TOKEN_WRITE, format!("/{on_revision}")),
        ("review.revisionStatuses", format!("/{on_revision}/list")),
        (
            "review.publicRevisionStatuses",
            "/review/public/repositories/{repository}/revisions/{revision}/statuses/list".to_string(),
        ),
    ] {
        let op = &ops[method];
        assert_eq!((op.verb.as_str(), op.path.as_str()), ("POST", path.as_str()));
        let on_path: Vec<&str> = op
            .args
            .iter()
            .filter(|a| matches!(a.source, ArgSource::Path { .. }))
            .map(|a| a.param.as_str())
            .collect();
        assert_eq!(on_path, ["repository", "revision"], "{method}");
    }
}

#[test]
fn the_branch_and_owner_ops_are_posts_with_only_the_repository_on_the_path() {
    let ops: BTreeMap<String, _> = user_rpc::describe()
        .ops
        .into_iter()
        .map(|op| (op.method.clone(), op))
        .collect();
    let repositories = "review/repositories";
    for (method, path, on_path) in [
        (
            "review.deleteSourceBranches",
            "/review/source-branches/delete".to_string(),
            vec![],
        ),
        (
            "review.setBranchCleanup",
            format!("/{repositories}/{{id}}/branch-cleanup"),
            vec!["repository"],
        ),
        (
            "review.setBranchApprovals",
            format!("/{repositories}/{{id}}/branch-approvals"),
            vec!["repository"],
        ),
        (
            "review.setPathOwners",
            format!("/{repositories}/{{id}}/path-owners"),
            vec!["repository"],
        ),
        (
            "review.mergedBySource",
            format!("/{repositories}/{{repository}}/merged-sources"),
            vec!["repository"],
        ),
        (
            "review.publicMergedBySource",
            "/review/public/repositories/{repository}/merged-sources".to_string(),
            vec!["repository"],
        ),
    ] {
        let op = &ops[method];
        assert_eq!((op.verb.as_str(), op.path.as_str()), ("POST", path.as_str()));
        let found: Vec<&str> = op
            .args
            .iter()
            .filter(|a| matches!(a.source, ArgSource::Path { .. }))
            .map(|a| a.param.as_str())
            .collect();
        assert_eq!(found, on_path, "{method}");
    }
}

/// An older server answers none of these fields; a newer client still reads it.
#[test]
fn answers_without_later_fields_still_read() {
    let mut view = serde_json::to_value(crate::MergeRequestView::default()).unwrap();
    for field in [
        "review_blocked",
        "required_checks",
        "statuses",
        "code_owners",
        "approvals_waived",
    ] {
        view.as_object_mut().unwrap().remove(field).expect(field);
    }
    let view: crate::MergeRequestView = serde_json::from_value(view).unwrap();
    assert_eq!(view, crate::MergeRequestView::default());
    assert_eq!(view.approvals_required, None);
    let mut asks_none = serde_json::to_value(&view).unwrap();
    assert!(asks_none.get("approvals_required").is_none(), "no number is no field");
    asks_none["approvals_required"] = 0.into();
    let asks_none: crate::MergeRequestView = serde_json::from_value(asks_none).unwrap();
    assert_eq!(asks_none.approvals_required, Some(0));
    assert_eq!(serde_json::to_value(&asks_none).unwrap()["approvals_required"], 0);
    let mut rules = serde_json::to_value(crate::RepositoryRules::default()).unwrap();
    for field in ["required_checks", "branch_cleanup", "branch_approvals", "path_owners"] {
        rules.as_object_mut().unwrap().remove(field).expect(field);
    }
    let rules: crate::RepositoryRules = serde_json::from_value(rules).unwrap();
    assert_eq!(rules, crate::RepositoryRules::default());
    let mut request = serde_json::to_value(crate::MergeRequest::default()).unwrap();
    for field in ["source_deleted_at", "source_branch_name"] {
        request.as_object_mut().unwrap().remove(field).expect(field);
    }
    let request: crate::MergeRequest = serde_json::from_value(request).unwrap();
    assert_eq!(request, crate::MergeRequest::default());
}

/// An owner whose right was read says nothing about an unread one, so an older client's owner stays as it was.
#[test]
fn an_unread_right_is_told_apart_and_an_answer_without_it_still_reads() {
    use crate::{RuleOwner, TouchedRuleOwner};
    let unread = RuleOwner {
        handle: "Ann#0001".into(),
        may_review: None,
        right_unread: true,
    };
    let sent = serde_json::to_value(&unread).unwrap();
    assert_eq!(sent, serde_json::json!({ "handle": "Ann#0001", "right_unread": true }));
    let read: RuleOwner = serde_json::from_str(r#"{"handle":"Ann#0001","may_review":false}"#).unwrap();
    assert_eq!((read.may_review, read.right_unread), (Some(false), false));
    assert!(serde_json::to_value(&read).unwrap().get("right_unread").is_none());
    let owner = serde_json::to_value(TouchedRuleOwner::default()).unwrap();
    for field in ["may_review", "right_unread"] {
        assert!(owner.get(field).is_none(), "{field}");
    }
}

#[test]
fn every_op_answers_its_success_code() {
    let success: BTreeMap<String, u16> = user_rpc::describe()
        .ops
        .into_iter()
        .map(|o| (o.method, o.success))
        .collect();
    let expected: BTreeMap<String, u16> = [
        ("review.activity", 200),
        ("review.askOwners", 200),
        ("review.byMergeRevisions", 200),
        ("review.close", 200),
        ("review.comment", 201),
        ("review.commentRevision", 201),
        ("review.create", 201),
        ("review.deleteDraft", 204),
        ("review.deleteSourceBranches", 200),
        ("review.drafts", 200),
        ("review.edit", 200),
        ("review.get", 200),
        ("review.list", 200),
        ("review.mergeNow", 200),
        ("review.mergedBySource", 200),
        ("review.openCounts", 200),
        ("review.overrideReview", 200),
        ("review.publicGet", 200),
        ("review.publicList", 200),
        ("review.publicMergedBySource", 200),
        ("review.publicRevisionStatuses", 200),
        ("review.publicTimeline", 200),
        ("review.ready", 200),
        ("review.reopen", 200),
        ("review.reportStatus", 204),
        ("review.resolve", 204),
        ("review.revisionComments", 200),
        ("review.revisionStatuses", 200),
        ("review.rules", 200),
        ("review.review", 200),
        ("review.saveDraft", 200),
        ("review.setBranchApprovals", 200),
        ("review.setBranchCleanup", 200),
        ("review.setPathOwners", 200),
        ("review.setRequiredChecks", 200),
        ("review.setReviewers", 200),
        ("review.setRules", 200),
        ("review.timeline", 200),
        ("review.applySuggestion", 200),
        ("review.updateBranch", 200),
        ("review.proposeChange", 200),
        ("review.viewed", 204),
        ("review.viewedFiles", 200),
    ]
    .into_iter()
    .map(|(m, s)| (m.to_string(), s))
    .collect();
    assert_eq!(success, expected);
}

#[test]
fn viewed_cursor_cap_holds_the_cursor_of_a_longest_path() {
    let path = "a".repeat(MAX_FILE_BYTES);
    let cursor = URL_SAFE_NO_PAD.encode(path.as_bytes());
    assert!(
        cursor.len() <= MAX_VIEWED_CURSOR_BYTES,
        "{} > {MAX_VIEWED_CURSOR_BYTES}",
        cursor.len()
    );
}

/// The portal may depend on no workspace crate (archcheck rule 24), so its client keeps its own copy of the
/// `review.openCounts` route, request key, answer fields and cap; this test pins each copy to the contract.
#[test]
fn the_portal_open_counts_client_is_the_contract() {
    let source = include_str!("../../../../portal/src/gateway/review.rs");
    let op = user_rpc::describe()
        .ops
        .into_iter()
        .find(|o| o.method == "review.openCounts")
        .unwrap();
    let path = op.path.trim_start_matches('/');
    assert!(
        source.contains(&format!("self.call(\"{path}\", ")),
        "the portal calls {path}"
    );
    let params: Vec<&str> = op.args.iter().map(|a| a.param.as_str()).collect();
    assert_eq!(params, ["repositories"]);
    assert!(
        source.contains("serde_json::json!({ \"repositories\": ids })"),
        "the portal names the ids repositories"
    );

    let cap = source
        .lines()
        .find_map(|line| {
            line.trim_start()
                .strip_prefix("pub(crate) const MAX_COUNTED_REPOSITORIES: usize = ")
        })
        .expect("the portal keeps a MAX_COUNTED_REPOSITORIES copy");
    let cap: usize = cap.trim_end_matches(';').replace('_', "").parse().unwrap();
    assert_eq!(cap, MAX_COUNTED_REPOSITORIES);

    let fields = serde_json::to_value(RepositoryCount::default()).unwrap();
    let mut contract: Vec<String> = fields.as_object().unwrap().keys().cloned().collect();
    contract.sort();
    let body = source
        .split_once("pub(crate) struct RepositoryCount {")
        .expect("the portal copies RepositoryCount")
        .1;
    let body = body.split_once('}').unwrap().0;
    let mut copied: Vec<String> = body
        .lines()
        .filter_map(|line| line.trim().strip_prefix("pub(crate) "))
        .map(|field| field.split_once(':').unwrap().0.to_string())
        .collect();
    copied.sort();
    assert_eq!(
        copied, contract,
        "the portal's RepositoryCount fields are the contract's"
    );
}

/// An HTTP body and an internal call written before drafts could be sent name none.
#[test]
fn a_review_without_draft_ids_names_none() {
    let old: user_rpc::ReviewRequest = serde_json::from_slice(br#"{"verdict":"approve","body":"Fine"}"#).unwrap();
    assert!(old.draft_ids.is_empty());
    let new: user_rpc::ReviewRequest = serde_json::from_slice(br#"{"verdict":"comment","draft_ids":["a"]}"#).unwrap();
    assert_eq!(new.draft_ids, ["a"]);
}
