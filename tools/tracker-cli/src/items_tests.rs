use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::claims::{ClaimFile, Held};
use crate::config::{write_json, Env, Settings};
use crate::test_support::{profile, run, stub, Seen, TempDir};

const WAIT: Duration = Duration::from_secs(5);
pub(super) const PROJECT_ID: &str = "0b0b0b0b-0000-4000-8000-000000000001";
const TOKEN_A: &str = "11111111-1111-4111-8111-111111111111";
const TOKEN_B: &str = "22222222-2222-4222-8222-222222222222";
const AREA: &str = "3c3c3c3c-0000-4000-8000-000000000009";
const AREAS: &str = r#"{"areas":[{"id":"3c3c3c3c-0000-4000-8000-000000000009","name":"tracker","archived":false},{"id":"4d4d4d4d-0000-4000-8000-000000000001","name":"old","archived":true},{"id":"5e5e5e5e-0000-4000-8000-000000000002","name":"portal","archived":false}]}"#;
pub(super) const CREATED: &str =
    r#"{"created":{"key":"TRK-7","title":"Fix it","state":"open","version":1},"candidates":[]}"#;
const DUPLICATES: &str =
    r#"{"created":null,"candidates":[{"key":"TRK-3","title":"Fix the thing","state":"open","score":0.81}]}"#;
const DETAIL: &str = r#"{"item":{"key":"TRK-7","title":"Fix it","body":"Details","state":"open","priority":"high","version":4,"owner":"Boss#0001"},"comments":[{"body":"first"}],"links":[],"more_comments":false,"more_links":false}"#;
const ITEM: &str = r#"{"key":"TRK-7","title":"Fix it","state":"in_progress","version":5}"#;
const PAGE: &str = r#"{"items":[{"key":"TRK-7","title":"Fix it","state":"open","priority":"high"}],"next":"c2"}"#;

/// A config root whose default profile `me` is logged in against `base` with project TRK cached.
pub(super) fn caller(base: &str, on_behalf_of: Option<&str>) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut stored = profile(base);
    stored.project = Some("TRK".into());
    stored.projects.insert("TRK".into(), PROJECT_ID.into());
    stored.on_behalf_of = on_behalf_of.map(str::to_string);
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

fn env(dir: &TempDir, vars: &[(&str, &str)]) -> Env {
    let root = dir.path.to_str().unwrap();
    let mut pairs = vec![("TRACKER_CONFIG_DIR", root)];
    pairs.extend_from_slice(vars);
    Env::from_pairs(&pairs)
}

fn hold(dir: &TempDir, session: &str, claims: &[(&str, &str)]) {
    let claims = claims
        .iter()
        .map(|(key, token)| Held {
            key: key.to_string(),
            token: token.to_string(),
            expires_at: auth::now_secs() + 600,
        })
        .collect();
    write_json(&dir.store().claim_path("me", session), &ClaimFile { claims }).unwrap();
}

pub(super) fn next(seen: &Receiver<Seen>) -> (String, Value) {
    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.header("authorization"), Some("Bearer access"));
    assert_eq!(seen.header("x-api-key"), Some("key-1"));
    (seen.line, serde_json::from_str(&seen.body).unwrap())
}

fn parsed(out: &str) -> Value {
    serde_json::from_str(out).unwrap_or_else(|err| panic!("not one JSON document ({err}): {out}"))
}

#[test]
fn create_sends_every_field_and_the_one_live_claims_token() {
    let (base, seen) = stub(vec![(200, CREATED)]);
    let dir = caller(&base, Some("Boss#0001"));
    hold(&dir, "s-1", &[("TRK-5", TOKEN_A)]);
    let env = env(&dir, &[("TRACKER_SESSION_ID", "s-1"), ("TRACKER_MODEL", "opus")]);
    let argv = [
        "create",
        "Fix it",
        "--type",
        "bug",
        "--priority",
        "high",
        "--flag",
        "a",
        "--flag",
        "b",
        "--area",
        AREA,
        "--owner",
        "Own#1",
        "--delegate",
        "Del#2",
        "--distinct-because",
        "other",
        "--body",
        "Details",
    ];
    let (code, out, err) = run(&env, &argv);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "created TRK-7  Fix it");
    let expected = json!({
        "title": "Fix it", "body": "Details", "item_type": "bug", "priority": "high", "flags": ["a", "b"], "area": AREA,
        "owner": "Own#1", "delegate": "Del#2", "on_behalf_of": "Boss#0001", "model": "opus", "distinct_because": "other",
        "claim_token": TOKEN_A, "milestone": null,
    });
    assert_eq!(
        next(&seen),
        (format!("POST /tracker/projects/{PROJECT_ID}/items HTTP/1.1"), expected)
    );
}

#[test]
fn create_without_one_live_claim_or_with_no_claim_sends_no_token() {
    let (base, seen) = stub(vec![(200, CREATED), (200, CREATED), (200, CREATED), (200, CREATED)]);
    let dir = caller(&base, None);
    // No session key.
    assert_eq!(run(&dir.env(), &["create", "T", "--type", "bug"]).0, 0);
    assert_eq!(next(&seen).1["claim_token"], "");
    next_none(&seen);
    // Several claims.
    hold(&dir, "s-1", &[("TRK-5", TOKEN_A), ("TRK-6", TOKEN_B)]);
    let several = env(&dir, &[("TRACKER_SESSION_ID", "s-1")]);
    assert_eq!(run(&several, &["create", "T", "--type", "bug"]).0, 0);
    assert_eq!(next(&seen).1["claim_token"], "");
    // --no-claim beats the one claim; --claim names one of several.
    assert_eq!(run(&several, &["create", "T", "--type", "bug", "--no-claim"]).0, 0);
    assert_eq!(next(&seen).1["claim_token"], "");
    assert_eq!(
        run(&several, &["create", "T", "--type", "bug", "--claim", "TRK-6"]).0,
        0
    );
    assert_eq!(next(&seen).1["claim_token"], TOKEN_B);
}

pub(super) fn next_none(seen: &Receiver<Seen>) {
    assert!(seen.try_recv().is_err());
}

#[test]
fn create_reads_the_body_from_a_file_and_flags_beat_env_and_profile() {
    let (base, seen) = stub(vec![(200, CREATED)]);
    let dir = caller(&base, Some("Profile#1"));
    let path = dir.path.join("body.md");
    std::fs::write(&path, "from file").unwrap();
    let env = env(
        &dir,
        &[("TRACKER_ON_BEHALF_OF", "Env#2"), ("TRACKER_MODEL", "env-model")],
    );
    let (code, _, err) = run(
        &env,
        &[
            "create",
            "T",
            "--type",
            "bug",
            "--body-file",
            path.to_str().unwrap(),
            "--on-behalf-of",
            "Flag#3",
            "--model",
            "m",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let (_, body) = next(&seen);
    assert_eq!(
        (
            body["body"].as_str(),
            body["on_behalf_of"].as_str(),
            body["model"].as_str()
        ),
        (Some("from file"), Some("Flag#3"), Some("m"))
    );
}

#[test]
fn env_on_behalf_of_beats_the_profile() {
    let (base, seen) = stub(vec![(200, CREATED)]);
    let dir = caller(&base, Some("Profile#1"));
    assert_eq!(
        run(
            &env(&dir, &[("TRACKER_ON_BEHALF_OF", "Env#2")]),
            &["create", "T", "--type", "bug"]
        )
        .0,
        0
    );
    assert_eq!(next(&seen).1["on_behalf_of"], "Env#2");
}

#[test]
fn create_duplicates_exit_three_with_the_candidates_in_text_and_json() {
    let (base, _seen) = stub(vec![(200, DUPLICATES), (200, DUPLICATES)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["create", "Fix", "--type", "bug"]);
    assert_eq!(code, crate::EXIT_DUPLICATES);
    assert_eq!(out, "");
    assert!(
        err.contains("TRK-3")
            && err.contains("Fix the thing")
            && err.contains("0.81")
            && err.contains("--distinct-because"),
        "{err}"
    );
    let (code, out, _) = run(&dir.env(), &["--json", "create", "Fix", "--type", "bug"]);
    assert_eq!(code, crate::EXIT_DUPLICATES);
    assert_eq!(parsed(&out), serde_json::from_str::<Value>(DUPLICATES).unwrap());
}

#[test]
fn create_needs_a_title_and_a_project() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base, None);
    assert_eq!(run(&dir.env(), &["create"]).0, crate::EXIT_USAGE);
    assert_eq!(
        run(
            &dir.env(),
            &["create", "T", "--type", "bug", "--body", "x", "--body-file", "y"]
        )
        .0,
        crate::EXIT_USAGE
    );
    let mut stored = dir.store().profile("me").unwrap().unwrap();
    stored.project = None;
    dir.store().save_profile("me", &stored).unwrap();
    let (code, _, err) = run(&dir.env(), &["create", "T", "--type", "bug"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("--project"), "{err}");
}

#[test]
fn show_prints_the_milestone_tag_once_and_none_without_one() {
    let (base, _seen) = stub(vec![(200, DETAIL_ON_BETA), (200, DETAIL)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["show", "TRK-7"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.matches("[Beta Launch]").count(), 1, "{out}");
    assert_eq!(out.lines().next(), Some("TRK-7  open  Fix it  [Beta Launch]"), "{out}");
    let (code, out, _) = run(&dir.env(), &["show", "TRK-7"]);
    assert_eq!(code, 0);
    assert!(!out.contains('['), "{out}");
}

#[test]
fn show_prints_the_item_and_json_is_the_answer() {
    let (base, seen) = stub(vec![(200, DETAIL), (200, DETAIL)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["show", "TRK-7"]);
    assert_eq!(code, 0, "{err}");
    for part in [
        "TRK-7",
        "Fix it",
        "Details",
        "version: 4",
        "owner: Boss#0001",
        "comment: first",
    ] {
        assert!(out.contains(part), "{part}: {out}");
    }
    assert_eq!(
        next(&seen),
        ("POST /tracker/items/TRK-7/get HTTP/1.1".into(), json!({}))
    );
    let (code, out, _) = run(&dir.env(), &["--json", "show", "TRK-7"]);
    assert_eq!((code, parsed(&out)["item"]["version"].as_i64()), (0, Some(4)));
}

#[test]
fn list_sends_query_fields_and_cursor() {
    let (base, seen) = stub(vec![(200, PAGE), (200, PAGE)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &[
            "list",
            "--query",
            "state:open",
            "--fields",
            "key,title",
            "--cursor",
            "c1",
            "--limit",
            "7",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("TRK-7  high  open  Fix it")
            && out.contains("more: tracker list --query state:open --fields key,title --limit 7 --cursor c2"),
        "{out}"
    );
    let expected = json!({ "query": "state:open", "fields": ["key", "title"], "cursor": "c1", "limit": 7 });
    assert_eq!(
        next(&seen),
        (
            format!("POST /tracker/projects/{PROJECT_ID}/items/list HTTP/1.1"),
            expected
        )
    );
    let (code, out, _) = run(&dir.env(), &["--json", "list"]);
    assert_eq!((code, parsed(&out)["next"].as_str()), (0, Some("c2")));
    assert_eq!(
        next(&seen).1,
        json!({ "query": "", "fields": [], "cursor": "", "limit": 0 })
    );
}

#[test]
fn list_next_hint_repeats_the_given_project_and_query() {
    let (base, _seen) = stub(vec![(200, PAGE)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &["list", "--project", "TRK", "--query", "state:open owner:Boss#0001"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("more: tracker list --project TRK --query 'state:open owner:Boss#0001' --cursor c2"),
        "{out}"
    );
}

#[test]
fn create_and_comment_json_is_the_answer() {
    let comment = r#"{"body":"hi","author":"Me#0001"}"#;
    let (base, _seen) = stub(vec![(200, CREATED), (200, comment)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["--json", "create", "Fix it", "--type", "bug"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(parsed(&out), serde_json::from_str::<Value>(CREATED).unwrap());
    let (code, out, err) = run(&dir.env(), &["--json", "comment", "TRK-7", "--body", "hi"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(parsed(&out), serde_json::from_str::<Value>(comment).unwrap());
}

#[test]
fn create_with_a_claim_flag_no_file_holds_refuses_and_the_env_sends_no_token() {
    let (base, seen) = stub(vec![(200, CREATED)]);
    let dir = caller(&base, None);
    hold(&dir, "s-1", &[("TRK-5", TOKEN_A)]);
    let session = env(&dir, &[("TRACKER_SESSION_ID", "s-1")]);
    let (code, _, err) = run(&session, &["create", "T", "--type", "bug", "--claim", "TRK-9"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("--claim TRK-9"), "{err}");
    next_none(&seen);
    let named = env(&dir, &[("TRACKER_SESSION_ID", "s-1"), ("TRACKER_CLAIM", "TRK-9")]);
    assert_eq!(run(&named, &["create", "T", "--type", "bug"]).0, 0);
    assert_eq!(next(&seen).1["claim_token"], "");
}

#[test]
fn comment_and_decide_post_their_bodies() {
    let (base, seen) = stub(vec![
        (200, r#"{"body":"hi"}"#),
        (200, r#"{"what":"ship"}"#),
        (200, r#"{"what":"ship"}"#),
    ]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["comment", "TRK-7", "--body", "hi"]);
    assert_eq!((code, out.trim()), (0, "commented on TRK-7"), "{err}");
    assert_eq!(
        next(&seen),
        (
            "POST /tracker/items/TRK-7/comment HTTP/1.1".into(),
            json!({ "body": "hi", "on_behalf_of": "", "model": "" })
        )
    );
    let (code, _, err) = run(
        &dir.env(),
        &["decide", "TRK-7", "--what", "ship", "--quote", "go", "--by", "Boss#1"],
    );
    assert_eq!(code, 0, "{err}");
    let expected = json!({ "decided_by": "Boss#1", "what": "ship", "quote": "go", "on_behalf_of": "", "model": "" });
    assert_eq!(
        next(&seen),
        ("POST /tracker/items/TRK-7/decision HTTP/1.1".into(), expected)
    );
    let (code, out, _) = run(
        &dir.env(),
        &["--json", "decide", "TRK-7", "--what", "ship", "--quote", "go"],
    );
    assert_eq!((code, parsed(&out)["what"].as_str()), (0, Some("ship")));
}

#[test]
fn comment_needs_a_body_and_decide_a_quote() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base, None);
    assert_eq!(run(&dir.env(), &["comment", "TRK-7"]).0, crate::EXIT_USAGE);
    assert_eq!(
        run(&dir.env(), &["decide", "TRK-7", "--what", "x"]).0,
        crate::EXIT_USAGE
    );
}

#[test]
fn state_current_reads_the_version_first_and_expected_version_does_not() {
    let (base, seen) = stub(vec![(200, DETAIL), (200, ITEM), (200, ITEM)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["state", "TRK-7", "in_progress", "--current"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "TRK-7 is now in_progress  (version 5)");
    assert_eq!(next(&seen).0, "POST /tracker/items/TRK-7/get HTTP/1.1");
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-7/state HTTP/1.1");
    assert_eq!(body["expected_version"], 4);
    assert_eq!(body["state"], "in_progress");
    let (code, out, _) = run(
        &dir.env(),
        &["--json", "state", "TRK-7", "in_progress", "--expected-version", "9"],
    );
    assert_eq!((code, parsed(&out)["version"].as_i64()), (0, Some(5)));
    assert_eq!(next(&seen).1["expected_version"], 9);
}

#[test]
fn create_without_a_type_is_a_usage_error_before_any_call() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base, None);
    let (code, _, err) = run(&dir.env(), &["create", "T"]);
    assert_eq!(code, crate::EXIT_USAGE, "{err}");
    assert!(err.contains("`--type` is required"), "{err}");
    next_none(&seen);
}

#[test]
fn state_out_of_in_progress_drops_the_item_from_every_claim_file() {
    let left = r#"{"key":"TRK-7","title":"Fix it","state":"needs-check","version":6}"#;
    let kept = r#"{"key":"TRK-7","title":"Fix it","state":"in-progress","version":6}"#;
    let (base, _seen) = stub(vec![(200, kept), (200, left)]);
    let dir = caller(&base, None);
    hold(&dir, "s-1", &[("TRK-7", TOKEN_A), ("TRK-8", TOKEN_B)]);
    hold(&dir, "s-2", &[("trk-7", TOKEN_A)]);
    let session = env(&dir, &[("TRACKER_SESSION_ID", "s-1")]);
    let keys = |stem: &str| -> Vec<String> {
        crate::claims::load(&dir.store().claim_path("me", stem))
            .unwrap()
            .claims
            .into_iter()
            .map(|held| held.key)
            .collect()
    };
    assert_eq!(
        run(&session, &["state", "TRK-7", "in-progress", "--expected-version", "5"]).0,
        0
    );
    assert_eq!(
        (keys("s-1"), keys("s-2")),
        (
            vec!["TRK-7".to_string(), "TRK-8".to_string()],
            vec!["trk-7".to_string()]
        )
    );
    assert_eq!(
        run(&session, &["state", "TRK-7", "needs-check", "--expected-version", "6"]).0,
        0
    );
    assert_eq!(
        (keys("s-1"), keys("s-2")),
        (vec!["TRK-8".to_string()], Vec::<String>::new())
    );
}

#[test]
fn state_needs_exactly_one_version_source() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base, None);
    assert_eq!(run(&dir.env(), &["state", "TRK-7", "done"]).0, crate::EXIT_USAGE);
    assert_eq!(
        run(
            &dir.env(),
            &["state", "TRK-7", "done", "--current", "--expected-version", "1"]
        )
        .0,
        crate::EXIT_USAGE
    );
    assert_eq!(run(&dir.env(), &["state", "TRK-7", "--current"]).0, crate::EXIT_USAGE);
}

#[test]
fn state_conflict_is_shown_verbatim() {
    let (base, _seen) = stub(vec![(409, "tracker: version conflict")]);
    let dir = caller(&base, None);
    let (code, _, err) = run(&dir.env(), &["state", "TRK-7", "done", "--expected-version", "1"]);
    assert_eq!((code, err.trim()), (crate::EXIT_FAILED, "tracker: version conflict"));
}

#[test]
fn link_posts_kind_target_and_json_parses() {
    let (base, seen) = stub(vec![(200, r#"{"kind":"blocks","to":"TRK-8"}"#)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(&dir.env(), &["--json", "link", "TRK-7", "blocks", "item", "TRK-8"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(parsed(&out)["to"], "TRK-8");
    let expected = json!({ "kind": "blocks", "to_kind": "item", "to": "TRK-8", "on_behalf_of": "", "model": "" });
    assert_eq!(
        next(&seen),
        ("POST /tracker/items/TRK-7/link HTTP/1.1".into(), expected)
    );
    assert_eq!(run(&dir.env(), &["link", "TRK-7", "blocks"]).0, crate::EXIT_USAGE);
}

#[test]
fn a_refusal_is_json_with_the_status_on_every_command() {
    let (base, _seen) = stub(vec![(403, "no"), (403, "no"), (403, "no")]);
    let dir = caller(&base, None);
    for argv in [
        vec!["show", "TRK-7"],
        vec!["list"],
        vec!["create", "T", "--type", "bug"],
    ] {
        let mut argv = argv;
        argv.insert(0, "--json");
        let (code, out, _) = run(&dir.env(), &argv);
        assert_eq!(code, crate::EXIT_FAILED);
        assert_eq!(parsed(&out), json!({ "error": { "status": 403, "message": "no" } }));
    }
}

#[test]
fn set_fields_sends_the_fields_given_and_current_reads_the_version_first() {
    let (base, seen) = stub(vec![(200, ITEM), (200, DETAIL), (200, ITEM)]);
    let dir = caller(&base, None);
    let argv = [
        "set-fields",
        "TRK-7",
        "--expected-version",
        "4",
        "--title",
        "New",
        "--flag",
        "a",
        "--flag",
        "b",
        "--owner",
        "Boss#1",
        "--clear",
        "area",
        "--clear",
        "delegate",
        "--model",
        "m-1",
        "--on-behalf-of",
        "Me#2",
    ];
    let (code, out, err) = run(&dir.env(), &argv);
    assert_eq!((code, out.trim()), (0, "TRK-7 fields set  (version 5)"), "{err}");
    let expected = json!({
        "expected_version": 4, "title": "New", "body": "", "item_type": "", "priority": "", "flags": ["a", "b"], "area": "",
        "owner": "Boss#1", "delegate": "", "clear": ["area", "delegate"], "on_behalf_of": "Me#2", "model": "m-1",
    });
    assert_eq!(
        next(&seen),
        ("POST /tracker/items/TRK-7/fields HTTP/1.1".into(), expected)
    );
    let (code, out, err) = run(
        &dir.env(),
        &["--json", "set-fields", "TRK-7", "--current", "--priority", "low"],
    );
    assert_eq!((code, parsed(&out)["version"].as_i64()), (0, Some(5)), "{err}");
    assert_eq!(next(&seen).0, "POST /tracker/items/TRK-7/get HTTP/1.1");
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-7/fields HTTP/1.1");
    assert_eq!(
        (body["expected_version"].as_i64(), body["priority"].as_str()),
        (Some(4), Some("low"))
    );
    assert_eq!((body["flags"].clone(), body["clear"].clone()), (json!([]), json!([])));
}

#[test]
fn set_fields_needs_one_version_source_and_shows_conflict_and_invalid() {
    let (base, seen) = stub(vec![
        (409, "tracker: version conflict"),
        (400, "tracker: nothing to change"),
    ]);
    let dir = caller(&base, None);
    assert_eq!(
        run(&dir.env(), &["set-fields", "TRK-7", "--title", "x"]).0,
        crate::EXIT_USAGE
    );
    assert_eq!(
        run(
            &dir.env(),
            &["set-fields", "TRK-7", "--current", "--expected-version", "1"]
        )
        .0,
        crate::EXIT_USAGE
    );
    assert_eq!(run(&dir.env(), &["set-fields", "--current"]).0, crate::EXIT_USAGE);
    next_none(&seen);
    let (code, _, err) = run(
        &dir.env(),
        &["set-fields", "TRK-7", "--expected-version", "1", "--title", "x"],
    );
    assert_eq!((code, err.trim()), (crate::EXIT_FAILED, "tracker: version conflict"));
    let (code, out, _) = run(
        &dir.env(),
        &["--json", "set-fields", "TRK-7", "--expected-version", "5"],
    );
    assert_eq!(code, crate::EXIT_FAILED);
    assert_eq!(
        parsed(&out),
        json!({ "error": { "status": 400, "message": "tracker: nothing to change" } })
    );
}

#[test]
fn unlink_posts_what_link_does_and_answers_null() {
    let (base, seen) = stub(vec![(200, ""), (200, "")]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &["unlink", "TRK-7", "blocks", "item", "TRK-8", "--model", "m-1"],
    );
    assert_eq!((code, out.trim()), (0, "unlinked TRK-7 blocks item TRK-8"), "{err}");
    let expected = json!({ "kind": "blocks", "to_kind": "item", "to": "TRK-8", "on_behalf_of": "", "model": "m-1" });
    assert_eq!(
        next(&seen),
        ("POST /tracker/items/TRK-7/unlink HTTP/1.1".into(), expected)
    );
    let (code, out, _) = run(&dir.env(), &["--json", "unlink", "TRK-7", "blocks", "item", "TRK-8"]);
    assert_eq!((code, parsed(&out)), (0, Value::Null));
    assert_eq!(run(&dir.env(), &["unlink", "TRK-7", "blocks"]).0, crate::EXIT_USAGE);
}

#[test]
fn unlink_shows_conflict_and_invalid() {
    let (base, _seen) = stub(vec![(409, "tracker: version conflict"), (400, "tracker: bad kind")]);
    let dir = caller(&base, None);
    let (code, _, err) = run(&dir.env(), &["unlink", "TRK-7", "blocks", "item", "TRK-8"]);
    assert_eq!((code, err.trim()), (crate::EXIT_FAILED, "tracker: version conflict"));
    let (code, out, _) = run(&dir.env(), &["--json", "unlink", "TRK-7", "nope", "item", "TRK-8"]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert_eq!(
        parsed(&out),
        json!({ "error": { "status": 400, "message": "tracker: bad kind" } })
    );
}

#[test]
fn decisions_builds_the_query_and_prints_the_next_page_command() {
    let page = r#"{"decisions":[{"item":"TRK-7","decided_by":"Boss#1","decided_at":"2026-12-13T10:00:00Z","what":"ship"}],"next":"c2"}"#;
    let (base, seen) = stub(vec![(200, page), (200, r#"{"decisions":[],"next":""}"#)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &["decisions", "--item", "TRK-7", "--by", "Boss#1", "--limit", "1"],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "2026-12-13T10:00:00Z  TRK-7  Boss#1: ship\nmore: tracker decisions --item TRK-7 --by Boss#1 --limit 1 --cursor c2");
    let expected = json!({ "query": "item:TRK-7 decided_by:Boss#1", "cursor": "", "limit": 1 });
    assert_eq!(
        next(&seen),
        (
            format!("POST /tracker/projects/{PROJECT_ID}/decisions HTTP/1.1"),
            expected
        )
    );
    let (code, out, _) = run(&dir.env(), &["--json", "decisions", "--cursor", "c2"]);
    assert_eq!((code, parsed(&out)["decisions"].clone()), (0, json!([])));
    assert_eq!(next(&seen).1, json!({ "query": "", "cursor": "c2", "limit": 0 }));
}

#[test]
fn decisions_shows_conflict_and_invalid() {
    let (base, _seen) = stub(vec![(409, "tracker: conflict"), (400, "tracker: unknown token")]);
    let dir = caller(&base, None);
    let (code, _, err) = run(&dir.env(), &["decisions"]);
    assert_eq!((code, err.trim()), (crate::EXIT_FAILED, "tracker: conflict"));
    let (code, out, _) = run(&dir.env(), &["--json", "decisions", "--by", "Nobody#9"]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert_eq!(
        parsed(&out),
        json!({ "error": { "status": 400, "message": "tracker: unknown token" } })
    );
    assert_eq!(run(&dir.env(), &["decisions", "extra"]).0, crate::EXIT_USAGE);
}

#[test]
fn an_area_name_resolves_to_its_uuid_for_create_and_set_fields() {
    let (base, seen) = stub(vec![(200, AREAS), (200, CREATED), (200, AREAS), (200, ITEM)]);
    let dir = caller(&base, None);
    let (code, _, err) = run(&dir.env(), &["create", "T", "--type", "bug", "--area", "tracker"]);
    assert_eq!(code, 0, "{err}");
    let (line, body) = next(&seen);
    assert_eq!(
        (line.as_str(), body),
        (
            format!("POST /tracker/projects/{PROJECT_ID}/areas/list HTTP/1.1").as_str(),
            json!({})
        )
    );
    assert_eq!(next(&seen).1["area"], AREA);
    let (code, _, err) = run(
        &dir.env(),
        &["set-fields", "TRK-7", "--expected-version", "4", "--area", "tracker"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(next(&seen).0.ends_with("/areas/list HTTP/1.1"));
    assert_eq!(next(&seen).1["area"], AREA);
}

#[test]
fn a_uuid_area_is_passed_through_without_a_lookup() {
    let (base, seen) = stub(vec![(200, ITEM)]);
    let dir = caller(&base, None);
    let (code, _, err) = run(
        &dir.env(),
        &["set-fields", "TRK-7", "--expected-version", "4", "--area", AREA],
    );
    assert_eq!(code, 0, "{err}");
    let (line, body) = next(&seen);
    assert!(line.contains("/items/TRK-7/fields"), "{line}");
    assert_eq!(body["area"], AREA);
}

#[test]
fn an_unknown_or_archived_area_name_is_a_usage_error_listing_the_live_areas() {
    let (base, seen) = stub(vec![(200, AREAS), (200, AREAS), (200, AREAS)]);
    let dir = caller(&base, None);
    for (argv, name) in [
        (vec!["create", "T", "--type", "bug", "--area", "nope"], "nope"),
        (vec!["create", "T", "--type", "bug", "--area", "old"], "old"),
        (
            vec!["set-fields", "TRK-7", "--expected-version", "4", "--area", "Tracker"],
            "Tracker",
        ),
    ] {
        let (code, out, err) = run(&dir.env(), &argv);
        assert_eq!((code, out.as_str()), (crate::EXIT_USAGE, ""), "{argv:?}");
        assert!(err.contains(&format!("--area {name}")), "{err}");
        assert!(err.contains("live areas: tracker, portal"), "{err}");
    }
    // Only the area lookups were made: nothing was created or changed.
    for _ in 0..3 {
        assert!(next(&seen).0.ends_with("/areas/list HTTP/1.1"));
    }
    next_none(&seen);
}

pub(super) const M_OPEN: &str = "7a7a7a7a-0000-4000-8000-000000000001";
pub(super) const MILESTONES: &str = r#"{"milestones":[{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch","state":"open","due_date":"","version":3},"done":0,"total":1,"not_done":[],"top":[]},{"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000002","title":"Alpha","state":"closed","due_date":"","version":7},"done":1,"total":1,"not_done":[],"top":[]}],"unassigned_open":0}"#;
const ON_BETA: &str = r#"{"key":"TRK-7","title":"Fix it","state":"open","version":6,"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch"}}"#;
const OFF_BETA: &str =
    r#"{"key":"TRK-7","title":"Fix it","state":"open","version":6,"milestone":{"id":"","title":""}}"#;
const DETAIL_ON_BETA: &str = r#"{"item":{"key":"TRK-7","title":"Fix it","state":"open","version":4,"milestone":{"id":"7a7a7a7a-0000-4000-8000-000000000001","title":"Beta Launch"}},"comments":[],"links":[],"more_comments":false,"more_links":false}"#;

#[test]
fn a_milestone_alone_is_one_set_item_milestone_call() {
    let (base, seen) = stub(vec![(200, MILESTONES), (200, ON_BETA)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &[
            "set-fields",
            "TRK-7",
            "--expected-version",
            "4",
            "--milestone",
            "beta launch",
            "--model",
            "m-1",
        ],
    );
    assert_eq!(
        (code, out.trim()),
        (0, "TRK-7 milestone set to Beta Launch  (version 6)"),
        "{err}"
    );
    assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-7/milestone HTTP/1.1");
    assert_eq!(
        body,
        json!({ "expected_version": 4, "milestone": M_OPEN, "on_behalf_of": "", "model": "m-1" })
    );
    next_none(&seen);
}

#[test]
fn fields_and_a_milestone_make_set_fields_then_the_milestone_at_the_answered_version() {
    let (base, seen) = stub(vec![(200, MILESTONES), (200, ITEM), (200, ON_BETA)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &[
            "set-fields",
            "TRK-7",
            "--expected-version",
            "4",
            "--title",
            "New",
            "--milestone",
            M_OPEN,
        ],
    );
    assert_eq!(
        (code, out.trim()),
        (0, "TRK-7 milestone set to Beta Launch  (version 6)"),
        "{err}"
    );
    assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
    let (line, body) = next(&seen);
    assert_eq!(
        (line.as_str(), body["title"].as_str()),
        ("POST /tracker/items/TRK-7/fields HTTP/1.1", Some("New"))
    );
    assert_eq!(body["clear"], json!([]));
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-7/milestone HTTP/1.1");
    assert_eq!(
        (body["expected_version"].as_i64(), body["milestone"].as_str()),
        (Some(5), Some(M_OPEN))
    );
}

#[test]
fn the_milestone_call_is_skipped_when_set_fields_already_answers_that_milestone() {
    let (base, seen) = stub(vec![(200, MILESTONES), (200, ON_BETA)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &[
            "set-fields",
            "TRK-7",
            "--expected-version",
            "4",
            "--title",
            "New",
            "--milestone",
            "Beta Launch",
        ],
    );
    assert_eq!((code, out.trim()), (0, "TRK-7 fields set  (version 6)"), "{err}");
    assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
    assert!(next(&seen).0.ends_with("/items/TRK-7/fields HTTP/1.1"));
    next_none(&seen);
}

#[test]
fn a_milestone_the_item_is_already_on_under_current_writes_nothing() {
    let (base, seen) = stub(vec![(200, MILESTONES), (200, DETAIL_ON_BETA)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &["set-fields", "TRK-7", "--current", "--milestone", "Beta Launch"],
    );
    assert_eq!(
        (code, out.trim()),
        (0, "TRK-7 milestone already Beta Launch  (version 4)"),
        "{err}"
    );
    assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
    assert!(next(&seen).0.ends_with("/items/TRK-7/get HTTP/1.1"));
    next_none(&seen);
}

#[test]
fn a_closed_milestone_is_refused_before_any_write() {
    let (base, seen) = stub(vec![(200, MILESTONES), (200, MILESTONES)]);
    let dir = caller(&base, None);
    for extra in [vec![], vec!["--title", "New"]] {
        let mut argv = vec!["set-fields", "TRK-7", "--expected-version", "4", "--milestone", "Alpha"];
        argv.extend(extra);
        let (code, out, err) = run(&dir.env(), &argv);
        assert_eq!((code, out.as_str()), (crate::EXIT_USAGE, ""), "{argv:?}");
        assert!(err.contains("closed"), "{err}");
    }
    assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
    assert!(next(&seen).0.ends_with("/milestones/list HTTP/1.1"));
    next_none(&seen);
}

#[test]
fn a_failing_second_call_reports_the_version_the_fields_were_set_at() {
    let (base, seen) = stub(vec![(200, MILESTONES), (200, ITEM), (409, "tracker: version conflict")]);
    let dir = caller(&base, None);
    let (code, _, err) = run(
        &dir.env(),
        &[
            "set-fields",
            "TRK-7",
            "--expected-version",
            "4",
            "--title",
            "New",
            "--milestone",
            "Beta Launch",
        ],
    );
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(err.contains("tracker: version conflict"), "{err}");
    assert!(err.contains("fields were set, at version 5"), "{err}");
    for _ in 0..3 {
        next(&seen);
    }
}

#[test]
fn clear_milestone_sends_an_empty_milestone_and_never_reaches_set_fields_clear() {
    let (base, seen) = stub(vec![(200, OFF_BETA), (200, ON_BETA), (200, OFF_BETA)]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &["set-fields", "TRK-7", "--expected-version", "4", "--clear", "milestone"],
    );
    assert_eq!(
        (code, out.trim()),
        (0, "TRK-7 milestone set to none  (version 6)"),
        "{err}"
    );
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-7/milestone HTTP/1.1");
    assert_eq!(
        (body["expected_version"].as_i64(), body["milestone"].as_str()),
        (Some(4), Some(""))
    );
    let (code, _, err) = run(
        &dir.env(),
        &[
            "set-fields",
            "TRK-7",
            "--expected-version",
            "4",
            "--clear",
            "milestone",
            "--clear",
            "area",
            "--title",
            "x",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let (line, body) = next(&seen);
    assert_eq!(
        (line.as_str(), body["clear"].clone()),
        ("POST /tracker/items/TRK-7/fields HTTP/1.1", json!(["area"]))
    );
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-7/milestone HTTP/1.1");
    assert_eq!(
        (body["expected_version"].as_i64(), body["milestone"].as_str()),
        (Some(6), Some(""))
    );
}

#[test]
fn milestone_with_clear_milestone_is_refused_before_any_io() {
    let (base, seen) = stub(vec![]);
    let dir = caller(&base, None);
    let (code, out, err) = run(
        &dir.env(),
        &[
            "set-fields",
            "TRK-7",
            "--current",
            "--milestone",
            "Beta Launch",
            "--clear",
            "milestone",
        ],
    );
    assert_eq!((code, out.as_str()), (crate::EXIT_USAGE, ""));
    assert!(err.contains("not both"), "{err}");
    next_none(&seen);
}
