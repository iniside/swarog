use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, Seen, TempDir};

const WAIT: Duration = Duration::from_secs(5);
const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const FIRST: &str = "8c8c8c8c-0000-4000-8000-000000000001";
const SECOND: &str = "8c8c8c8c-0000-4000-8000-000000000002";
const LIST: &str = r#"{"roadmaps":[{"roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform","state":"open","description":"","version":3},"open":2,"closed":1,"done":4,"total":9,"next_due":{"id":"m","title":"Beta","due_date":"2027-01-31"}},{"roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000002","name":"Old","state":"archived","description":"","version":7},"open":0,"closed":1,"done":0,"total":0,"next_due":null}],"no_roadmap":[{"milestone":{"id":"m2","title":"Loose","state":"open","due_date":"","roadmap":null,"version":1},"done":0,"total":1,"not_done":[],"top":[]}],"unassigned_open":6}"#;
const DETAIL: &str = r#"{"row":{"roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform","state":"open","description":"Core work","version":3},"open":1,"closed":0,"done":1,"total":2,"next_due":null},"milestones":[{"milestone":{"id":"m","title":"Beta","state":"open","due_date":"","roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform"},"version":1},"done":1,"total":2,"not_done":[],"top":[]}]}"#;
const WRITTEN: &str = r#"{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform","state":"archived","description":"","version":4}"#;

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

fn sent(seen: &Receiver<Seen>) -> (String, Value) {
    let request = seen.recv_timeout(WAIT).unwrap();
    (request.line, serde_json::from_str(&request.body).unwrap())
}

fn path(suffix: &str) -> String {
    format!("POST /tracker/projects/{PROJECT_ID}/roadmaps{suffix} HTTP/1.1")
}

fn silent(seen: &Receiver<Seen>) {
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn list_prints_the_roadmaps_then_the_milestones_on_none() {
    let (base, seen) = stub(vec![(200, LIST)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["roadmap", "list"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.trim_end(),
        "Platform  open  2 open, 1 closed  4/9 done  next due 2027-01-31 Beta\n\
         Old  archived  0 open, 1 closed  0/0 done  next due -\n\
         not on a roadmap:\n\
         \x20 Loose  open  due -  0/1 done"
    );
    assert_eq!(sent(&seen), (path("/list"), json!({})));
}

#[test]
fn show_resolves_the_name_and_prints_the_detail() {
    let (base, seen) = stub(vec![(200, LIST), (200, DETAIL)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["roadmap", "show", "pLATFORM"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.trim_end(),
        "Platform  open  1 open, 0 closed  1/2 done  next due -\n\
         \n\
         Core work\n\
         \n\
         milestones:\n\
         \x20 Beta  open  due -  1/2 done"
    );
    sent(&seen);
    assert_eq!(sent(&seen), (path("/get"), json!({ "roadmap": FIRST })));
}

#[test]
fn create_and_edit_send_only_what_was_given() {
    let (base, seen) = stub(vec![(201, WRITTEN), (200, LIST), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["roadmap", "create", "Platform", "--body", "Core work"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), format!("created Platform  {FIRST}"));
    assert_eq!(
        sent(&seen),
        (
            path(""),
            json!({ "name": "Platform", "description": "Core work", "on_behalf_of": "", "model": "" })
        )
    );
    let (code, out, err) = run(
        &dir.env(),
        &[
            "roadmap",
            "edit",
            "platform",
            "--current",
            "--name",
            "Core",
            "--clear",
            "description",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "edited Platform  (version 4)");
    assert_eq!(sent(&seen).0, path("/list"));
    assert_eq!(
        sent(&seen),
        (
            path("/edit"),
            json!({
                "roadmap": FIRST, "expected_version": 3, "name": "Core", "description": "",
                "clear": ["description"], "on_behalf_of": "", "model": ""
            })
        )
    );
}

#[test]
fn a_bad_edit_and_an_unknown_name_write_nothing() {
    let (base, seen) = stub(vec![(200, LIST)]);
    let dir = caller(&base);
    for argv in [
        &["roadmap", "edit", FIRST, "--current"][..],
        &["roadmap", "edit", FIRST, "--current", "--clear", "name"][..],
        &[
            "roadmap",
            "edit",
            FIRST,
            "--current",
            "--body",
            "x",
            "--clear",
            "description",
        ][..],
        &["roadmap", "archive", FIRST][..],
    ] {
        let (code, _, err) = run(&dir.env(), argv);
        assert_eq!(code, crate::EXIT_USAGE, "{argv:?}: {err}");
    }
    silent(&seen);
    let (code, _, err) = run(&dir.env(), &["roadmap", "delete", "Mobile", "--current"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(
        err.contains("no roadmap `Mobile` in TRK; the roadmaps are: Platform, Old"),
        "{err}"
    );
    assert_eq!(sent(&seen).0, path("/list"));
    silent(&seen);
}

#[test]
fn archive_and_reopen_send_the_state_and_the_expected_version() {
    let (base, seen) = stub(vec![(200, LIST), (200, WRITTEN), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["roadmap", "archive", "Platform", "--current"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "Platform is now archived  (version 4)");
    sent(&seen);
    assert_eq!(
        sent(&seen),
        (
            path("/state"),
            json!({
                "roadmap": FIRST, "expected_version": 3, "state": "archived", "on_behalf_of": "", "model": ""
            })
        )
    );
    let (code, _, err) = run(&dir.env(), &["roadmap", "reopen", SECOND, "--expected-version", "9"]);
    assert_eq!(code, 0, "{err}");
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/state"));
    assert_eq!(
        (&body["roadmap"], &body["state"], &body["expected_version"]),
        (&json!(SECOND), &json!("open"), &json!(9))
    );
}

#[test]
fn delete_says_how_many_milestones_move_to_no_roadmap() {
    let (base, seen) = stub(vec![(200, LIST), (204, ""), (200, LIST), (204, "")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["roadmap", "delete", "platform", "--current"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "deleted Platform; 3 milestones moved to no roadmap");
    sent(&seen);
    assert_eq!(
        sent(&seen),
        (
            path("/delete"),
            json!({ "roadmap": FIRST, "expected_version": 3, "on_behalf_of": "", "model": "" })
        )
    );
    let (code, out, err) = run(&dir.env(), &["roadmap", "delete", SECOND, "--expected-version", "9"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "deleted Old; 1 milestone moved to no roadmap");
    sent(&seen);
    let (_, body) = sent(&seen);
    assert_eq!(body["expected_version"], json!(9));
}
