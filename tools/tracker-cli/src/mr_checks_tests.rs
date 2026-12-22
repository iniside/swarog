//! Tests of the required checks and the source branch in `mr show`, `mr rules` and `mr set-checks`.

use serde_json::{json, Value};

use super::super::mr_fixtures::{body, caller, post};
use crate::test_support::{run, stub};

const REPO: &str = "0123456789abcdef0123456789abcdef";
/// A view as a server without checks answers it.
const OLD_VIEW: &str = r#"{"merge_request":{"id":"mr-1","number":7,"title":"Add x","source_branch":"feature","target_branch":"main","source_head":"aaaa","state":"open","draft":0},"reviewers":[],"approvals":0,"comments":[],"next_cursor":"","merge_allowed":false,"merge_blockers":["1 approval required, 0 given"]}"#;
const OLD_SHOWN: &str = "!7  Add x\nid  mr-1\nbranches  feature -> main\nstate  open\nsource head  aaaa\napprovals  0 at the current head\nreviewers  (none)\nopen threads  0\nmerge allowed  no\n  blocker: 1 approval required, 0 given\n";
const OLD_RULES: &str =
    r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3}"#;
const OLD_RULES_SHOWN: &str = "repository  0123456789abcdef0123456789abcdef\nreview  on\nround limit  2\napprovals  1\noverride  on\nrevision  3\n";
const RULES: &str = r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3,"required_checks":{"contexts":["build","lint"],"revision":5}}"#;
const CHECKS: &str = r#"{"contexts":["build"],"revision":6}"#;

fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

fn status(context: &str, state: &str, description: &str, url: &str) -> Value {
    json!({ "context": context, "state": state, "description": description, "url": url, "reporter_handle": "ci #1", "updated_at": "2026-12-22T00:00:00Z" })
}

fn show(view: &'static str) -> String {
    let (base, _seen) = stub(vec![(200, view)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "show", "mr-1"]);
    assert_eq!(code, 0, "{err}");
    out
}

#[test]
fn a_server_without_checks_shows_the_merge_request_and_the_rules_as_before() {
    assert_eq!(show(OLD_VIEW), OLD_SHOWN);
    let (base, _seen) = stub(vec![(200, OLD_RULES)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "rules", "--repo", REPO]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, OLD_RULES_SHOWN);
}

#[test]
fn show_prints_each_check_state_required_ones_first() {
    let mut view: Value = serde_json::from_str(OLD_VIEW).unwrap();
    view["required_checks"] = json!(["ok", "bad", "wait", "broke", "gone"]);
    view["statuses"] = json!([
        status("bad", "failure", "2 tests failed", "https://ci/2"),
        status("broke", "error", "", ""),
        status("extra", "success", "", ""),
        status("ok", "success", "", ""),
        status("wait", "pending", "", ""),
    ]);
    let out = show(leak(view));
    assert!(
        out.contains("checks\n  ok  success  required\n  bad  failure  required  2 tests failed  https://ci/2\n  wait  pending  required\n  broke  error  required\n  gone  missing  required\n  extra  success\n"),
        "{out}"
    );
}

#[test]
fn show_escapes_what_a_build_sent() {
    let mut view: Value = serde_json::from_str(OLD_VIEW).unwrap();
    view["required_checks"] = json!(["a\u{1b}[2J"]);
    view["statuses"] = json!([status(
        "b\rmerge allowed  yes",
        "success",
        "x\u{9b}31m\u{202e}",
        "https://ci/\n\u{7}"
    )]);
    view["merge_blockers"] = json!(["check a\u{1b}[2J is missing"]);
    let out = show(leak(view));
    assert!(
        !out.chars().any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'),
        "{out:?}"
    );
    assert!(out.contains("a\\u{1b}[2J  missing  required"), "{out}");
    assert!(out.contains("blocker: check a\\u{1b}[2J is missing"), "{out}");
    assert!(out.contains("https://ci/\\u{a}"), "{out}");
}

#[test]
fn rules_prints_the_required_checks() {
    let (base, _seen) = stub(vec![(200, RULES)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "rules", "--repo", REPO]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("required checks  build, lint  (list revision 5)"), "{out}");
}

#[test]
fn set_checks_sends_the_list_at_the_list_revision_it_read() {
    for (argv, contexts) in [
        (vec!["mr", "set-checks", "--repo", REPO, "build"], json!(["build"])),
        (vec!["mr", "set-checks", "--repo", REPO, "--none"], json!([])),
    ] {
        let (base, seen) = stub(vec![(200, RULES), (200, CHECKS)]);
        let dir = caller(&base);
        let (code, out, err) = run(&dir.env(), &argv);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("was  build, lint  (list revision 5)"), "{out}");
        assert!(out.contains("required checks  build  (list revision 6)"), "{out}");
        assert_eq!(
            seen.recv().unwrap().line,
            post(&format!("/review/repositories/{REPO}/rules/get"))
        );
        let written = seen.recv().unwrap();
        assert_eq!(
            written.line,
            post(&format!("/review/repositories/{REPO}/required-checks"))
        );
        assert_eq!(body(&written), json!({ "contexts": contexts, "revision": 5 }));
    }
}

#[test]
fn set_checks_says_what_to_do_about_a_conflict_and_a_refusal() {
    for (status, answer, expected) in [
        (
            409,
            r#"{"status":"Conflict","err":"the required checks changed; reload them"}"#,
            "`tracker mr rules`",
        ),
        (
            403,
            r#"{"status":"Forbidden","err":"api key policy forbids this operation"}"#,
            "agent role keys do not",
        ),
    ] {
        let (base, _seen) = stub(vec![(200, RULES), (status, answer)]);
        let dir = caller(&base);
        let (code, _, err) = run(&dir.env(), &["mr", "set-checks", "--repo", REPO, "build"]);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains(expected), "{err}");
        assert!(err.contains("nothing was changed"), "{err}");
    }
}

#[test]
fn set_checks_writes_nothing_without_a_list_or_on_a_server_without_checks() {
    let (base, seen) = stub(vec![(200, OLD_RULES)]);
    let dir = caller(&base);
    assert_eq!(run(&dir.env(), &["mr", "set-checks", "--repo", REPO]).0, 2);
    assert_eq!(
        run(&dir.env(), &["mr", "set-checks", "--repo", REPO, "--none", "build"]).0,
        2
    );
    let (code, _, err) = run(&dir.env(), &["mr", "set-checks", "--repo", REPO, "build"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("no required checks"), "{err}");
    seen.recv().unwrap();
    assert!(seen.try_recv().is_err(), "only the read is sent");
}

#[test]
fn show_names_a_deleted_source_branch() {
    let mut view: Value = serde_json::from_str(OLD_VIEW).unwrap();
    view["merge_request"]["source_deleted_at"] = json!("");
    view["merge_request"]["source_branch_name"] = json!("");
    assert_eq!(show(leak(view.clone())), OLD_SHOWN);
    view["merge_request"]["source_deleted_at"] = json!("2026-12-22T01:02:03Z");
    let out = show(leak(view.clone()));
    assert!(
        out.contains("\nbranches  feature -> main\nsource branch  deleted 2026-12-22T01:02:03Z\nstate  open\n"),
        "{out}"
    );
    view["merge_request"]["source_branch_name"] = json!("swg-7\u{1b}[2J");
    let out = show(leak(view));
    assert!(out.contains("deleted 2026-12-22T01:02:03Z  swg-7\\u{1b}[2J\n"), "{out}");
}

#[test]
fn rules_prints_the_branch_cleanup() {
    for (enabled, shown) in [(true, "on"), (false, "off")] {
        let mut rules: Value = serde_json::from_str(OLD_RULES).unwrap();
        rules["branch_cleanup"] = json!({ "enabled": enabled, "revision": 1 });
        let (base, _seen) = stub(vec![(200, leak(rules))]);
        let dir = caller(&base);
        let (code, out, err) = run(&dir.env(), &["mr", "rules", "--repo", REPO]);
        assert_eq!(code, 0, "{err}");
        assert!(out.ends_with(&format!("\ndelete merged branches  {shown}\n")), "{out}");
    }
}
