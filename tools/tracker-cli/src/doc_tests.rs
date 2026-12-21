use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const FILE: &str = "2026-12-13-2100-demo-plan.md";
const KEYED: &str = "# Demo\n\n## Steps\n\n### Step 1 (TRK-7): a [x]\n\n### Step 2 (TRK-9): b [x]\n";
const DETAIL: &str = r#"{"document":{"slug":"demo"},"steps":[{"id":"1","key":"TRK-7","title":"1: a","state":"open"}],"commits":[],"more_commits":false}"#;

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
    assert!(err.contains(":5: "), "{err}");
    assert_eq!(
        run(&dir.env(), &["doc", "check", &format!("{file}.nope")]).0,
        crate::EXIT_USAGE
    );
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
    assert_eq!(
        err.trim(),
        format!("{file}:7: TRK-9 is not a step of document demo in TRK")
    );
    let seen_one = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        seen_one.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/get HTTP/1.1")
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen_one.body).unwrap(),
        json!({ "slug": "demo" })
    );
    let ok = plan_file(&dir, &KEYED.replace(" (TRK-9)", ""));
    let (code, out, err) = run(&dir.env(), &["--json", "doc", "check", &ok]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({ "file": ok, "slug": "demo", "steps": 2, "keyed": 1, "warnings": [] })
    );
}

#[test]
fn a_key_on_another_step_id_is_an_error() {
    let (base, _seen) = stub(vec![(200, DETAIL)]);
    let dir = caller(&base);
    let file = plan_file(
        &dir,
        &KEYED
            .replace("### Step 2 (TRK-9)", "### Step 2 (TRK-7)")
            .replace("### Step 1 (TRK-7)", "### Step 1"),
    );
    let (code, _, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert_eq!(
        err.trim(),
        format!("{file}:7: TRK-7 is on step 1 of document demo in TRK, not step 2")
    );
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

const PLAIN: &str = "# Demo\r\n\r\n## Steps\r\n\r\n### Step 1: a [x]\r\n\r\ntext\r\n\r\n### Step 2 (TRK-9): b [x]\r\n";
const TWO_NEW: &str = "# Demo\n\n## Steps\n\n### Step 1: a [x]\n\n### Step 2: b [x]\n";
const SYNCED: &str =
    r#"{"version":5,"steps":[{"id":"1","key":"TRK-7"},{"id":"2","key":"TRK-9"}],"obsoleted":[],"kept":[]}"#;
const SYNCED_TWO: &str =
    r#"{"version":1,"steps":[{"id":"1","key":"TRK-7"},{"id":"2","key":"TRK-8"}],"obsoleted":[],"kept":[]}"#;

#[test]
fn first_sync_writes_the_version_and_keys_into_the_file() {
    let (base, seen) = stub(vec![(200, SYNCED)]);
    let dir = caller(&base);
    let file = plan_file(&dir, PLAIN);
    let (code, out, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("version 5, 1 keys written"), "{out}");
    let expected = PLAIN
        .replace("Step 1:", "Step 1 (TRK-7):")
        .replace("# Demo\r\n", "# Demo\r\nVersion: 5\r\n");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
    assert!(!dir.path.join(format!(".{FILE}.sync")).exists());
    let sync = seen.recv().unwrap();
    assert_eq!(
        sync.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents HTTP/1.1")
    );
    let body: Value = serde_json::from_str(&sync.body).unwrap();
    assert_eq!(body["expected_version"], 0);
    assert_eq!(body["status"], "");
    assert_eq!(body["steps"][0]["key"], "");
    assert_eq!(body["steps"][1]["key"], "TRK-9");
    assert_eq!(body["steps"][0]["tags"], json!(["x"]));
    assert_eq!(body["sections"][0], json!({ "title": "Steps", "body": "" }));
}

#[test]
fn an_approved_plan_gets_its_own_refusal_not_the_behind_message() {
    let (base, _seen) = stub(vec![(409, planmarkdown::PLAN_APPROVED)]);
    let dir = caller(&base);
    let file = plan_file(&dir, PLAIN);
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(
        err.contains(planmarkdown::PLAN_APPROVED) && !err.contains("behind the server"),
        "{err}"
    );
}

#[test]
fn two_keyless_steps_both_get_their_keys() {
    let (base, _seen) = stub(vec![(200, SYNCED_TWO)]);
    let dir = caller(&base);
    let file = plan_file(&dir, TWO_NEW);
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    let expected = "# Demo\nVersion: 1\n\n## Steps\n\n### Step 1 (TRK-7): a [x]\n\n### Step 2 (TRK-8): b [x]\n";
    assert_eq!(std::fs::read_to_string(&file).unwrap(), expected);
}

#[test]
fn a_legacy_status_line_warns_sends_no_status_and_resyncs_in_place() {
    let (base, seen) = stub(vec![
        (200, r#"{"document":{},"steps":[{"id":"2","key":"TRK-9"}]}"#),
        (200, SYNCED),
        (
            200,
            r#"{"version":6,"steps":[{"id":"1","key":"TRK-7"},{"id":"2","key":"TRK-9"}],"obsoleted":[],"kept":[]}"#,
        ),
    ]);
    let dir = caller(&base);
    let legacy = PLAIN.replace("# Demo\r\n\r\n", "# Demo\r\n\r\nStatus: draft\r\nVersion: 4\r\n\r\n");
    let file = plan_file(&dir, &legacy);
    let (code, out, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("warning: ") && out.contains("tracker doc status"), "{out}");
    seen.recv().unwrap();
    let (code, out, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("warning: "), "{out}");
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(
        (body["status"].as_str(), body["expected_version"].as_i64()),
        (Some(""), Some(4))
    );
    let rewritten = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        rewritten,
        legacy
            .replace("Step 1:", "Step 1 (TRK-7):")
            .replace("Version: 4", "Version: 5")
    );
    // The rewritten file is accepted by a re-sync at its own version.
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["expected_version"], 5);
}

#[test]
fn a_resync_of_a_file_rewritten_under_the_title_is_accepted() {
    let (base, seen) = stub(vec![(200, SYNCED_TWO), (200, SYNCED_TWO)]);
    let dir = caller(&base);
    let file = plan_file(&dir, TWO_NEW);
    assert_eq!(run(&dir.env(), &["doc", "sync", &file]).0, 0);
    assert_eq!(seen.recv().unwrap().line.contains("documents"), true);
    assert_eq!(run(&dir.env(), &["doc", "sync", &file]).0, 0);
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["expected_version"], 1);
}

#[test]
fn a_resync_sends_the_files_version_and_rewrites_only_the_version_line() {
    let (base, seen) = stub(vec![(200, SYNCED)]);
    let dir = caller(&base);
    let keyed = PLAIN
        .replace("Step 1:", "Step 1 (TRK-7):")
        .replace("# Demo\r\n", "# Demo\r\nVersion: 4\r\n");
    let file = plan_file(&dir, &keyed);
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        keyed.replace("Version: 4", "Version: 5")
    );
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["expected_version"], 4);
    assert_eq!(body["steps"][0]["key"], "TRK-7");
}

#[test]
fn the_expected_version_flag_overrides_the_file() {
    let (base, seen) = stub(vec![(200, SYNCED)]);
    let dir = caller(&base);
    let file = plan_file(&dir, &PLAIN.replace("# Demo\r\n", "# Demo\r\nVersion: 4\r\n"));
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file, "--expected-version", "2"]);
    assert_eq!(code, 0, "{err}");
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["expected_version"], 2);
}

#[test]
fn a_parse_error_sends_nothing() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let file = plan_file(&dir, "# T\n\n## Steps\n\n### Krok 1\n");
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_stale_version_gets_the_conflict_and_the_file_is_untouched() {
    let (base, seen) = stub(vec![(409, "expected_version: the document is at version 6")]);
    let dir = caller(&base);
    let stale = PLAIN.replace("# Demo\r\n", "# Demo\r\nVersion: 3\r\n");
    let file = plan_file(&dir, &stale);
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(
        err.contains("behind the server") && err.contains("version 3") && err.contains("re-pull"),
        "{err}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), stale);
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["expected_version"], 3);
}

#[test]
fn insert_keys_refuses_a_heading_that_moved() {
    let text = "# Demo\n\n## Steps\n\n### Step 1: a [x]\n";
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    let file = plan_file(&dir, text);
    let plan = crate::doc::load(&file).unwrap();
    let changed = text.replace("### Step 1: a", "### Step 1 a");
    let err = super::insert_keys(
        &changed,
        &plan,
        &[(&plan.markdown.spans.steps[0], &plan.markdown.plan.steps[0], "TRK-7")],
        1,
    )
    .unwrap_err();
    assert!(err.contains("line 5 is no longer the heading of step 1"), "{err}");
}

#[test]
fn a_failed_rewrite_names_the_version_and_every_key() {
    let (base, _seen) = stub(vec![(200, SYNCED_TWO)]);
    let dir = caller(&base);
    let file = plan_file(&dir, TWO_NEW);
    // A directory where the temp file goes makes the write fail after the sync went through.
    std::fs::create_dir(dir.path.join(format!(".{FILE}.sync"))).unwrap();
    let (code, _, err) = run(&dir.env(), &["doc", "sync", &file]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(
        err.contains("synced demo in TRK at version 1, but the file was not rewritten"),
        "{err}"
    );
    assert!(err.contains("1 -> TRK-7") && err.contains("2 -> TRK-8"), "{err}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), TWO_NEW);
}

#[test]
fn sync_sends_the_priority_and_area_lines_and_empty_when_absent() {
    let (base, seen) = stub(vec![(200, SYNCED_TWO), (200, SYNCED_TWO)]);
    let dir = caller(&base);
    let with = TWO_NEW.replace("# Demo\n", "# Demo\n\nPriority: next\nArea: tracker\n");
    let file = plan_file(&dir, &with);
    assert_eq!(run(&dir.env(), &["doc", "sync", &file]).0, 0);
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!((&body["priority"], &body["area"]), (&json!("next"), &json!("tracker")));
    let file = plan_file(&dir, TWO_NEW);
    assert_eq!(run(&dir.env(), &["doc", "sync", &file]).0, 0);
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!((&body["priority"], &body["area"]), (&json!(""), &json!("")));
}

#[test]
fn check_refuses_a_duplicate_area_line_before_any_call() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let file = plan_file(&dir, &TWO_NEW.replace("# Demo\n", "# Demo\nArea: a\nArea: b\n"));
    let (code, _, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    assert!(err.contains("a second `Area:` line"), "{err}");
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn check_and_sync_name_where_the_file_leaves_the_server_format_before_any_call() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let file = plan_file(
        &dir,
        "# Demo\nVersion: 1\nPriority: next\n\n## Steps\n\n### Step 1: a [x]\n",
    );
    for verb in ["check", "sync"] {
        let (code, _, err) = run(&dir.env(), &["doc", verb, &file]);
        assert_eq!(code, crate::EXIT_USAGE, "{verb}: {err}");
        let wanted = format!("{file}: not in the server's plan format, after `# Demo`: the file has `Priority: next`, the server's format has a blank line");
        assert!(err.contains(&wanted), "{verb}: {err}");
    }
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}
