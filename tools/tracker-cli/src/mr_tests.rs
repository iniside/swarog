use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, Seen, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const REPO: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const LINKED: &str = r#"{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","public":false,"actions":["read"],"repository":"0123456789abcdef0123456789abcdef"}"#;
const UNLINKED: &str = r#"{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","public":false,"actions":["read"],"repository":""}"#;
const OPEN_PAGE: &str = r#"{"items":[{"id":"mr-1","repository":"0123456789abcdef0123456789abcdef","number":7,"source_branch":"feature","target_branch":"main","state":"open","draft":0}],"next_cursor":"","counts":{"open":1,"merged":0,"closed":0,"draft":0}}"#;
const MERGED_PAGE: &str = r#"{"items":[{"id":"mr-2","repository":"fedcba9876543210fedcba9876543210","number":3,"source_branch":"old","target_branch":"main","state":"merged","draft":0}],"next_cursor":"","counts":{"open":0,"merged":1,"closed":0,"draft":0}}"#;
const APPROVED_ONCE: &str = r#"{"merge_request":{"id":"mr-1","number":7,"state":"open"},"reviewers":[],"approvals":1,"comments":[],"next_cursor":""}"#;
const VIEW_FIRST: &str = r#"{"merge_request":{"id":"mr-1","number":7,"title":"Add x","source_branch":"feature","target_branch":"main","source_head":"aaaa","state":"open","draft":0},"reviewers":[{"user_id":"u1","handle":"Ann#0001","state":"approved","reviewed_head":"bbbb","rounds":1,"current":false},{"user_id":"u2","handle":"Bob#0002","state":"changes_requested","reviewed_head":"aaaa","rounds":2,"current":true}],"approvals":0,"comments":[{"id":"c1","thread_root":"","resolved":0},{"id":"c2","thread_root":"c1","resolved":0}],"next_cursor":"page-2","merge_allowed":false,"merge_blockers":["a reviewer requested changes"]}"#;
const VIEW_SECOND: &str = r#"{"merge_request":{"id":"mr-1"},"reviewers":[],"approvals":0,"comments":[{"id":"c3","thread_root":"","resolved":1},{"id":"c4","thread_root":"","resolved":0}],"next_cursor":""}"#;
const RULES: &str = r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3}"#;
const WRITTEN: &str = r#"{"review_required":false,"round_limit":2,"approvals_required":2,"override_allowed":true,"revision":4}"#;

fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut stored = profile(base);
    stored.project = Some("TRK".into());
    stored.projects.insert("TRK".into(), PROJECT_ID.into());
    store.save_profile("me", &stored).unwrap();
    store.save_settings(&Settings { default_profile: Some("me".into()) }).unwrap();
    let tokens = Tokens { access_token: "access".into(), refresh_token: Some("refresh".into()), expires_at: auth::now_secs() + 900 };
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
    assert_eq!(seen.recv().unwrap().line, post(&format!("/tracker/projects/{PROJECT_ID}/get")));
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
        "Bob#0002  changes_requested  round 2  current",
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
    assert_eq!(seen.recv().unwrap().line, post(&format!("/review/repositories/{OTHER}/rules/get")));
}

#[test]
fn set_rules_writes_the_changed_fields_at_the_read_revision() {
    let (base, seen) = stub(vec![(200, LINKED), (200, RULES), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "set-rules", "--review", "off", "--approvals", "2"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("review  off") && out.contains("revision  4"), "{out}");
    seen.recv().unwrap();
    assert_eq!(seen.recv().unwrap().line, post(&format!("/review/repositories/{REPO}/rules/get")));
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
    assert_eq!(seen.recv().unwrap().line, post(&format!("/review/repositories/{REPO}/rules")));
    assert!(seen.recv_timeout(Duration::from_millis(300)).is_err(), "a refused write is not sent again");
}

#[test]
fn set_rules_needs_a_change_and_on_or_off() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    assert_eq!(run(&dir.env(), &["mr", "set-rules", "--repo", REPO]).0, 2);
    assert_eq!(run(&dir.env(), &["mr", "set-rules", "--repo", REPO, "--review", "yes"]).0, 2);
}
