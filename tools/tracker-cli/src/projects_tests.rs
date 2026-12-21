use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const REPO: &str = "0123456789abcdef0123456789abcdef";
const LINKED: &str = r#"{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","description":"","public":false,"actions":["read","write"],"repository":"0123456789abcdef0123456789abcdef"}"#;
const UNLINKED: &str = r#"{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","description":"","public":true,"actions":["read"],"repository":""}"#;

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

fn body(seen: &crate::test_support::Seen) -> Value {
    serde_json::from_str(&seen.body).unwrap()
}

#[test]
fn show_prints_the_link() {
    let (base, seen) = stub(vec![(200, LINKED)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["project", "show"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(REPO) && out.contains("private"), "{out}");
    let seen = seen.recv().unwrap();
    assert_eq!(seen.line, format!("POST /tracker/projects/{PROJECT_ID}/get HTTP/1.1"));
}

#[test]
fn repository_links_against_the_shown_link() {
    let (base, seen) = stub(vec![(200, UNLINKED), (204, "")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["project", "repository", REPO]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains(REPO), "{out}");
    assert_eq!(
        seen.recv().unwrap().line,
        format!("POST /tracker/projects/{PROJECT_ID}/get HTTP/1.1")
    );
    let set = seen.recv().unwrap();
    assert_eq!(
        set.line,
        format!("POST /tracker/projects/{PROJECT_ID}/repository HTTP/1.1")
    );
    assert_eq!(body(&set), json!({ "repository": REPO, "shown_repository": "" }));
}

#[test]
fn dash_unlinks_and_a_conflict_is_reported() {
    let (base, seen) = stub(vec![(200, LINKED), (204, ""), (200, LINKED), (409, "stale")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["project", "repository", "-"]);
    assert_eq!(code, 0, "{err}");
    seen.recv().unwrap();
    assert_eq!(
        body(&seen.recv().unwrap()),
        json!({ "repository": "", "shown_repository": REPO })
    );
    let (code, _, err) = run(&dir.env(), &["project", "repository", "-"]);
    assert_eq!(code, 1);
    assert!(err.contains("stale"), "{err}");
}

#[test]
fn repository_needs_one_word() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    assert_eq!(run(&dir.env(), &["project", "repository"]).0, 2);
}

const LISTED: &str = r#"{"projects":[{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK"}],"next":""}"#;

#[test]
fn set_project_gives_an_existing_profile_a_default() {
    let (base, seen) = stub(vec![(200, LISTED), (200, LINKED)]);
    let dir = caller(&base);
    let store = dir.store();
    store.save_profile("me", &profile(&base)).unwrap();
    let (code, _, err) = run(&dir.env(), &["project", "show"]);
    assert_eq!(code, 2);
    assert!(err.contains("tracker --profile me profile set-project <key>"), "{err}");

    let (code, out, err) = run(&dir.env(), &["profile", "set-project", "TRK"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("TRK"), "{out}");
    let saved = store.profile("me").unwrap().unwrap();
    assert_eq!(saved.project.as_deref(), Some("TRK"));
    assert_eq!(saved.projects["TRK"], PROJECT_ID);
    assert_eq!(saved.api_key, profile(&base).api_key);

    let (code, out, _) = run(&dir.env(), &["profile", "list"]);
    assert_eq!(code, 0);
    assert!(out.contains("logged in  TRK"), "{out}");
    let (code, _, err) = run(&dir.env(), &["project", "show"]);
    assert_eq!(code, 0, "{err}");
    seen.recv().unwrap();
    let shown = seen.recv().unwrap();
    assert_eq!(shown.line, format!("POST /tracker/projects/{PROJECT_ID}/get HTTP/1.1"));
}

#[test]
fn set_project_refuses_an_unreadable_key_and_dash_clears() {
    let (base, _seen) = stub(vec![(200, LISTED)]);
    let dir = caller(&base);
    let default = || dir.store().profile("me").unwrap().unwrap().project;
    let (code, _, err) = run(&dir.env(), &["profile", "set-project", "TYPO"]);
    assert_eq!(code, 1);
    assert!(err.contains("TYPO"), "{err}");
    assert_eq!(default().as_deref(), Some("TRK"));
    assert_eq!(run(&dir.env(), &["profile", "set-project"]).0, 2);

    let (code, _, err) = run(&dir.env(), &["profile", "set-project", "-"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(default(), None);
}
