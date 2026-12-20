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
