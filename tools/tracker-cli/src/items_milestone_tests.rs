//! `tracker create --milestone`.

use super::items_tests::{caller, next, next_none, CREATED, MILESTONES, M_OPEN, PROJECT_ID};
use crate::test_support::{run, stub};

const CREATED_ON_BETA: &str = r#"{"created":{"key":"TRK-7","title":"Fix it","state":"open","version":1,"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta\nLaunch"}},"candidates":[]}"#;

fn create(milestone: &str) -> [&str; 6] {
    ["create", "Fix it", "--type", "bug", "--milestone", milestone]
}

#[test]
fn a_title_in_any_case_or_an_id_creates_the_item_on_the_milestone() {
    let upper = M_OPEN.to_uppercase();
    for given in ["beta LAUNCH", M_OPEN, upper.as_str()] {
        let (base, seen) = stub(vec![(200, MILESTONES), (200, CREATED_ON_BETA)]);
        let dir = caller(&base, None);
        let (code, out, err) = run(&dir.env(), &create(given));
        assert_eq!(
            (code, out.trim_end()),
            (0, r"created TRK-7  Fix it  [Beta\u{a}Launch]"),
            "{given}: {err}"
        );
        assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
        let (line, body) = next(&seen);
        assert_eq!(line, format!("POST /tracker/projects/{PROJECT_ID}/items HTTP/1.1"));
        assert_eq!(body["milestone"], M_OPEN, "{given}");
        next_none(&seen);
    }
}

#[test]
fn an_unknown_or_closed_milestone_is_a_usage_error_and_creates_nothing() {
    for (given, message) in [
        ("Gamma", "the milestones are: Beta Launch, Alpha"),
        ("7a7a7a7a-0000-4000-8000-000000000009", "no milestone 7a7a7a7a"),
        ("alpha", "milestone `alpha` is closed in TRK"),
        ("7a7a7a7a-0000-4000-8000-000000000002", "is closed in TRK"),
    ] {
        let (base, seen) = stub(vec![(200, MILESTONES), (200, CREATED)]);
        let dir = caller(&base, None);
        let (code, out, err) = run(&dir.env(), &create(given));
        assert_eq!((code, out.as_str()), (crate::EXIT_USAGE, ""), "{given}");
        assert!(err.contains(message), "{given}: {err}");
        assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
        next_none(&seen);
    }
}

#[test]
fn without_the_flag_no_milestone_is_looked_up_and_null_is_sent() {
    let (base, seen) = stub(vec![(200, CREATED)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["create", "Fix it", "--type", "bug"]);
    assert_eq!((code, out.trim_end()), (0, "created TRK-7  Fix it"), "{err}");
    let (line, body) = next(&seen);
    assert_eq!(line, format!("POST /tracker/projects/{PROJECT_ID}/items HTTP/1.1"));
    assert_eq!(body.get("milestone"), Some(&serde_json::Value::Null));
    next_none(&seen);
}

/// A server older than the field answers the item on no milestone.
#[test]
fn an_answer_without_the_milestone_fails_with_the_key_and_the_command_that_finishes() {
    let (base, _seen) = stub(vec![(200, MILESTONES), (200, CREATED)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &create("Beta Launch"));
    assert_eq!((code, out.as_str()), (crate::EXIT_FAILED, ""), "{err}");
    assert!(err.contains("created TRK-7"), "{err}");
    assert!(
        err.contains(&format!(
            "tracker --profile me set-fields TRK-7 --current --milestone {M_OPEN}"
        )),
        "{err}"
    );
}
