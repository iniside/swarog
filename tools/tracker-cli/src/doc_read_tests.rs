use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const DETAIL: &str = r#"{"document":{"slug":"demo","status":"draft","version":3,"title":"Demo"},"steps":[{"id":"1","key":"TRK-7","title":"1: a","state":"open","claimed_for":"ann#0001"},{"id":"2","key":"TRK-8","title":"2: b","state":"done","claimed_for":null}],"commits":[{"signature":"abcdef0123456789","seen_at":"t1","model":"m","kind":"feat","task_key":"TRK-7","subject":"did it"}],"more_commits":true}"#;
const LIST: &str = r#"{"documents":[{"slug":"demo","doc_type":"plan","status":"draft","title":"Demo","version":3,"updated_at":"t2"}],"next":"c2"}"#;
const REVISIONS: &str = r#"{"revisions":[{"version":3,"title":"Demo","body":"b","author":"u1","on_behalf_of":"","model":"m","at":"t3"}],"next":""}"#;
const DECISION: &str = r#"{"id":"d1","item":"","document":"demo","what":"go"}"#;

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

#[test]
fn show_renders_steps_claims_and_commits() {
    let (base, seen) = stub(vec![(200, DETAIL)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["doc", "show", "demo"]);
    assert_eq!(code, 0, "{err}");
    let seen = seen.recv().unwrap();
    assert_eq!(
        seen.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/get HTTP/1.1")
    );
    assert_eq!(
        out.trim_end(),
        "demo  draft  v3  Demo\n  1  TRK-7  open  1: a  claimed for ann#0001\n  2  TRK-8  done  2: b\ncommits:\n  abcdef012345  t1  m  feat  TRK-7  did it\n  more: tracker commits --plan demo"
    );
}

#[test]
fn list_pages_with_a_more_line() {
    let (base, seen) = stub(vec![(200, LIST)]);
    let dir = caller(&base);
    let (code, out, err) = run(
        &dir.env(),
        &["doc", "list", "--type", "plan", "--query", "de mo", "--limit", "5"],
    );
    assert_eq!(code, 0, "{err}");
    let seen = seen.recv().unwrap();
    assert_eq!(
        seen.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/list HTTP/1.1")
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen.body).unwrap(),
        json!({ "doc_type": "plan", "query": "de mo", "cursor": "", "limit": 5 })
    );
    assert_eq!(
        out.trim_end(),
        "demo  plan  draft  v3  t2  Demo\nmore: tracker doc list --type plan --query 'de mo' --limit 5 --cursor c2"
    );
}

#[test]
fn history_and_decide_call_their_routes() {
    let (base, seen) = stub(vec![(200, REVISIONS), (200, DECISION)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["doc", "history", "demo"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "v3  t3  u1  m  Demo");
    assert_eq!(
        seen.recv().unwrap().line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/revisions HTTP/1.1")
    );
    let (code, out, err) = run(&dir.env(), &["doc", "decide", "demo", "--what", "go", "--quote", "q"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "recorded a decision on document demo: go");
    let seen = seen.recv().unwrap();
    assert_eq!(
        seen.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/decision HTTP/1.1")
    );
    assert_eq!(serde_json::from_str::<Value>(&seen.body).unwrap()["slug"], "demo");
}

#[test]
fn status_sends_slug_status_and_from_and_reads_the_current_one_without_it() {
    let (base, seen) = stub(vec![
        (200, "{}"),
        (200, r#"{"document":{"slug":"demo","status":"draft"}}"#),
        (200, "{}"),
    ]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["doc", "status", "demo", "in progress", "--from", "draft"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "document demo: draft -> in progress");
    let seen_one = seen.recv().unwrap();
    assert_eq!(
        seen_one.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/status HTTP/1.1")
    );
    let body: Value = serde_json::from_str(&seen_one.body).unwrap();
    assert_eq!(
        (
            body["slug"].as_str(),
            body["from_status"].as_str(),
            body["status"].as_str()
        ),
        (Some("demo"), Some("draft"), Some("in progress"))
    );
    let (code, _, err) = run(&dir.env(), &["doc", "status", "demo", "done"]);
    assert_eq!(code, 0, "{err}");
    assert!(seen.recv().unwrap().line.ends_with("/documents/get HTTP/1.1"));
    let body: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(body["from_status"], "draft");
    assert_eq!(
        run(&dir.env(), &["doc", "status", "demo", "finished"]).0,
        crate::EXIT_USAGE
    );
}

#[test]
fn status_shows_the_conflict_naming_the_stored_status() {
    let (base, seen) = stub(vec![(409, "tracker: document status is in progress, not draft")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["doc", "status", "demo", "done", "--from", "draft"]);
    assert_eq!(code, crate::EXIT_FAILED, "{err}");
    assert!(err.contains("document status is in progress, not draft"), "{err}");
    assert!(seen.recv().unwrap().line.ends_with("/documents/status HTTP/1.1"));
}

#[test]
fn show_prints_the_last_status_change() {
    let detail = r#"{"document":{"slug":"demo","status":"done","version":3,"title":"Demo","status_change":{"from_status":"draft","status":"done","changed_by":"ann","on_behalf_of":"","model":"m","changed_at":"t9"}},"steps":[],"commits":[],"more_commits":false}"#;
    let (base, _seen) = stub(vec![(200, detail)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["doc", "show", "demo"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("status changed draft -> done at t9 by ann"), "{out}");
}

#[test]
fn decisions_name_the_document_when_there_is_no_item() {
    let page = r#"{"decisions":[{"decided_at":"t","item":"","document":"demo","decided_by":"ann","what":"go"},{"decided_at":"t","item":"TRK-1","document":"","decided_by":"ann","what":"no"}],"next":""}"#;
    let (base, _seen) = stub(vec![(200, page)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["decisions"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "t  demo  ann: go\nt  TRK-1  ann: no");
}
