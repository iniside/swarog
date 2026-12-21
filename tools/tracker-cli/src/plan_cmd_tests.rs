use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const CURRENT: &str = r#"{"document":{"slug":"demo","version":3},"steps":[]}"#;
const EDITED: &str = r#"{"version":4}"#;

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
            ..Settings::default()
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

/// Runs `argv` against a stub answering the version read, then the edit; returns the edit request's body.
fn edit_of(argv: &[&str]) -> Value {
    let (base, seen) = stub(vec![(200, CURRENT), (200, EDITED)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), argv);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("(version 4)"), "{out}");
    let read = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        read.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/get HTTP/1.1")
    );
    let edit = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        edit.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/plan-edit HTTP/1.1")
    );
    let request: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(
        (&request["slug"], &request["expected_version"]),
        (&json!("demo"), &json!(3)),
        "the current version is read first"
    );
    request["edit"].clone()
}

#[test]
fn each_subcommand_builds_its_plan_edit() {
    assert_eq!(
        edit_of(&["plan", "section", "demo", "Context", "--body", "text"]),
        json!({ "op": "section", "title": "Context", "body": "text" })
    );
    assert_eq!(
        edit_of(&["plan", "remove-section", "demo", "Context"]),
        json!({ "op": "remove_section", "title": "Context" })
    );
    assert_eq!(
        edit_of(&[
            "plan",
            "add-step",
            "demo",
            "7b",
            "Export",
            "--body",
            "b",
            "--tag",
            "core-implementer",
            "--tag",
            "sonnet",
            "--after",
            "7"
        ]),
        json!({ "op": "add_step", "id": "7b", "title": "Export", "body": "b", "tags": ["core-implementer", "sonnet"], "after": "7" })
    );
    assert_eq!(
        edit_of(&["plan", "remove-step", "demo", "7b"]),
        json!({ "op": "remove_step", "id": "7b" })
    );
    assert_eq!(
        edit_of(&["plan", "move-step", "demo", "7b", "--after", "2"]),
        json!({ "op": "move_step", "id": "7b", "after": "2" })
    );
    assert_eq!(
        edit_of(&["plan", "move-step", "demo", "7b"]),
        json!({ "op": "move_step", "id": "7b" })
    );
    assert_eq!(
        edit_of(&["plan", "tags", "demo", "7b", "--tag", "opus"]),
        json!({ "op": "tags", "id": "7b", "tags": ["opus"] })
    );
}

#[test]
fn an_expected_version_skips_the_read_and_a_conflict_says_so() {
    let (base, seen) = stub(vec![(409, "expected_version: the document is at version 3")]);
    let dir = caller(&base);
    let (code, _, err) = run(
        &dir.env(),
        &["plan", "remove-step", "demo", "7", "--expected-version", "2"],
    );
    assert_eq!(code, crate::EXIT_FAILED, "{err}");
    assert!(err.contains("changed since version 2"), "{err}");
    let edit = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(edit.line.contains("plan-edit"), "{}", edit.line);
    assert_eq!(
        serde_json::from_str::<Value>(&edit.body).unwrap()["expected_version"],
        json!(2)
    );
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn another_conflict_passes_through_unchanged() {
    let legacy = "tracker: the plan is not structured";
    let (base, _seen) = stub(vec![(409, "tracker: the plan is not structured")]);
    let dir = caller(&base);
    let (code, _, err) = run(
        &dir.env(),
        &["plan", "remove-step", "demo", "7", "--expected-version", "2"],
    );
    assert_eq!(code, crate::EXIT_FAILED, "{err}");
    assert!(err.contains(legacy) && !err.contains("changed since"), "{err}");
}

#[test]
fn a_stale_version_conflict_is_reworded() {
    let (base, _seen) = stub(vec![(409, "expected_version: the document is at version 5")]);
    let dir = caller(&base);
    let (_, _, err) = run(
        &dir.env(),
        &["plan", "remove-step", "demo", "7", "--expected-version", "2"],
    );
    assert!(err.contains("changed since version 2"), "{err}");
}

#[test]
fn a_tag_outside_an_explicit_list_is_refused() {
    let allowed = vec!["opus".to_string(), "sonnet".to_string()];
    assert!(super::check_against(&["opus"], Some(&allowed)).is_ok());
    let fail = super::check_against(&["opus", "nope"], Some(&allowed)).unwrap_err();
    assert!(matches!(&fail, crate::Fail::Usage(m) if m.contains("nope")), "{fail:?}");
    assert!(super::check_against(&["anything"], None).is_ok());
}

#[test]
fn a_tag_outside_the_repos_list_is_refused_before_any_call() {
    let (base, seen) = stub(vec![(200, CURRENT)]);
    let dir = caller(&base);
    for argv in [
        &["plan", "tags", "demo", "7", "--tag", "no-such-tag"][..],
        &["plan", "add-step", "demo", "7", "T", "--tag", "no-such-tag"],
    ] {
        let (code, _, err) = run(&dir.env(), argv);
        assert_eq!(code, crate::EXIT_USAGE, "{err}");
        assert!(err.contains("no-such-tag"), "{err}");
    }
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_tag_check_in_a_lore_only_root_uses_its_list() {
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.path.join(".lore")).unwrap();
    std::fs::create_dir_all(dir.path.join(".agents/shared")).unwrap();
    std::fs::write(dir.path.join(crate::plan::TAGS_FILE), "agents = [\"opus\"]\n").unwrap();
    let start = dir.path.join("tools");
    std::fs::create_dir_all(&start).unwrap();
    assert!(super::check_tags_in(&start, &["opus"]).is_ok());
    let fail = super::check_tags_in(&start, &["nope"]).unwrap_err();
    assert!(matches!(&fail, crate::Fail::Usage(m) if m.contains("nope")), "{fail:?}");
}

#[test]
fn usage_errors_make_no_call() {
    let (base, seen) = stub(vec![(200, CURRENT)]);
    let dir = caller(&base);
    for argv in [
        &["plan", "section", "demo", "Context"][..],
        &["plan", "remove-step", "demo"],
        &["plan", "remove-step", "demo", "1", "2"],
        &["plan", "remove-step", "demo", "1", "--tag", "x"],
        &["plan", "tags", "demo", "7"],
        &["plan", "add-step", "demo", "7", "T"],
    ] {
        assert_eq!(run(&dir.env(), argv).0, crate::EXIT_USAGE, "{argv:?}");
    }
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}
