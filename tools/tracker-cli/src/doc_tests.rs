use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const FILE: &str = "2026-12-13-2100-demo-plan.md";
const KEYED: &str = "# Demo\n\nStatus: draft\n\n## Steps\n\n### Step 1 (TRK-7): a [x]\n\n### Step 2 (TRK-9): b [x]\n";
const DETAIL: &str = r#"{"document":{"slug":"demo"},"steps":[{"id":"1","key":"TRK-7","title":"1: a","state":"open"}],"commits":[],"more_commits":false}"#;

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

fn plan_file(dir: &TempDir, text: &str) -> String {
    let path = dir.path.join(FILE);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn offline_errors_exit_usage_before_any_call() {
    // The stub holds an answer a call would take; no connection is made, so it stays unread.
    let (base, seen) = stub(vec![(200, DETAIL)]);
    let dir = caller(&base);
    let file = plan_file(&dir, "# T\n\n## Steps\n\n### Krok 1\n");
    let (code, _, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    assert!(err.contains(":1: missing `Status:`") && err.contains(":5: "), "{err}");
    assert_eq!(run(&dir.env(), &["doc", "check", &format!("{file}.nope")]).0, crate::EXIT_USAGE);
    assert_eq!(run(&dir.env(), &["doc", "check"]).0, crate::EXIT_USAGE);
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn check_asks_the_server_that_every_key_is_a_step() {
    let (base, seen) = stub(vec![(200, DETAIL), (200, DETAIL)]);
    let dir = caller(&base);
    let file = plan_file(&dir, KEYED);
    let (code, _, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert_eq!(err.trim(), format!("{file}:9: TRK-9 is not a step of document demo in TRK"));
    let seen_one = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(seen_one.line, format!("POST /tracker/projects/{PROJECT_ID}/documents/get HTTP/1.1"));
    assert_eq!(serde_json::from_str::<Value>(&seen_one.body).unwrap(), json!({ "slug": "demo" }));
    let ok = plan_file(&dir, &KEYED.replace(" (TRK-9)", ""));
    let (code, out, err) = run(&dir.env(), &["--json", "doc", "check", &ok]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), json!({ "file": ok, "slug": "demo", "status": "draft", "steps": 2, "keyed": 1 }));
}

#[test]
fn a_key_on_another_step_id_is_an_error() {
    let (base, _seen) = stub(vec![(200, DETAIL)]);
    let dir = caller(&base);
    let file = plan_file(&dir, &KEYED.replace("### Step 2 (TRK-9)", "### Step 2 (TRK-7)").replace("### Step 1 (TRK-7)", "### Step 1"));
    let (code, _, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert_eq!(err.trim(), format!("{file}:9: TRK-7 is on step 1 of document demo in TRK, not step 2"));
}

#[test]
fn a_file_without_keys_makes_no_call() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let file = plan_file(&dir, &KEYED.replace(" (TRK-7)", "").replace(" (TRK-9)", ""));
    let (code, out, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), format!("{file}: ok (2 steps, 0 with a key)"));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

const PLAIN: &str = "# Demo\r\n\r\nStatus: draft\r\n\r\n## Steps\r\n\r\n### Step 1: a [x]\r\n\r\ntext\r\n\r\n### Step 2 (TRK-9): b [x]\r\n";
const LISTED: &str = r#"{"projects":[{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK"}],"next":""}"#;
const GOT: &str = r#"{"document":{"slug":"demo","version":4}}"#;
const SYNCED: &str = r#"{"version":5,"steps":[{"id":"1","key":"TRK-7"},{"id":"2","key":"TRK-9"}],"obsoleted":[],"kept":[]}"#;

#[test]
fn first_sync_writes_keys_into_headings_only() {
    let (base, seen) = stub(vec![(404, "not found"), (200, LISTED), (200, SYNCED)]);
    let dir = caller(&base);
    let file = plan_file(&dir, PLAIN);
    let (code, out, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("version 5, 1 keys written"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), PLAIN.replace("Step 1:", "Step 1 (TRK-7):"));
    seen.recv().unwrap();
    seen.recv().unwrap();
    let sync = seen.recv().unwrap();
    assert_eq!(sync.line, format!("POST /tracker/projects/{PROJECT_ID}/documents HTTP/1.1"));
    let body: Value = serde_json::from_str(&sync.body).unwrap();
    assert_eq!(body["expected_version"], 0);
    assert_eq!(body["status"], "draft");
    assert_eq!(body["steps"][0]["key"], "");
    assert_eq!(body["steps"][1]["key"], "TRK-9");
}

#[test]
fn a_resync_sends_the_keys_and_rewrites_nothing() {
    let (base, seen) = stub(vec![(200, GOT), (200, SYNCED)]);
    let dir = caller(&base);
    let keyed = PLAIN.replace("Step 1:", "Step 1 (TRK-7):");
    let file = plan_file(&dir, &keyed);
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), keyed);
    seen.recv().unwrap();
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["expected_version"], 4);
    assert_eq!(body["steps"][0]["key"], "TRK-7");
}

#[test]
fn a_parse_error_sends_nothing() {
    let (base, seen) = stub(vec![(200, GOT)]);
    let dir = caller(&base);
    let file = plan_file(&dir, "# T\n\n## Steps\n\n### Krok 1\n");
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_conflict_leaves_the_file_untouched() {
    let (base, _seen) = stub(vec![(200, GOT), (409, "expected_version: the document is at version 6")]);
    let dir = caller(&base);
    let file = plan_file(&dir, PLAIN);
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(err.contains("version 6"), "{err}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), PLAIN);
}
