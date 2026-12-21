use std::time::Duration;

use serde_json::{json, Value};

use super::{resolve, Resolved, Row};
use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::http::Session;
use crate::test_support::{profile, run, stub, TempDir};
use crate::{Ctx, Fail};

const WAIT: Duration = Duration::from_secs(5);
const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const FIRST: &str = "7a7a7a7a-0000-4000-8000-000000000001";
const SECOND: &str = "7a7a7a7a-0000-4000-8000-000000000002";
const LIST: &str = r#"{"milestones":[{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch","state":"open","due_date":"2027-01-31","version":3},"done":4,"total":9,"not_done":[{"state":"open","count":3},{"state":"in_progress","count":2}],"top":[]},{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000002","title":"Alpha","state":"closed","due_date":"","version":7},"done":5,"total":5,"not_done":[],"top":[]}],"unassigned_open":6}"#;
const WRITTEN: &str = r#"{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch","state":"closed","description":"","due_date":"","version":4}"#;
const EMPTY: &str = r#"{"milestones":[],"unassigned_open":0}"#;
const DETAIL: &str = r#"{"row":{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch","state":"open","description":"Ship the beta","due_date":"2027-01-31","version":3},"done":4,"total":9,"not_done":[{"state":"open","count":3}],"top":[{"key":"TRK-7","title":"Fix it","state":"open","priority":"high"},{"key":"TRK-9","title":"Polish","state":"open","priority":""}]},"plans":[{"slug":"beta-plan","title":"Beta","status":"in progress","done_steps":2,"total_steps":5,"addressed":["TRK-7","TRK-9"]}],"activity":[{"item":"TRK-7","actor":"Agent#1","on_behalf_of":"Boss#0001","model":"opus","at":"2026-12-20T08:00:00Z","changes":{"state":["open","done"]}},{"item":"","actor":"Boss#0001","on_behalf_of":"","model":"","at":"2026-12-19T08:00:00Z","changes":{"due_date":["","2027-01-31"]}}]}"#;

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

fn resolved(dir: &TempDir, given: &str) -> Result<Resolved, Fail> {
    let env = dir.env();
    let ctx = Ctx {
        env: &env,
        json: false,
        profile: None,
        session: None,
        config_dir: None,
    };
    let session = Session::open(&ctx)?;
    resolve(&session, "TRK", given)
}

#[test]
fn list_prints_the_roadmap_then_the_unassigned_count() {
    let (base, seen) = stub(vec![(200, LIST)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["milestone", "list"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.trim_end(),
        "Beta Launch  open  due 2027-01-31  4/9 done  (3 open, 2 in_progress)\n\
         Alpha  closed  due -  5/5 done\n\
         unassigned open: 6"
    );
    let request = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(
        request.line,
        format!("POST /tracker/projects/{PROJECT_ID}/milestones/list HTTP/1.1")
    );
    assert_eq!(serde_json::from_str::<Value>(&request.body).unwrap(), json!({}));
}

#[test]
fn list_of_an_empty_roadmap_says_so_and_json_prints_the_answer() {
    let (base, _seen) = stub(vec![(200, EMPTY), (200, EMPTY)]);
    let dir = caller(&base);
    let (code, out, _) = run(&dir.env(), &["milestone", "list"]);
    assert_eq!(code, 0);
    assert_eq!(out.trim_end(), "no milestones in TRK\nunassigned open: 0");
    let (code, out, _) = run(&dir.env(), &["--json", "milestone", "list"]);
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["unassigned_open"],
        json!(0)
    );
}

#[test]
fn show_resolves_the_title_and_prints_the_detail() {
    let (base, seen) = stub(vec![(200, LIST), (200, DETAIL)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["milestone", "show", "beta LAUNCH"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.trim_end(),
        "Beta Launch  open  due 2027-01-31  4/9 done  (3 open)\n\
         \n\
         Ship the beta\n\
         \n\
         top items:\n\
         \x20 TRK-7  open  high  Fix it\n\
         \x20 TRK-9  open  -  Polish\n\
         \n\
         plans:\n\
         \x20 beta-plan  in progress  2/5 steps  addresses TRK-7, TRK-9\n\
         \n\
         activity:\n\
         \x20 2026-12-20T08:00:00Z  Agent#1 for Boss#0001 (opus)  TRK-7  state: open -> done\n\
         \x20 2026-12-19T08:00:00Z  Boss#0001  milestone  due_date: - -> 2027-01-31"
    );
    seen.recv_timeout(WAIT).unwrap();
    let get = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(
        get.line,
        format!("POST /tracker/projects/{PROJECT_ID}/milestones/get HTTP/1.1")
    );
    assert_eq!(
        serde_json::from_str::<Value>(&get.body).unwrap(),
        json!({ "milestone": FIRST })
    );
}

#[test]
fn a_uuid_is_passed_through_without_a_list_call() {
    let (base, seen) = stub(vec![(200, DETAIL)]);
    let dir = caller(&base);
    let upper = FIRST.to_uppercase();
    let (code, _, err) = run(&dir.env(), &["milestone", "show", &upper]);
    assert_eq!(code, 0, "{err}");
    let get = seen.recv_timeout(WAIT).unwrap();
    assert!(get.line.contains("/milestones/get"), "{}", get.line);
    assert_eq!(
        serde_json::from_str::<Value>(&get.body).unwrap(),
        json!({ "milestone": FIRST })
    );
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_title_resolves_ignoring_case_to_the_full_row_closed_milestones_included() {
    let (base, _seen) = stub(vec![(200, LIST), (200, LIST)]);
    let dir = caller(&base);
    assert_eq!(
        resolved(&dir, "bETA launch").unwrap(),
        Resolved {
            id: FIRST.into(),
            row: Some(Row {
                title: "Beta Launch".into(),
                state: "open".into(),
                version: 3
            })
        }
    );
    assert_eq!(
        resolved(&dir, "ALPHA").unwrap(),
        Resolved {
            id: SECOND.into(),
            row: Some(Row {
                title: "Alpha".into(),
                state: "closed".into(),
                version: 7
            })
        }
    );
}

#[test]
fn an_unknown_title_is_a_usage_error_listing_the_titles() {
    let (base, _seen) = stub(vec![(200, LIST), (200, EMPTY)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["milestone", "show", "Gamma"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(
        err.contains("no milestone `Gamma` in TRK") && err.contains("Beta Launch, Alpha"),
        "{err}"
    );
    let (code, _, err) = run(&dir.env(), &["milestone", "show", "Gamma"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("the milestones are: none"), "{err}");
}

fn sent(seen: &std::sync::mpsc::Receiver<crate::test_support::Seen>) -> (String, Value) {
    let request = seen.recv_timeout(WAIT).unwrap();
    (request.line, serde_json::from_str(&request.body).unwrap())
}

fn path(suffix: &str) -> String {
    format!("POST /tracker/projects/{PROJECT_ID}/milestones{suffix} HTTP/1.1")
}

#[test]
fn current_takes_the_version_from_the_resolvers_list_answer_and_reads_nothing_else() {
    let (base, seen) = stub(vec![(200, LIST), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["milestone", "close", "beta launch", "--current"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "Beta Launch is now closed  (version 4)");
    assert_eq!(sent(&seen).0, path("/list"));
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/state"));
    assert_eq!(
        body,
        json!({ "milestone": FIRST, "expected_version": 3, "state": "closed", "on_behalf_of": "", "model": "" })
    );
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn expected_version_sends_the_given_one_not_the_listed_one() {
    let (base, seen) = stub(vec![(200, LIST), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "reopen",
            "Beta Launch",
            "--expected-version",
            "9",
            "--model",
            "opus",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(sent(&seen).0, path("/list"));
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/state"));
    assert_eq!(
        body,
        json!({ "milestone": FIRST, "expected_version": 9, "state": "open", "on_behalf_of": "", "model": "opus" })
    );
}

#[test]
fn a_uuid_with_current_lists_once_and_looks_the_id_up_in_that_answer() {
    let (base, seen) = stub(vec![(200, LIST), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["milestone", "close", SECOND, "--current"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(sent(&seen).0, path("/list"));
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/state"));
    assert_eq!(body["milestone"], json!(SECOND));
    assert_eq!(body["expected_version"], json!(7));
}

#[test]
fn a_uuid_with_expected_version_makes_no_list_call() {
    let (base, seen) = stub(vec![(200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["milestone", "close", FIRST, "--expected-version", "3"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(sent(&seen).0, path("/state"));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_uuid_the_list_lacks_is_a_usage_error_under_current() {
    let (base, seen) = stub(vec![(200, LIST)]);
    let dir = caller(&base);
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "close",
            "7a7a7a7a-0000-4000-8000-0000000000ff",
            "--current",
        ],
    );
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(
        err.contains("no milestone 7a7a7a7a-0000-4000-8000-0000000000ff in TRK"),
        "{err}"
    );
    assert_eq!(sent(&seen).0, path("/list"));
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn a_write_needs_exactly_one_of_expected_version_and_current() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["milestone", "close", FIRST]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("exactly one of --expected-version"), "{err}");
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn edit_sends_only_the_given_fields_and_maps_clear_due_to_due_date() {
    let (base, seen) = stub(vec![(200, WRITTEN), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(
        &dir.env(),
        &[
            "milestone",
            "edit",
            FIRST,
            "--expected-version",
            "3",
            "--title",
            "Beta 2",
            "--clear",
            "due",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "edited Beta Launch  (version 4)");
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/edit"));
    assert_eq!(
        body,
        json!({
            "milestone": FIRST, "expected_version": 3, "title": "Beta 2", "description": "", "due_date": "",
            "roadmap": null, "clear": ["due_date"], "on_behalf_of": "", "model": ""
        })
    );
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "edit",
            FIRST,
            "--expected-version",
            "3",
            "--due",
            "2027-02-01",
            "--body",
            "Ship it",
            "--clear",
            "description",
        ],
    );
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "edit",
            FIRST,
            "--expected-version",
            "3",
            "--due",
            "2027-02-01",
            "--body",
            "Ship it",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let (_, body) = sent(&seen);
    assert_eq!(
        body,
        json!({
            "milestone": FIRST, "expected_version": 3, "title": "", "description": "Ship it",
            "due_date": "2027-02-01", "roadmap": null, "clear": [], "on_behalf_of": "", "model": ""
        })
    );
}

#[test]
fn edit_with_nothing_to_change_or_a_bad_clear_is_refused_without_a_call() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["milestone", "edit", FIRST, "--current"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("nothing to change"), "{err}");
    let (code, _, err) = run(
        &dir.env(),
        &["milestone", "edit", FIRST, "--current", "--clear", "title"],
    );
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("expected description, due or roadmap"), "{err}");
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}

#[test]
fn create_sends_empty_due_and_description_when_not_given() {
    let (base, seen) = stub(vec![(201, WRITTEN), (201, WRITTEN)]);
    let dir = caller(&base);
    let (code, out, err) = run(
        &dir.env(),
        &["milestone", "create", "Beta Launch", "--on-behalf-of", "Boss#0001"],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), format!("created Beta Launch  {FIRST}"));
    let (line, body) = sent(&seen);
    assert_eq!(line, path(""));
    assert_eq!(
        body,
        json!({
            "title": "Beta Launch", "description": "", "due_date": "", "roadmap": null, "on_behalf_of": "Boss#0001",
            "model": ""
        })
    );
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "create",
            "Beta Launch",
            "--due",
            "2027-01-31",
            "--body",
            "Ship the beta",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let (_, body) = sent(&seen);
    assert_eq!(
        (&body["description"], &body["due_date"]),
        (&json!("Ship the beta"), &json!("2027-01-31"))
    );
}

#[test]
fn delete_prints_the_title_after_the_204() {
    let (base, seen) = stub(vec![(200, LIST), (204, "")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["milestone", "delete", "alpha", "--current"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim_end(), "deleted Alpha");
    assert_eq!(sent(&seen).0, path("/list"));
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/delete"));
    assert_eq!(
        body,
        json!({ "milestone": SECOND, "expected_version": 7, "on_behalf_of": "", "model": "" })
    );
}

const ROADMAP: &str = "8c8c8c8c-0000-4000-8000-000000000001";
const ROADMAPS: &str = r#"{"roadmaps":[{"roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform","state":"open","version":2},"open":1,"closed":0,"done":0,"total":0,"next_due":null}],"no_roadmap":[],"unassigned_open":0}"#;
const ON_ROADMAP: &str = r#"{"milestones":[{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch","state":"open","due_date":"","roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform"},"version":3},"done":1,"total":2,"not_done":[{"state":"open","count":1}],"top":[]}],"unassigned_open":0}"#;

fn roadmaps_path(suffix: &str) -> String {
    format!("POST /tracker/projects/{PROJECT_ID}/roadmaps{suffix} HTTP/1.1")
}

#[test]
fn list_and_show_print_the_roadmap_and_its_history_by_name() {
    let detail = r#"{"row":{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch","state":"open","description":"","due_date":"","roadmap":{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform"},"version":3},"done":1,"total":2,"not_done":[],"top":[]},"plans":[],"activity":[{"item":"","actor":"Boss#0001","on_behalf_of":"","model":"","at":"2026-12-21T08:00:00Z","changes":{"roadmap":[{"id":"8c8c8c8c-0000-4000-8000-000000000002","name":"Old"},{"id":"8c8c8c8c-0000-4000-8000-000000000001","name":"Platform"}]}}]}"#;
    let (base, _seen) = stub(vec![(200, ON_ROADMAP), (200, detail)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["milestone", "list"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.lines().next().unwrap(),
        "Beta Launch  open  due -  1/2 done  (1 open)  roadmap Platform"
    );
    let (code, out, err) = run(&dir.env(), &["milestone", "show", FIRST]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.starts_with("Beta Launch  open  due -  1/2 done  roadmap Platform\n"),
        "{out}"
    );
    assert!(out.contains("roadmap: Old -> Platform"), "{out}");
}

#[test]
fn create_and_edit_send_the_roadmap_named_by_name_or_id() {
    let (base, seen) = stub(vec![(200, ROADMAPS), (201, WRITTEN), (200, ROADMAPS), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["milestone", "create", "Beta", "--roadmap", "pLATFORM"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(sent(&seen).0, roadmaps_path("/list"));
    let (line, body) = sent(&seen);
    assert_eq!((line, &body["roadmap"]), (path(""), &json!(ROADMAP)));
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "edit",
            FIRST,
            "--expected-version",
            "3",
            "--roadmap",
            "Platform",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(sent(&seen).0, roadmaps_path("/list"));
    let (line, body) = sent(&seen);
    assert_eq!(line, path("/edit"));
    assert_eq!(
        (&body["roadmap"], &body["clear"], &body["expected_version"]),
        (&json!(ROADMAP), &json!([]), &json!(3))
    );
}

#[test]
fn clear_roadmap_is_sent_as_the_roadmap_field_and_never_with_a_new_one() {
    let (base, seen) = stub(vec![(200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "edit",
            FIRST,
            "--expected-version",
            "3",
            "--roadmap",
            ROADMAP,
            "--clear",
            "roadmap",
        ],
    );
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    let (code, _, err) = run(
        &dir.env(),
        &[
            "milestone",
            "edit",
            FIRST,
            "--expected-version",
            "3",
            "--clear",
            "roadmap",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let (_, body) = sent(&seen);
    assert_eq!((&body["roadmap"], &body["clear"]), (&Value::Null, &json!(["roadmap"])));
}

#[test]
fn an_unknown_roadmap_name_is_refused_before_any_write() {
    let (base, seen) = stub(vec![(200, ROADMAPS), (200, ROADMAPS)]);
    let dir = caller(&base);
    for argv in [
        &["milestone", "create", "Beta", "--roadmap", "Mobile"][..],
        &["milestone", "edit", FIRST, "--current", "--roadmap", "Mobile"][..],
    ] {
        let (code, _, err) = run(&dir.env(), argv);
        assert_eq!(code, crate::EXIT_USAGE, "{argv:?}: {err}");
        assert!(
            err.contains("no roadmap `Mobile` in TRK; the roadmaps are: Platform"),
            "{err}"
        );
        assert_eq!(sent(&seen).0, roadmaps_path("/list"), "{argv:?}");
    }
    assert!(seen.recv_timeout(Duration::from_millis(200)).is_err());
}
