use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::Duration;

use serde_json::{json, Value};

use super::{create, merge};
use crate::args;
use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::lore::Runner;
use crate::test_support::{profile, run, stub, Seen, TempDir};
use crate::{Ctx, Fail};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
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

fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut stored = profile(base);
    stored.project = Some("TRK".into());
    stored.projects.insert("TRK".into(), PROJECT_ID.into());
    store.save_profile("me", &stored).unwrap();
    store
        .save_settings(&Settings {
            default_profile: Some("me".into()),
        })
        .unwrap();
    let tokens = Tokens {
        access_token: "access".into(),
        refresh_token: Some("refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    dir
}

fn body(seen: &Seen) -> Value {
    serde_json::from_str(&seen.body).unwrap()
}

fn post(path: &str) -> String {
    format!("POST {path} HTTP/1.1")
}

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
    let (base, seen) = stub(vec![(200, APPROVED), (200, APPROVED)]);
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

const MERGE_HEAD: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const ALLOWED: &str = r#"{"merge_request":{"id":"mr-1","number":7,"source_branch":"feature","target_branch":"main","source_head":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1","state":"open","draft":0},"reviewers":[],"approvals":1,"comments":[],"next_cursor":"","merge_allowed":true,"merge_blockers":[]}"#;
const BLOCKED: &str = r#"{"merge_request":{"id":"mr-1","number":7,"source_branch":"feature","target_branch":"main","source_head":"a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1","state":"open","draft":0},"reviewers":[],"approvals":0,"comments":[],"next_cursor":"","merge_allowed":false,"merge_blockers":["a reviewer requested changes","1 approval required, 0 given"]}"#;
const OVERRIDDEN: &str = r#"{"id":"c9","body":"merged despite changes requested"}"#;

/// One Lore command the runner was asked to start, as its argument words.
struct LoreCall {
    args: String,
    words: Vec<String>,
    env: Vec<(String, String)>,
    remove: Vec<String>,
}

/// Answers each Lore command in turn with a scripted exit code and stdout.
struct Scripted {
    answers: RefCell<VecDeque<(i32, String)>>,
    calls: RefCell<Vec<LoreCall>>,
}

impl Scripted {
    fn new(answers: Vec<(i32, String)>) -> Self {
        Scripted {
            answers: RefCell::new(answers.into()),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn answer(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> (i32, String) {
        assert_eq!(program, "lore");
        let env = env
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
        let remove = remove.iter().map(|name| name.to_string()).collect();
        self.calls.borrow_mut().push(LoreCall {
            args: args.join(" "),
            words: args.to_vec(),
            env,
            remove,
        });
        self.answers
            .borrow_mut()
            .pop_front()
            .expect("an unscripted lore command")
    }

    fn commands(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|call| call.args.clone()).collect()
    }
}

impl Runner for Scripted {
    fn run(&self, program: &str, args: &[String], env: &[(&str, &str)], remove: &[&str]) -> Result<i32, Fail> {
        Ok(self.answer(program, args, env, remove).0)
    }

    fn capture(
        &self,
        program: &str,
        args: &[String],
        env: &[(&str, &str)],
        remove: &[&str],
    ) -> Result<(i32, String), Fail> {
        Ok(self.answer(program, args, env, remove))
    }
}

/// `lore branch info` output for branch `feature` as v0.15.0 prints it, with its colour codes.
fn info(latest: &str) -> (i32, String) {
    info_of("feature", latest)
}

/// `lore branch info` output for branch `name`.
fn info_of(name: &str, latest: &str) -> (i32, String) {
    (0, format!("\u{1b}[1mBranch\u{1b}[32m {name}\u{1b}[0m\n  \u{1b}[1mID: \u{1b}[0mb-1\n  \u{1b}[1mLatest: \u{1b}[0m{latest}\n  \u{1b}[1mRemote Latest: \u{1b}[0mremote\n"))
}

fn ok() -> (i32, String) {
    (0, String::new())
}

/// `caller` with a fresh Lore session in the profile's Lore slot.
fn lore_caller(base: &str) -> TempDir {
    let dir = caller(base);
    let store = dir.store();
    let mut me = store.profile("me").unwrap().unwrap();
    me.lore_client_id = "lore-cli".into();
    store.save_profile("me", &me).unwrap();
    let tokens = Tokens {
        access_token: "lore-access".into(),
        refresh_token: None,
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Lore, &tokens).unwrap();
    dir
}

/// Runs `tracker <argv>` through `mr merge` with the scripted runner, `argv` as given.
fn merge_raw(dir: &TempDir, argv: &[&str], runner: &Scripted) -> (Result<(), Fail>, String) {
    let env = dir.env();
    let argv: Vec<String> = argv.iter().map(|arg| arg.to_string()).collect();
    let args = args::parse(&argv).unwrap();
    let ctx = Ctx {
        env: &env,
        json: args.json,
        profile: args.profile.clone(),
    };
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    let result = merge(&ctx, &args, &words[2..], &mut out, runner);
    (result, String::from_utf8(out).unwrap())
}

const ITEM: &str = r#"{"key":"TRK-5","title":"Fix it","state":"in_progress"}"#;

/// The signing flags every merge needs, and the trailer paragraph they give.
const SIGN: [&str; 6] = ["--task", "TRK-5", "--agent", "lore-implementer", "--model", "opus"];
const TRAILERS: &str = "Task: TRK-5\nAgent: lore-implementer\nModel: opus";

/// [`merge_raw`] with [`SIGN`] appended; the server must first answer the task check (`ITEM`).
fn merge_with(dir: &TempDir, argv: &[&str], runner: &Scripted) -> (Result<(), Fail>, String) {
    let argv: Vec<&str> = argv.iter().chain(&SIGN).copied().collect();
    merge_raw(dir, &argv, runner)
}

fn refusal(result: Result<(), Fail>) -> String {
    match result {
        Err(Fail::Failed { message, .. }) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

const SIX: [&str; 6] = [
    "branch info feature",
    "branch switch main",
    "branch info main",
    "branch merge start feature --message Merge feature\n\nTask: TRK-5\nAgent: lore-implementer\nModel: opus",
    "branch info main",
    "push",
];

#[test]
fn an_allowed_merge_runs_the_six_lore_commands_in_order() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, out) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    assert_eq!(result, Ok(()));
    assert!(out.contains("merged feature into main at t-2 and pushed"), "{out}");
    assert_eq!(runner.commands(), SIX);
    for call in runner.calls.borrow().iter() {
        assert_eq!(
            call.env,
            vec![("LORE_IDENTITY_TOKEN".to_string(), "lore-access".to_string())]
        );
        assert_eq!(call.remove, vec!["LORE_ACCESS_TOKEN".to_string()]);
    }
    assert!(seen.recv().unwrap().line.contains("TRK-5"), "the task check first");
    let get = seen.recv().unwrap();
    assert_eq!(get.line, post("/review/merge-requests/mr-1/get"));
    assert!(
        seen.try_recv().is_err(),
        "the task check and one read, no other request"
    );
}

#[test]
fn a_blocked_merge_prints_the_blockers_and_runs_no_lore() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, BLOCKED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(
        message.contains("a reviewer requested changes; 1 approval required, 0 given"),
        "{message}"
    );
    assert!(runner.commands().is_empty());
}

#[test]
fn override_posts_at_the_shown_head_then_rereads_and_merges() {
    let (base, seen) = stub(vec![(200, ITEM), (200, BLOCKED), (200, OVERRIDDEN), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1", "--override", "only nits left"], &runner);
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"), "the task check first");
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    let overridden = seen.recv().unwrap();
    assert_eq!(overridden.line, post("/review/merge-requests/mr-1/override"));
    assert_eq!(
        body(&overridden),
        json!({ "head": MERGE_HEAD, "reason": "only nits left" })
    );
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    assert_eq!(runner.commands(), SIX);
}

#[test]
fn override_is_skipped_when_the_gate_already_allows() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1", "--override", "only nits left"], &runner);
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"), "the task check first");
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    assert!(seen.try_recv().is_err(), "one read, no override request");
    assert_eq!(runner.commands(), SIX);
}

#[test]
fn a_local_source_ahead_of_the_reviewed_head_is_refused_before_the_switch() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info("b2b2")]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(message.contains("local source has unreviewed revisions"), "{message}");
    assert_eq!(runner.commands(), ["branch info feature"]);
}

#[test]
fn branch_info_without_a_latest_line_is_refused() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![(0, "  Remote Latest: a1a1\n".to_string())]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(message.contains("printed no Latest line"), "{message}");
    assert_eq!(runner.commands(), ["branch info feature"]);
}

#[test]
fn a_merge_that_leaves_the_target_unchanged_is_not_pushed() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), ok(), info("t-1")]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(
        message.contains("merge has conflicts: resolve, commit, then tracker lore -- push"),
        "{message}"
    );
    assert_eq!(runner.commands(), SIX[..5]);
}

#[test]
fn a_failing_branch_merge_stops_before_the_push() {
    let (base, _seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), (1, String::new())]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    let message = refusal(result);
    assert!(message.contains(&format!("`lore {}` exited 1", SIX[3])), "{message}");
    assert_eq!(runner.commands(), SIX[..4]);
}

/// [`ALLOWED`] with the merge request titled `title` (a JSON string body).
fn allowed_titled(title: &str) -> &'static str {
    allowed_described(title, "")
}

/// [`ALLOWED`] with the merge request titled `title` and described by `description`.
fn allowed_described(title: &str, description: &str) -> &'static str {
    let fields = format!(
        r#""number":7,"title":{},"description":{},"#,
        json!(title),
        json!(description)
    );
    ALLOWED.replacen(r#""number":7,"#, &fields, 1).leak()
}

/// The argument words of the `lore branch merge start` call `mr merge mr-1` signed with [`SIGN`] made for the view
/// `view`, the source's `lore branch info` answering with `source_info`.
fn merge_start_args(view: &'static str, source_info: (i32, String)) -> Vec<String> {
    signed_merge_start_args(view, source_info, &SIGN, vec![(200, ITEM)])
}

/// [`merge_start_args`] for `mr merge mr-1 <flags>`, the server first answering `before` (the task check).
fn signed_merge_start_args(
    view: &'static str,
    source_info: (i32, String),
    flags: &[&str],
    before: Vec<(u16, &'static str)>,
) -> Vec<String> {
    let mut answers = before;
    answers.push((200, view));
    let (base, _seen) = stub(answers);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![source_info, ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let argv: Vec<&str> = ["mr", "merge", "mr-1"].iter().chain(flags).copied().collect();
    let (result, _) = merge_raw(&dir, &argv, &runner);
    assert_eq!(result, Ok(()));
    let calls = runner.calls.borrow();
    let start = calls
        .iter()
        .find(|call| call.args.starts_with("branch merge start "))
        .expect("a merge start");
    start.words.clone()
}

#[test]
fn the_merge_message_is_the_source_name_and_the_title() {
    let view = allowed_titled("fix(tracker): merges carry a title");
    let args = merge_start_args(view, info_of("swg-13", MERGE_HEAD));
    let message = format!("Merge swg-13: fix(tracker): merges carry a title\n\n{TRAILERS}");
    assert_eq!(
        args,
        ["branch", "merge", "start", "feature", "--message", message.as_str()]
    );
}

#[test]
fn the_merge_message_keeps_the_whole_title_on_one_line_as_one_argument() {
    let title = format!("a \"quoted\"\n `title`  {}", "x".repeat(100));
    let args = merge_start_args(allowed_titled(&title), info(MERGE_HEAD));
    let message = format!("Merge feature: a \"quoted\" `title` {}\n\n{TRAILERS}", "x".repeat(100));
    assert_eq!(
        args,
        ["branch", "merge", "start", "feature", "--message", message.as_str()]
    );
}

#[test]
fn a_blank_title_falls_back_to_merge_source() {
    let args = merge_start_args(allowed_titled(" \n "), info(MERGE_HEAD));
    assert_eq!(args[5], format!("Merge feature\n\n{TRAILERS}"));
}

#[test]
fn without_a_branch_name_line_the_message_names_the_source_id() {
    let unnamed = (0, format!("  Latest: {MERGE_HEAD}\n"));
    let args = merge_start_args(allowed_titled("Add x"), unnamed);
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_description_follows_the_subject_after_a_blank_line() {
    let view = allowed_described("Add x", "\r\n  What changed:\r\n\r\n- a thing\r\n\r\n");
    let args = merge_start_args(view, info(MERGE_HEAD));
    assert_eq!(
        args[5],
        format!("Merge feature: Add x\n\nWhat changed:\n\n- a thing\n\n{TRAILERS}")
    );
}

#[test]
fn a_blank_description_is_left_out() {
    let args = merge_start_args(allowed_described("Add x", " \n\t "), info(MERGE_HEAD));
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_flags_sign_the_merge_with_a_trailer_paragraph() {
    let view = allowed_described("Add x", "Body.");
    let flags = ["--task", "TRK-5", "--agent", "lore-implementer", "--model", "opus"];
    let args = signed_merge_start_args(view, info(MERGE_HEAD), &flags, vec![(200, ITEM)]);
    assert_eq!(
        args[5],
        "Merge feature: Add x\n\nBody.\n\nTask: TRK-5\nAgent: lore-implementer\nModel: opus"
    );
}

#[test]
fn a_merge_missing_any_signing_flag_is_a_usage_error_before_any_request() {
    let missing: [&[&str]; 4] = [
        &[],
        &["--agent", "lore-implementer", "--model", "opus"],
        &["--task", "TRK-5", "--model", "opus"],
        &["--task", "TRK-5", "--override", "nits"],
    ];
    for flags in missing {
        let (base, seen) = stub(vec![]);
        let dir = lore_caller(&base);
        let runner = Scripted::new(vec![]);
        let argv: Vec<&str> = ["mr", "merge", "mr-1"].iter().chain(flags).copied().collect();
        let (result, _) = merge_raw(&dir, &argv, &runner);
        assert!(
            matches!(&result, Err(Fail::Usage(message)) if message.contains("needs --task <item> and --agent <type>")),
            "{flags:?}: {result:?}"
        );
        assert!(seen.try_recv().is_err(), "{flags:?}: no request");
        assert!(runner.commands().is_empty(), "{flags:?}: no lore");
    }
}

#[test]
fn a_description_ending_in_trailer_like_lines_is_followed_by_the_flag_trailers() {
    let view = allowed_described("Add x", "What changed.\n\nTests: 5 passed\nTask: SWG-3\n");
    let args = merge_start_args(view, info(MERGE_HEAD));
    assert_eq!(
        args[5],
        format!("Merge feature: Add x\n\nWhat changed.\n\nTests: 5 passed\nTask: SWG-3\n\n{TRAILERS}")
    );
    let last = args[5].rsplit("\n\n").next().unwrap();
    assert_eq!(last, TRAILERS, "the server reads trailers from the last paragraph only");
}

#[test]
fn the_flag_values_are_trimmed_in_the_trailers() {
    let flags = [
        "--task",
        " TRK-5 ",
        "--agent",
        "\tlore-implementer ",
        "--model",
        " opus",
    ];
    let args = signed_merge_start_args(allowed_titled("Add x"), info(MERGE_HEAD), &flags, vec![(200, ITEM)]);
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_task_key_is_checked_before_the_view_is_read() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_raw(
        &dir,
        &["mr", "merge", "mr-1", "--task", "TRK-5", "--agent", "a", "--model", "m"],
        &runner,
    );
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"));
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
}

#[test]
fn an_unknown_task_is_refused_before_the_merge_request_is_read_or_lore_runs() {
    let (base, seen) = stub(vec![(404, "tracker: not found")]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_raw(
        &dir,
        &[
            "mr", "merge", "mr-1", "--task", "TRK-99", "--agent", "a", "--model", "m",
        ],
        &runner,
    );
    assert!(
        matches!(result, Err(Fail::Failed { status: Some(404), .. })),
        "{result:?}"
    );
    seen.recv().unwrap();
    assert!(seen.try_recv().is_err(), "only the task check");
    assert!(runner.commands().is_empty());
}

#[test]
fn a_flag_that_is_not_one_non_empty_line_is_refused_before_any_request() {
    for flags in [["--task", " "], ["--agent", "a\nb"], ["--model", "opus\r"]] {
        let (base, seen) = stub(vec![]);
        let dir = lore_caller(&base);
        let runner = Scripted::new(vec![]);
        let argv: Vec<&str> = ["mr", "merge", "mr-1"].iter().chain(&flags).copied().collect();
        let (result, _) = merge_raw(&dir, &argv, &runner);
        assert!(
            matches!(&result, Err(Fail::Usage(message)) if message.contains("must be one non-empty line")),
            "{flags:?}: {result:?}"
        );
        assert!(seen.try_recv().is_err(), "{flags:?}: no request");
        assert!(runner.commands().is_empty());
    }
}

/// A `tracker.myClaims` answer: the caller's claim on TRK-5 with model `model`, and one on TRK-7.
fn my_claims(model: &str) -> &'static str {
    format!(r#"{{"items":[{{"key":"TRK-7","claim_model":"sonnet"}},{{"key":"TRK-5","claimed_by":"Agent#0007","claim_model":{}}}],"next_cursor":""}}"#, json!(model)).leak()
}

#[test]
fn without_model_the_merge_is_signed_with_the_callers_claim_model() {
    let flags = ["--task", "TRK-5", "--agent", "lore-implementer"];
    let args = signed_merge_start_args(
        allowed_titled("Add x"),
        info(MERGE_HEAD),
        &flags,
        vec![(200, ITEM), (200, my_claims(" opus "))],
    );
    assert_eq!(args[5], format!("Merge feature: Add x\n\n{TRAILERS}"));
}

#[test]
fn the_model_flag_wins_over_the_claim_and_reads_no_claims() {
    let (base, seen) = stub(vec![(200, ITEM), (200, ALLOWED)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![info(MERGE_HEAD), ok(), info("t-1"), ok(), info("t-2"), ok()]);
    let (result, _) = merge_with(&dir, &["mr", "merge", "mr-1"], &runner);
    assert_eq!(result, Ok(()));
    assert!(seen.recv().unwrap().line.contains("TRK-5"));
    assert_eq!(seen.recv().unwrap().line, post("/review/merge-requests/mr-1/get"));
    assert!(seen.try_recv().is_err(), "no claim lookup");
    assert_eq!(runner.commands(), SIX);
}

/// `mr merge mr-1 --task TRK-5 --agent a` with `tracker.myClaims` answering `claims`: the refusal, after which
/// neither the merge request is read nor Lore runs.
fn claim_refusal(claims: &'static str) -> String {
    let (base, seen) = stub(vec![(200, ITEM), (200, claims)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![]);
    let (result, _) = merge_raw(
        &dir,
        &["mr", "merge", "mr-1", "--task", "TRK-5", "--agent", "a"],
        &runner,
    );
    seen.recv().unwrap();
    assert_eq!(seen.recv().unwrap().line, post("/tracker/my-claims"));
    assert!(
        seen.recv_timeout(Duration::from_millis(300)).is_err(),
        "the merge request is not read"
    );
    assert!(runner.commands().is_empty());
    match result {
        Err(Fail::Usage(message)) => message,
        other => panic!("expected a usage error, got {other:?}"),
    }
}

#[test]
fn a_claim_without_a_model_asks_for_the_model_flag() {
    assert_eq!(
        claim_refusal(my_claims("")),
        "task TRK-5 has no claim model; pass --model"
    );
}

#[test]
fn a_task_claimed_by_someone_else_asks_for_the_model_flag() {
    let theirs = r#"{"items":[{"key":"TRK-7","claim_model":"sonnet"}],"next_cursor":""}"#;
    assert_eq!(claim_refusal(theirs), "you hold no claim on task TRK-5; pass --model");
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
fn branch_id_is_none_for_a_branch_lore_does_not_know() {
    let dir = lore_caller("http://127.0.0.1:9");
    let env = dir.env();
    let ctx = Ctx {
        env: &env,
        json: false,
        profile: None,
    };
    let runner = Scripted::new(vec![
        (79, String::new()),
        branch_info("swg-7", FEATURE_ID),
        (1, String::new()),
    ]);
    assert_eq!(super::branch_id(&ctx, &runner, "swg-7").unwrap(), None);
    assert_eq!(
        super::branch_id(&ctx, &runner, "swg-7").unwrap().as_deref(),
        Some(FEATURE_ID)
    );
    let Err(Fail::Failed { message, .. }) = super::branch_id(&ctx, &runner, "swg-7") else {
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
