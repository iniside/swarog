use std::time::Duration;

use serde_json::{json, Value};

use super::create;
use super::mr_fixtures::{body, caller, lore_caller, post, refusal, Scripted, PROJECT_ID};
use crate::args;
use crate::lore;
use crate::lore_steps::LoreSteps;
use crate::test_support::{run, stub, Seen, TempDir};
use crate::{Ctx, Fail};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const LINKED: &str = r#"{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","public":false,"actions":["read"],"repository":"0123456789abcdef0123456789abcdef"}"#;
const UNLINKED: &str = r#"{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","public":false,"actions":["read"],"repository":""}"#;
const OPEN_PAGE: &str = r#"{"items":[{"id":"mr-1","repository":"0123456789abcdef0123456789abcdef","number":7,"source_branch":"feature","target_branch":"main","state":"open","draft":0}],"next_cursor":"","counts":{"open":1,"merged":0,"closed":0,"draft":0}}"#;
const MERGED_PAGE: &str = r#"{"items":[{"id":"mr-2","repository":"fedcba9876543210fedcba9876543210","number":3,"source_branch":"old","target_branch":"main","state":"merged","draft":0}],"next_cursor":"","counts":{"open":0,"merged":1,"closed":0,"draft":0}}"#;
const APPROVED_ONCE: &str = r#"{"merge_request":{"id":"mr-1","number":7,"state":"open"},"reviewers":[],"approvals":1,"comments":[],"next_cursor":""}"#;
const VIEW_FIRST: &str = r#"{"merge_request":{"id":"mr-1","number":7,"title":"Add x","source_branch":"feature","target_branch":"main","source_head":"aaaa","state":"open","draft":0},"reviewers":[{"user_id":"u1","handle":"Ann#0001","state":"approved","reviewed_head":"bbbb","rounds":1,"current":false},{"user_id":"u2","handle":"Bob#0002","state":"changes_requested","reviewed_head":"aaaa","rounds":2,"current":true,"agent_type":"core-reviewer","model":"opus"}],"approvals":0,"comments":[{"id":"c1","thread_root":"","resolved":0},{"id":"c2","thread_root":"c1","resolved":0}],"next_cursor":"page-2","merge_allowed":false,"merge_blockers":["a reviewer requested changes"]}"#;
const VIEW_SECOND: &str = r#"{"merge_request":{"id":"mr-1"},"reviewers":[],"approvals":0,"comments":[{"id":"c3","thread_root":"","resolved":1},{"id":"c4","thread_root":"","resolved":0}],"next_cursor":""}"#;
const RULES: &str =
    r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3}"#;
const WRITTEN: &str =
    r#"{"review_required":false,"round_limit":2,"approvals_required":2,"override_allowed":true,"revision":4}"#;

#[test]
fn list_reads_the_project_repository_and_the_approvals_of_open_ones() {
    let (base, seen) = stub(vec![(200, LINKED), (200, OPEN_PAGE), (200, APPROVED_ONCE)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "list"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("mr-1  !7  feature -> main  open  approvals 1"), "{out}");
    assert_eq!(
        seen.recv().unwrap().line,
        post(&format!("/tracker/projects/{PROJECT_ID}/get"))
    );
    let list = seen.recv().unwrap();
    assert_eq!(list.line, post("/review/merge-requests/list"));
    assert_eq!(
        body(&list),
        json!({ "repository": REPO, "state": "open", "author_id": "", "reviewer_id": "", "cursor": "", "limit": 100 })
    );
    let get = seen.recv().unwrap();
    assert_eq!(get.line, post("/review/merge-requests/mr-1/get"));
    assert_eq!(body(&get), json!({ "cursor": "", "limit": 1 }));
}

#[test]
fn list_takes_repo_over_the_project_and_all_states() {
    let (base, seen) = stub(vec![(200, MERGED_PAGE)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["--json", "mr", "list", "--repo", OTHER, "--state", "all"]);
    assert_eq!(code, 0, "{err}");
    let document: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(document["repository"], OTHER);
    assert_eq!(document["items"][0]["id"], "mr-2");
    assert_eq!(document["items"][0]["approvals"], Value::Null);
    let list = seen.recv().unwrap();
    assert_eq!(list.line, post("/review/merge-requests/list"));
    assert_eq!(body(&list)["repository"], OTHER);
    assert_eq!(body(&list)["state"], "");
}

#[test]
fn an_unlinked_project_or_a_bad_state_is_a_usage_error() {
    let (base, _seen) = stub(vec![(200, UNLINKED)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "list"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--repo"), "{err}");
    assert_eq!(run(&dir.env(), &["mr", "list", "--state", "wip"]).0, 2);
}

#[test]
fn repo_together_with_project_is_a_usage_error() {
    let (base, seen) = stub(vec![(200, LINKED)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "list", "--repo", OTHER, "--project", "TRK"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--project"), "{err}");
    assert!(seen.try_recv().is_err(), "no request is sent");
}

#[test]
fn show_reads_every_comment_page_and_the_gate() {
    let (base, seen) = stub(vec![(200, VIEW_FIRST), (200, VIEW_SECOND)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "show", "mr-1"]);
    assert_eq!(code, 0, "{err}");
    for expected in [
        "!7  Add x",
        "source head  aaaa",
        "Ann#0001  approved  round 1  older revision",
        "Bob#0002 (core-reviewer, opus)  changes_requested  round 2  current",
        "open threads  2",
        "merge allowed  no",
        "blocker: a reviewer requested changes",
    ] {
        assert!(out.contains(expected), "{expected} in {out}");
    }
    let first = seen.recv().unwrap();
    assert_eq!(first.line, post("/review/merge-requests/mr-1/get"));
    assert_eq!(body(&first), json!({ "cursor": "", "limit": 100 }));
    assert_eq!(body(&seen.recv().unwrap()), json!({ "cursor": "page-2", "limit": 100 }));
}

#[test]
fn rules_reads_the_repo_rules() {
    let (base, seen) = stub(vec![(200, RULES)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "rules", "--repo", OTHER]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("round limit  2") && out.contains("revision  3"), "{out}");
    assert_eq!(
        seen.recv().unwrap().line,
        post(&format!("/review/repositories/{OTHER}/rules/get"))
    );
}

#[test]
fn set_rules_writes_the_changed_fields_at_the_read_revision() {
    let (base, seen) = stub(vec![(200, LINKED), (200, RULES), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "set-rules", "--review", "off", "--approvals", "2"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("review  off") && out.contains("revision  4"), "{out}");
    seen.recv().unwrap();
    assert_eq!(
        seen.recv().unwrap().line,
        post(&format!("/review/repositories/{REPO}/rules/get"))
    );
    let set = seen.recv().unwrap();
    assert_eq!(set.line, post(&format!("/review/repositories/{REPO}/rules")));
    let rules = json!({ "review_required": false, "round_limit": 2, "approvals_required": 2, "override_allowed": true, "revision": 3 });
    assert_eq!(body(&set), json!({ "rules": rules, "revision": 3 }));
}

#[test]
fn a_forbidden_set_rules_is_reported_and_not_retried() {
    let (base, seen) = stub(vec![(200, RULES), (403, "needs lore admin or owner"), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "set-rules", "--repo", REPO, "--override", "off"]);
    assert_eq!(code, 1);
    assert!(err.contains("needs lore admin or owner"), "{err}");
    seen.recv().unwrap();
    assert_eq!(
        seen.recv().unwrap().line,
        post(&format!("/review/repositories/{REPO}/rules"))
    );
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "a refused write is not sent again"
    );
}

#[test]
fn set_rules_needs_a_change_and_on_or_off() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    assert_eq!(run(&dir.env(), &["mr", "set-rules", "--repo", REPO]).0, 2);
    assert_eq!(
        run(&dir.env(), &["mr", "set-rules", "--repo", REPO, "--review", "yes"]).0,
        2
    );
}

const NO_DRAFTS: &str = r#"{"items":[],"next_cursor":"","counts":{"open":0,"merged":0,"closed":0,"draft":0}}"#;
const DRAFTS: &str = r#"{"items":[{"id":"mr-9","number":9,"source_branch":"other","target_branch":"dddddddddddddddddddddddddddddd00","state":"open","draft":1,"author_handle":"Ann#0001"},{"id":"mr-4","number":4,"source_branch":"feeeeeeeeeeeeeeeeeeeeeeeeeeeeee1","target_branch":"dddddddddddddddddddddddddddddd00","state":"open","draft":1,"author_handle":"Me#0001"}],"next_cursor":"","counts":{"open":0,"merged":0,"closed":0,"draft":2}}"#;
const CREATED: &str =
    r#"{"id":"mr-5","number":5,"source_branch":"feature","target_branch":"main","state":"open","draft":0}"#;
const OTHERS_DRAFT: &str = r#"{"items":[{"id":"mr-4","number":4,"source_branch":"feeeeeeeeeeeeeeeeeeeeeeeeeeeeee1","target_branch":"dddddddddddddddddddddddddddddd00","state":"open","draft":1,"author_handle":"Bob#0002"}],"next_cursor":"","counts":{"open":0,"merged":0,"closed":0,"draft":1}}"#;
const EDITED: &str =
    r#"{"id":"mr-4","number":4,"source_branch":"feature","target_branch":"main","state":"open","draft":1}"#;
const READY: &str =
    r#"{"id":"mr-4","number":4,"source_branch":"feature","target_branch":"main","state":"open","draft":0}"#;
const REVIEWERS: &str = r#"[{"user_id":"u1","handle":"Ann#0001","state":"pending"}]"#;
const COMMENTED: &str = r#"{"id":"c9","body":"nit"}"#;
const APPROVED: &str =
    r#"{"user_id":"u1","handle":"Ann#0001","state":"approved","reviewed_head":"aaaa","rounds":1,"current":true}"#;
const STORED: &str = r#"{"merge_request":{"id":"mr-4","title":"Old","description":"kept text"},"reviewers":[],"approvals":0,"comments":[],"next_cursor":""}"#;
const HEAD: &str = "aaaa";

fn drafts_list(seen: &Seen) {
    assert_eq!(seen.line, post("/review/merge-requests/list"));
    assert_eq!(
        body(seen),
        json!({ "repository": REPO, "state": "draft", "author_id": "", "reviewer_id": "", "cursor": "", "limit": 100 })
    );
}

/// The three adopt calls on mr-4: edit, setReviewers, ready.
fn adopted(seen: &std::sync::mpsc::Receiver<Seen>, description: &str) {
    let edit = seen.recv().unwrap();
    assert_eq!(edit.line, post("/review/merge-requests/mr-4/edit"));
    assert_eq!(body(&edit), json!({ "title": "Add x", "description": description }));
    let reviewers = seen.recv().unwrap();
    assert_eq!(reviewers.line, post("/review/merge-requests/mr-4/reviewers"));
    assert_eq!(body(&reviewers), json!({ "reviewers": ["Ann#0001"] }));
    let ready = seen.recv().unwrap();
    assert_eq!(ready.line, post("/review/merge-requests/mr-4/ready"));
    assert_eq!(body(&ready), json!({}));
}

/// The branch ids of `feature` and `main`, as `lore branch info` prints them.
const FEATURE_ID: &str = "feeeeeeeeeeeeeeeeeeeeeeeeeeeeee1";
const MAIN_ID: &str = "dddddddddddddddddddddddddddddd00";

const CREATE: &[&str] = &[
    "mr",
    "create",
    "--repo",
    REPO,
    "--source",
    FEATURE_ID,
    "--target",
    MAIN_ID,
    "--title",
    "Add x",
    "--reviewer",
    "Ann#0001",
];

#[test]
fn create_opens_a_merge_request_when_no_draft_is_open() {
    let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
    let dir = caller(&base);
    let description = dir.path.join("description.md");
    std::fs::write(&description, "why").unwrap();
    let mut argv = CREATE.to_vec();
    argv.extend(["--description-file", description.to_str().unwrap()]);
    let (code, out, err) = run(&dir.env(), &argv);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("mr-5  !5  feature -> main  open"), "{out}");
    assert!(!out.contains("adopted"), "{out}");
    drafts_list(&seen.recv().unwrap());
    let create = seen.recv().unwrap();
    assert_eq!(create.line, post("/review/merge-requests"));
    assert_eq!(
        body(&create),
        json!({ "repository": REPO, "source_branch": FEATURE_ID, "target_branch": MAIN_ID, "title": "Add x",
                "description": "why", "draft": 0, "labels": [], "reviewers": ["Ann#0001"] })
    );
}

#[test]
fn create_adopts_the_open_draft_of_the_same_source_and_target() {
    let (base, seen) = stub(vec![(200, DRAFTS), (200, EDITED), (200, REVIEWERS), (200, READY)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), CREATE);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("mr-4  !4  feature -> main  open  (adopted the open draft)"),
        "{out}"
    );
    drafts_list(&seen.recv().unwrap());
    adopted(&seen, "");
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "no create is sent"
    );
}

#[test]
fn create_with_draft_adopts_without_ready() {
    let (base, seen) = stub(vec![(200, DRAFTS), (200, EDITED), (200, REVIEWERS), (200, READY)]);
    let dir = caller(&base);
    let mut argv = CREATE.to_vec();
    argv.push("--draft");
    let (code, out, err) = run(&dir.env(), &argv);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("mr-4  !4  feature -> main  draft"), "{out}");
    seen.recv().unwrap();
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-4/edit"));
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-4/reviewers"));
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "a --draft adopt stays a draft"
    );
}

#[test]
fn create_racing_the_auto_open_adopts_the_draft_it_lost_to() {
    let (base, seen) = stub(vec![
        (200, NO_DRAFTS),
        (409, "an open merge request already exists for this source and target"),
        (200, DRAFTS),
        (200, EDITED),
        (200, REVIEWERS),
        (200, READY),
    ]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), CREATE);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("(adopted the open draft)"), "{out}");
    drafts_list(&seen.recv().unwrap());
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests"));
    drafts_list(&seen.recv().unwrap());
    adopted(&seen, "");
}

#[test]
fn create_conflicting_with_a_ready_merge_request_reports_the_conflict() {
    let (base, seen) = stub(vec![
        (200, NO_DRAFTS),
        (409, "an open merge request already exists for this source and target"),
        (200, NO_DRAFTS),
    ]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), CREATE);
    assert_eq!(code, 1);
    assert!(err.contains("already exists"), "{err}");
    for _ in 0..3 {
        seen.recv().unwrap();
    }
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "the adopt path is retried once"
    );
}

#[test]
fn another_users_draft_is_not_adopted() {
    let (base, seen) = stub(vec![
        (200, OTHERS_DRAFT),
        (403, "only the author may edit"),
        (200, REVIEWERS),
    ]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), CREATE);
    assert_eq!(code, 1);
    assert!(
        err.contains("draft mr-4 by Bob#0002: review.edit refused: ") && err.contains("only the author may edit"),
        "{err}"
    );
    assert!(!err.contains("not yours"), "{err}");
    seen.recv().unwrap();
    seen.recv().unwrap();
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "nothing after the refused edit"
    );
}

#[test]
fn adopting_without_a_reviewer_leaves_the_drafts_reviewers() {
    let (base, seen) = stub(vec![(200, DRAFTS), (200, EDITED), (200, READY)]);
    let dir = caller(&base);
    let argv = [
        "mr", "create", "--repo", REPO, "--source", FEATURE_ID, "--target", MAIN_ID, "--title", "Add x",
    ];
    let (code, _, err) = run(&dir.env(), &argv);
    assert_eq!(code, 0, "{err}");
    seen.recv().unwrap();
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-4/edit"));
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-4/ready"));
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "no setReviewers is sent"
    );
}

#[test]
fn ready_close_and_reopen_post_to_their_routes() {
    for (verb, path) in [("ready", "ready"), ("close", "close"), ("reopen", "reopen")] {
        let (base, seen) = stub(vec![(200, READY)]);
        let dir = caller(&base);
        let (code, out, err) = run(&dir.env(), &["mr", verb, "mr-4"]);
        assert_eq!(code, 0, "{verb}: {err}");
        assert!(out.contains("mr-4  !4"), "{out}");
        let seen = seen.recv().unwrap();
        assert_eq!(seen.line, post(&format!("/review/merge-requests/mr-4/{path}")));
        assert_eq!(body(&seen), json!({}));
    }
}

#[test]
fn edit_keeps_the_stored_description_when_only_the_title_is_given() {
    let (base, seen) = stub(vec![(200, STORED), (200, EDITED)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "edit", "mr-4", "--title", "New"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-4/get"));
    let edit = seen.recv().unwrap();
    assert_eq!(edit.line, post("/review/merge-requests/mr-4/edit"));
    assert_eq!(body(&edit), json!({ "title": "New", "description": "kept text" }));
    assert_eq!(run(&dir.env(), &["mr", "edit", "mr-4"]).0, 2, "an edit needs a field");
}

#[test]
fn reviewers_replaces_the_list() {
    let (base, seen) = stub(vec![(200, REVIEWERS)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "reviewers", "mr-4", "Ann#0001", "Bob#0002"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("reviewers  Ann#0001"), "{out}");
    let set = seen.recv().unwrap();
    assert_eq!(set.line, post("/review/merge-requests/mr-4/reviewers"));
    assert_eq!(body(&set), json!({ "reviewers": ["Ann#0001", "Bob#0002"] }));
    assert_eq!(run(&dir.env(), &["mr", "reviewers", "mr-4"]).0, 2);
}

#[test]
fn comment_on_a_line_is_on_the_new_side() {
    let (base, seen) = stub(vec![(201, COMMENTED), (201, COMMENTED)]);
    let dir = caller(&base);
    let (code, out, err) = run(
        &dir.env(),
        &["mr", "comment", "mr-4", "--file", "src/a.rs", "--line", "12", "nit"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("comment c9"), "{out}");
    let comment = seen.recv().unwrap();
    assert_eq!(comment.line, post("/review/merge-requests/mr-4/comments"));
    assert_eq!(
        body(&comment),
        json!({ "body": "nit", "file": "src/a.rs", "line": 12, "side": "new", "revision": "", "thread_root": "", "model": "", "agent_type": "" })
    );
    assert_eq!(run(&dir.env(), &["mr", "comment", "mr-4", "general"]).0, 0);
    assert_eq!(
        body(&seen.recv().unwrap()),
        json!({ "body": "general", "file": "", "line": 0, "side": "", "revision": "", "thread_root": "", "model": "", "agent_type": "" })
    );
    assert_eq!(
        run(&dir.env(), &["mr", "comment", "mr-4", "--line", "3", "x"]).0,
        2,
        "a line needs a file"
    );
}

#[test]
fn resolve_names_the_thread() {
    let (base, seen) = stub(vec![(204, "")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "resolve", "mr-4", "c1"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("resolved c1"), "{out}");
    let resolve = seen.recv().unwrap();
    assert_eq!(resolve.line, post("/review/merge-requests/mr-4/resolve"));
    assert_eq!(body(&resolve), json!({ "comment_id": "c1" }));
}

#[test]
fn approve_and_request_changes_send_the_head() {
    let (base, seen) = stub(vec![(200, APPROVED), (200, "[]"), (200, APPROVED), (200, "[]")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "approve", "mr-4", "--head", HEAD]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Ann#0001  approved  at aaaa  round 1"), "{out}");
    let approve = seen.recv().unwrap();
    assert_eq!(approve.line, post("/review/merge-requests/mr-4/review"));
    assert_eq!(
        body(&approve),
        json!({ "verdict": "approve", "body": "", "head": HEAD, "model": "", "agent_type": "" })
    );
    assert_eq!(
        run(&dir.env(), &["mr", "request-changes", "mr-4", "--head", HEAD, "fix it"]).0,
        0
    );
    let count = seen.recv().unwrap();
    assert_eq!(count.line, post("/review/merge-requests/mr-4/drafts/list"));
    assert_eq!(
        body(&seen.recv().unwrap()),
        json!({ "verdict": "request_changes", "body": "fix it", "head": HEAD, "model": "", "agent_type": "" })
    );
    assert_eq!(run(&dir.env(), &["mr", "approve", "mr-4"]).0, 2, "--head is required");
    assert_eq!(
        run(&dir.env(), &["mr", "request-changes", "mr-4", "--head", HEAD]).0,
        2,
        "a body is required"
    );
}

#[test]
fn a_verdict_on_a_moved_head_is_reported() {
    let (base, _seen) = stub(vec![(409, "the merge request moved on; review the new head")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "approve", "mr-4", "--head", HEAD, "lgtm"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("moved on") && err.contains("tracker mr show mr-4"),
        "{err}"
    );
}

#[test]
fn a_not_open_conflict_carries_no_head_hint() {
    let (base, _seen) = stub(vec![(409, "merge request is not open")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "approve", "mr-4", "--head", HEAD, "lgtm"]);
    assert_eq!(code, 1);
    assert!(err.contains("not open") && !err.contains("mr show"), "{err}");
}

#[test]
fn every_write_refuses_an_inherited_key() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let store = dir.store();
    let mut inherited = store.profile("me").unwrap().unwrap();
    inherited.api_key_inherited = true;
    store.save_profile("me", &inherited).unwrap();
    for argv in [
        CREATE.to_vec(),
        vec!["mr", "ready", "mr-4"],
        vec!["mr", "edit", "mr-4", "--title", "t"],
        vec!["mr", "reviewers", "mr-4", "Ann#0001"],
        vec!["mr", "comment", "mr-4", "x"],
        vec!["mr", "resolve", "mr-4", "c1"],
        vec!["mr", "approve", "mr-4", "--head", HEAD],
        vec!["mr", "request-changes", "mr-4", "--head", HEAD, "x"],
        vec!["mr", "close", "mr-4"],
        vec!["mr", "reopen", "mr-4"],
        vec!["mr", "merge", "mr-4", "--task", "TRK-5", "--agent", "a", "--model", "m"],
        vec!["mr", "set-rules", "--repo", REPO, "--review", "off"],
    ] {
        let (code, _, err) = run(&dir.env(), &argv);
        assert_eq!(code, 1, "{argv:?}");
        assert!(err.contains("tracker profile set-key"), "{argv:?}: {err}");
    }
    assert!(seen.try_recv().is_err(), "no request is sent");
}

/// `lore branch info` output for branch `name` with id `id`.
fn branch_info(name: &str, id: &str) -> (i32, String) {
    (0, format!("\u{1b}[1mBranch\u{1b}[32m {name}\u{1b}[0m\n  \u{1b}[1mID: \u{1b}[0m{id}\n  \u{1b}[1mLatest: \u{1b}[0mabc\n"))
}

/// `lore status` output in a working copy of `repository`.
fn status_in(repository: &str) -> (i32, String) {
    (
        0,
        format!("Repository {repository}\nOn branch swg-1 revision 3 -> abc\n"),
    )
}

/// Runs `tracker mr create --repo REPO --source <source> --target <target> --title "Add x"` with the scripted runner.
fn create_with(dir: &TempDir, source: &str, target: &str, runner: &Scripted) -> Result<(), Fail> {
    create_in(dir, &["--repo", REPO], source, target, runner)
}

/// [`create_with`] naming the repository with `place` (`--repo <id>` or `--project <key>`).
fn create_in(dir: &TempDir, place: &[&str], source: &str, target: &str, runner: &Scripted) -> Result<(), Fail> {
    let env = dir.env();
    let argv: Vec<String> = ["mr", "create"]
        .iter()
        .chain(place)
        .chain(&["--source", source, "--target", target, "--title", "Add x"])
        .map(|arg| arg.to_string())
        .collect();
    let args = args::parse(&argv).unwrap();
    let ctx = Ctx {
        env: &env,
        json: args.json,
        profile: args.profile.clone(),
        session: args.session.clone(),
        config_dir: args.config_dir.clone(),
    };
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    create(&ctx, &args, &words[2..], &mut Vec::new(), runner)
}

/// The branches the create request names.
fn created_branches(seen: &std::sync::mpsc::Receiver<Seen>) -> (Value, Value) {
    drafts_list(&seen.recv().unwrap());
    let create = body(&seen.recv().unwrap());
    (create["source_branch"].clone(), create["target_branch"].clone())
}

#[test]
fn create_resolves_branch_names_in_a_working_copy_of_the_repository() {
    let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![
        status_in(REPO),
        branch_info("feature", FEATURE_ID),
        branch_info("main", MAIN_ID),
    ]);
    create_with(&dir, "feature", "main", &runner).unwrap();
    assert_eq!(runner.commands(), ["status", "branch info feature", "branch info main"]);
    assert_eq!(created_branches(&seen), (json!(FEATURE_ID), json!(MAIN_ID)));
}

#[test]
fn create_resolves_branch_names_in_the_repository_the_project_links() {
    let (base, seen) = stub(vec![(200, LINKED), (200, NO_DRAFTS), (201, CREATED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![
        status_in(REPO),
        branch_info("feature", FEATURE_ID),
        branch_info("main", MAIN_ID),
    ]);
    create_in(&dir, &["--project", "TRK"], "feature", "main", &runner).unwrap();
    assert_eq!(runner.commands(), ["status", "branch info feature", "branch info main"]);
    assert_eq!(
        seen.recv().unwrap().line,
        post(&format!("/tracker/projects/{PROJECT_ID}/get"))
    );
    assert_eq!(created_branches(&seen), (json!(FEATURE_ID), json!(MAIN_ID)));
}

#[test]
fn create_mixes_a_name_and_an_id_on_either_flag() {
    for (source, target, resolved) in [
        ("feature", MAIN_ID, "branch info feature"),
        (FEATURE_ID, "main", "branch info main"),
    ] {
        let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
        let dir = lore_caller(&base);
        let info = if source == "feature" {
            branch_info("feature", FEATURE_ID)
        } else {
            branch_info("main", MAIN_ID)
        };
        let runner = Scripted::new(vec![status_in(REPO), info]);
        create_with(&dir, source, target, &runner).unwrap();
        assert_eq!(runner.commands(), ["status", resolved]);
        assert_eq!(created_branches(&seen), (json!(FEATURE_ID), json!(MAIN_ID)));
    }
}

#[test]
fn create_with_two_ids_runs_no_lore() {
    let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
    let dir = caller(&base);
    let runner = Scripted::new(vec![]);
    create_with(&dir, FEATURE_ID, MAIN_ID, &runner).unwrap();
    assert!(runner.commands().is_empty());
    assert_eq!(created_branches(&seen), (json!(FEATURE_ID), json!(MAIN_ID)));
}

#[test]
fn an_unknown_branch_name_is_refused_by_name_before_any_merge_request_call() {
    let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![status_in(REPO), (79, String::new())]);
    let message = refusal(create_with(&dir, "nope", MAIN_ID, &runner));
    assert_eq!(message, "unknown branch nope: `lore branch info nope` exited 79");
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "no merge request call"
    );
}

#[test]
fn a_branch_info_failure_other_than_not_found_is_not_called_unknown() {
    let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![status_in(REPO), (1, String::new())]);
    let message = refusal(create_with(&dir, "feature", MAIN_ID, &runner));
    assert_eq!(
        message,
        "cannot resolve branch feature: `lore branch info feature` exited 1"
    );
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "no merge request call"
    );
}

#[test]
fn a_name_outside_a_working_copy_of_the_repository_asks_for_ids() {
    for (status, here) in [
        (
            status_in(OTHER),
            format!(", and the current directory is a working copy of repository {OTHER}"),
        ),
        (
            (0, "On branch main\n".to_string()),
            ", and the current directory is no Lore working copy".to_string(),
        ),
        (
            (1, String::new()),
            ", and `lore status` exited 1 in the current directory".to_string(),
        ),
    ] {
        let (base, seen) = stub(vec![(200, NO_DRAFTS), (201, CREATED)]);
        let dir = lore_caller(&base);
        let runner = Scripted::new(vec![status]);
        match create_with(&dir, FEATURE_ID, "main", &runner) {
            Err(Fail::Usage(message)) => {
                assert!(
                    message.contains(&format!("working copy of repository {REPO}{here}")),
                    "{message}"
                );
                assert!(
                    message.contains("pass --source and --target as branch ids"),
                    "{message}"
                );
            }
            other => panic!("expected a usage error, got {other:?}"),
        }
        assert_eq!(runner.commands(), ["status"]);
        assert!(
            seen.recv_timeout(Duration::from_millis(300)).is_err(),
            "no merge request call"
        );
    }
}

#[test]
fn find_is_none_for_a_branch_lore_does_not_know() {
    let dir = lore_caller("http://127.0.0.1:9");
    let env = dir.env();
    let ctx = Ctx {
        env: &env,
        json: false,
        profile: None,
        session: None,
        config_dir: None,
    };
    let runner = Scripted::new(vec![
        (79, String::new()),
        branch_info("swg-7", FEATURE_ID),
        (1, String::new()),
    ]);
    let steps = LoreSteps {
        runner: &runner,
        program: lore::program(&ctx),
        token: Some(lore::token(&ctx).unwrap()),
        dir: None,
    };
    assert_eq!(steps.find("swg-7").unwrap(), None);
    assert_eq!(steps.find("swg-7").unwrap().as_deref(), Some(FEATURE_ID));
    let Err(Fail::Failed { message, .. }) = steps.find("swg-7") else {
        panic!("a failing lore is an error")
    };
    assert_eq!(
        message,
        "cannot resolve branch swg-7: `lore branch info swg-7` exited 1"
    );
    assert_eq!(
        runner.commands(),
        ["branch info swg-7", "branch info swg-7", "branch info swg-7"]
    );
}
