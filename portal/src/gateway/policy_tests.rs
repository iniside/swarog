//! The portal's API key policy (`SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh`, which
//! `scripts/lore-install.sh` sets the portal's role to on every install) names every op the gateway client calls, so an
//! op the portal starts calling without the policy naming it fails here instead of with 403 on a redeployed host.
//!
//! The ops called are read from the client's source, not from the fake gateway's recorded calls, which hold only the
//! calls some test makes. [`Gateway`](super::Gateway)'s `call` and `send` are private, so only `gateway.rs` and
//! the files under `gateway/` (nested modules included) reach the gateway; the test reads all of them but the
//! `*_tests.rs` files (the directory tree is walked, so a new file is read too). Every string literal there that starts with a gateway domain's path
//! (`lorehub/`, `review/`, `notifications/`, `accounts/`, `tracker/`, `webhooks/`, with or without a leading `/`) must be a
//! [`PATHS`] entry or a path of [`tracker::ROUTES`](super::tracker::ROUTES) /
//! [`accounts::ROUTES`](super::accounts::ROUTES), whose `wire` names the op, and each `merge_request_path` /
//! `public_merge_request_path` call's op segment is a literal whose whole path is a [`PATHS`] entry. A literal or a
//! helper call none of these names fails, so a new call cannot go unchecked; a [`PATHS`] entry no literal uses fails
//! too.

use std::path::Path;

use super::{accounts, tracker};

/// The path prefixes of the gateway domains the portal calls.
const DOMAINS: [&str; 6] = [
    "lorehub/",
    "review/",
    "notifications/",
    "accounts/",
    "tracker/",
    "webhooks/",
];

/// The path helpers of `gateway/review.rs` and the path prefix each puts before its op segment.
const HELPERS: [(&str, &str); 2] = [
    ("public_merge_request_path(", "review/public/merge-requests/{}/"),
    ("merge_request_path(", "review/merge-requests/{}/"),
];

/// Each lorehub, review, inbox and webhooks path the client calls (no leading `/`, every `{..}` placeholder written `{}`)
/// and its op, as the contracts bind it (`api/lorehub/api/src/lib.rs`, `api/review/api/src/lib.rs`,
/// `api/notifications/api/src/lib.rs`, `api/webhooks/api/src/lib.rs`).
const PATHS: &[(&str, &str)] = &[
    ("lorehub/repositories/list", "lorehub.list"),
    ("lorehub/public/repositories/list", "lorehub.publicList"),
    ("lorehub/public/repositories/search", "lorehub.publicSearch"),
    ("lorehub/repositories", "lorehub.create"),
    ("lorehub/repositories/{}/delete", "lorehub.delete"),
    ("lorehub/repositories/{}/members/list", "lorehub.members"),
    (
        "lorehub/repositories/{}/reviewer-candidates/list",
        "lorehub.reviewerCandidates",
    ),
    ("lorehub/repositories/{}/members", "lorehub.addMember"),
    ("lorehub/repositories/{}/members/change", "lorehub.changeMember"),
    ("lorehub/repositories/{}/members/remove", "lorehub.removeMember"),
    ("lorehub/repositories/{}/protect", "lorehub.protect"),
    ("lorehub/repositories/{}/visibility", "lorehub.setVisibility"),
    ("lorehub/repositories/{}/details", "lorehub.updateDetails"),
    ("lorehub/repositories/{}/changes", "lorehub.commitChange"),
    ("lorehub/repositories/{}/locks/list", "lorehub.locks"),
    ("lorehub/my-locks/list", "lorehub.myLocks"),
    ("lorehub/public/repositories/{}/locks/list", "lorehub.publicLocks"),
    ("lorehub/repositories/{}/users", "lorehub.users"),
    ("lorehub/public/repositories/{}/users", "lorehub.publicUsers"),
    ("lorehub/repositories/{}/pin", "lorehub.pin"),
    ("lorehub/repositories/{}/unpin", "lorehub.unpin"),
    ("lorehub/pins/list", "lorehub.pinned"),
    ("lorehub/repositories/{}/marks", "lorehub.marks"),
    ("lorehub/repositories/{}/star", "lorehub.setStar"),
    ("lorehub/repositories/{}/watch", "lorehub.setWatch"),
    ("lorehub/activity", "lorehub.activity"),
    ("review/merge-requests/list", "review.list"),
    ("review/merge-requests/open-counts", "review.openCounts"),
    ("review/merge-requests/{}/get", "review.get"),
    ("review/merge-requests", "review.create"),
    ("review/merge-requests/{}/ready", "review.ready"),
    ("review/merge-requests/{}/edit", "review.edit"),
    ("review/merge-requests/{}/reviewers", "review.setReviewers"),
    ("review/merge-requests/{}/ask-owners", "review.askOwners"),
    ("review/merge-requests/{}/merge", "review.mergeNow"),
    ("review/merge-requests/{}/update", "review.updateBranch"),
    ("review/changes", "review.proposeChange"),
    ("review/merge-requests/{}/comments", "review.comment"),
    ("review/merge-requests/{}/resolve", "review.resolve"),
    ("review/merge-requests/{}/review", "review.review"),
    ("review/merge-requests/{}/drafts", "review.saveDraft"),
    ("review/merge-requests/{}/drafts/delete", "review.deleteDraft"),
    ("review/merge-requests/{}/drafts/list", "review.drafts"),
    ("review/merge-requests/{}/viewed", "review.viewed"),
    ("review/merge-requests/{}/viewed/list", "review.viewedFiles"),
    ("review/merge-requests/{}/close", "review.close"),
    ("review/merge-requests/{}/reopen", "review.reopen"),
    ("review/repositories/{}/rules/get", "review.rules"),
    ("review/repositories/{}/rules", "review.setRules"),
    ("review/repositories/{}/required-checks", "review.setRequiredChecks"),
    (
        "review/repositories/{}/revisions/{}/statuses/list",
        "review.revisionStatuses",
    ),
    (
        "review/public/repositories/{}/revisions/{}/statuses/list",
        "review.publicRevisionStatuses",
    ),
    ("review/repositories/{}/merge-revisions", "review.byMergeRevisions"),
    ("review/merge-requests/{}/timeline", "review.timeline"),
    ("review/activity", "review.activity"),
    ("review/source-branches/delete", "review.deleteSourceBranches"),
    ("review/repositories/{}/branch-cleanup", "review.setBranchCleanup"),
    ("review/repositories/{}/branch-approvals", "review.setBranchApprovals"),
    ("review/repositories/{}/path-owners", "review.setPathOwners"),
    ("review/repositories/{}/merged-sources", "review.mergedBySource"),
    (
        "review/public/repositories/{}/merged-sources",
        "review.publicMergedBySource",
    ),
    ("review/public/merge-requests/list", "review.publicList"),
    ("review/public/merge-requests/{}/get", "review.publicGet"),
    ("review/public/merge-requests/{}/timeline", "review.publicTimeline"),
    (
        "review/repositories/{}/revisions/{}/comments/list",
        "review.revisionComments",
    ),
    ("review/repositories/{}/revisions/{}/comments", "review.commentRevision"),
    ("notifications/list", "notifications.list"),
    ("notifications/{}/read", "notifications.markRead"),
    ("notifications/read", "notifications.markAllRead"),
    ("webhooks/sources/list", "webhooks.sources"),
    ("webhooks/subscriptions/list", "webhooks.list"),
    ("webhooks/subscriptions", "webhooks.create"),
    ("webhooks/subscriptions/{}/update", "webhooks.update"),
    ("webhooks/subscriptions/{}/delete", "webhooks.delete"),
    ("webhooks/subscriptions/{}/rotate-secret", "webhooks.rotateSecret"),
    ("webhooks/subscriptions/{}/ping", "webhooks.ping"),
    ("webhooks/subscriptions/{}/deliveries/list", "webhooks.deliveries"),
    ("webhooks/deliveries/{}/get", "webhooks.delivery"),
    ("webhooks/deliveries/{}/redeliver", "webhooks.redeliver"),
];

/// `path` without a leading `/`, each `{..}` placeholder written `{}`.
fn normalized(path: &str) -> String {
    let mut out = String::new();
    let mut in_placeholder = false;
    for c in path.trim_start_matches('/').chars() {
        match c {
            '{' => {
                in_placeholder = true;
                out.push_str("{}");
            }
            '}' => in_placeholder = false,
            _ if !in_placeholder => out.push(c),
            _ => {}
        }
    }
    out
}

/// The gateway client's source files: `src/gateway.rs` and every `.rs` file under `src/gateway/` at any depth but
/// the `*_tests.rs` ones, as `(name, text)`.
fn client_sources() -> Vec<(String, String)> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![src.join("gateway.rs")];
    let mut dirs = vec![src.join("gateway")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let path = entry.unwrap_or_else(|e| panic!("{}: {e}", dir.display())).path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if name.ends_with(".rs") && !name.ends_with("_tests.rs") {
                files.push(path);
            }
        }
    }
    files
        .into_iter()
        .map(|path| {
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            (path.display().to_string(), text)
        })
        .collect()
}

/// The text of each string literal in `text` that starts with a gateway domain's path (after an optional `/`).
fn domain_literals(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    for (at, _) in text.match_indices('"') {
        let rest = &text[at + 1..];
        let path = rest.strip_prefix('/').unwrap_or(rest);
        if DOMAINS.iter().any(|domain| path.starts_with(domain)) {
            let end = rest.find('"').expect("a string literal closes");
            found.push(&rest[..end]);
        }
    }
    found
}

/// The whole path of each call in `text` of a [`HELPERS`] helper (its prefix and the literal op segment); a call
/// whose op segment is not a string literal fails.
fn helper_paths(name: &str, text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (helper, prefix) in HELPERS {
        for (at, _) in text.match_indices(helper) {
            let before = &text[..at];
            // `merge_request_path(` also matches inside `public_merge_request_path(`, which the public helper reads.
            if before.ends_with("fn ") || (helper == "merge_request_path(" && before.ends_with("public_")) {
                continue;
            }
            let args = &text[at + helper.len()..];
            let second = args
                .split_once(',')
                .map(|(_, second)| second.trim_start())
                .unwrap_or_default();
            let op = second
                .strip_prefix('"')
                .and_then(|op| op.split_once('"'))
                .map(|(op, _)| op)
                .unwrap_or_else(|| panic!("{name}: a {helper}..) call's op segment is not a string literal"));
            found.push(format!("{prefix}{op}"));
        }
    }
    found
}

/// The ops `SWAROG_PORTAL_API_POLICY` in `scripts/lib/portal.sh` names.
fn portal_policy() -> Vec<String> {
    let lib = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/lib/portal.sh"))
        .expect("scripts/lib/portal.sh is readable");
    let assignments: Vec<&str> = lib
        .lines()
        .filter_map(|line| line.strip_prefix("SWAROG_PORTAL_API_POLICY=\""))
        .collect();
    assert_eq!(
        assignments.len(),
        1,
        "SWAROG_PORTAL_API_POLICY is assigned once, on one line"
    );
    let list = assignments[0].split_once('"').expect("the policy's quote closes").0;
    list.split(',').map(str::to_string).collect()
}

#[test]
fn the_portal_policy_names_every_op_the_gateway_client_calls() {
    let routes: Vec<&accounts::Route> = tracker::ROUTES.iter().chain(accounts::ROUTES).collect();
    let route_paths: Vec<String> = routes.iter().map(|route| normalized(route.path)).collect();
    let mut called: Vec<&str> = routes.iter().map(|route| route.wire).collect();
    let mut unnamed = Vec::new();
    let mut used = vec![false; PATHS.len()];
    let helper_templates: Vec<String> = HELPERS.iter().map(|(_, prefix)| format!("{prefix}{{}}")).collect();

    for (name, text) in client_sources() {
        let literals = domain_literals(&text).into_iter().map(normalized);
        for path in literals.chain(helper_paths(&name, &text)) {
            if let Some(at) = PATHS.iter().position(|(known, _)| *known == path) {
                used[at] = true;
                called.push(PATHS[at].1);
            } else if !route_paths.contains(&path) && !helper_templates.contains(&path) {
                unnamed.push(format!("{name}: {path}"));
            }
        }
    }
    assert!(
        unnamed.is_empty(),
        "the gateway client calls paths PATHS does not name; add each with its op: {unnamed:#?}"
    );
    let stale: Vec<&str> = PATHS
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|((path, _), _)| *path)
        .collect();
    assert!(
        stale.is_empty(),
        "PATHS names paths the gateway client no longer calls: {stale:?}"
    );

    let policy = portal_policy();
    called.sort_unstable();
    called.dedup();
    let missing: Vec<&str> = called
        .into_iter()
        .filter(|op| !policy.iter().any(|allowed| allowed == op))
        .collect();
    assert!(
        missing.is_empty(),
        "SWAROG_PORTAL_API_POLICY (scripts/lib/portal.sh) lacks ops the portal calls: {missing:?}"
    );
}
