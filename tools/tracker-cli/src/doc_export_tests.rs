use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const FILE: &str = "2026-12-16-1125-demo-plan.md";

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

/// The body the server composes: the shared renderer on a plan with a section and a keyed step.
fn body() -> String {
    use planmarkdown::{render, Plan, Section, Step};
    render(&Plan {
        title: "Demo".into(),
        priority: String::new(),
        area: String::new(),
        version: 3,
        sections: vec![Section {
            title: "Context".into(),
            body: "why".into(),
        }],
        steps: vec![Step {
            id: "1".into(),
            key: Some("TRK-7".into()),
            title: "a".into(),
            tags: vec!["core-implementer".into()],
            body: "text".into(),
        }],
    })
}

fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

#[test]
fn an_exported_plan_passes_doc_check_and_keeps_its_keys() {
    let detail = leak(
        json!({ "document": { "slug": "demo", "version": 3, "body": body() }, "steps": [{ "id": "1", "key": "TRK-7" }] }),
    );
    let (base, seen) = stub(vec![(200, detail), (200, detail)]);
    let dir = caller(&base);
    let file = dir.path.join(FILE).to_str().unwrap().to_string();
    let (code, out, err) = run(&dir.env(), &["doc", "export", "demo", "--out", &file]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("exported demo") && out.contains("version 3"), "{out}");
    let get = seen.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        get.line,
        format!("POST /tracker/projects/{PROJECT_ID}/documents/get HTTP/1.1")
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), body());
    assert!(
        !dir.path.join(format!(".{FILE}.export")).exists(),
        "the temp file is renamed away"
    );
    let (code, out, err) = run(&dir.env(), &["doc", "check", &file]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("1 steps, 1 with a key"), "{out}");
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("### Step 1 (TRK-7): a"),
        "the key stays in the heading"
    );
}

#[test]
fn a_failed_rename_leaves_no_temp_file() {
    let dir = TempDir::new();
    let target = dir.path.join("plan.md");
    std::fs::create_dir(&target).unwrap();
    assert!(
        super::write_atomic(&target, "export", "text").is_err(),
        "a directory cannot be replaced by a file"
    );
    assert!(
        !dir.path.join(".plan.md.export").exists(),
        "the temp file is removed after the failure"
    );
}

#[test]
fn export_needs_out_and_a_slug() {
    let (base, seen) = stub(vec![(200, "{}")]);
    let dir = caller(&base);
    assert_eq!(run(&dir.env(), &["doc", "export", "demo"]).0, crate::EXIT_USAGE);
    assert_eq!(
        run(&dir.env(), &["doc", "export", "--out", "x.md"]).0,
        crate::EXIT_USAGE
    );
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}
