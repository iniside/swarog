use std::sync::mpsc::Receiver;
use std::time::Duration;

use super::*;
use crate::auth::Tokens;
use crate::config::{Env, Settings};
use crate::test_support::{profile, run, stub, Seen, TempDir};

const WAIT: Duration = Duration::from_secs(5);
const TOKEN_A: &str = "11111111-1111-4111-8111-111111111111";
const TOKEN_B: &str = "22222222-2222-4222-8222-222222222222";
const LIVE: &str = "2099-01-01T00:00:00Z";
const CLAIM_ANSWER: &str = r#"{"token":"11111111-1111-4111-8111-111111111111","item":{"key":"TRK-5","title":"Fix it","state":"in_progress","claimed_for":"Boss#0001","claim_expires_at":"2099-01-01T00:00:00Z"}}"#;
const ITEM_RELEASED: &str = r#"{"key":"TRK-5","state":"open","claimed_for":"","claim_expires_at":""}"#;
const ITEM_RENEWED: &str = r#"{"key":"TRK-5","state":"in_progress","claim_expires_at":"2099-06-01T00:00:00Z"}"#;
const PROJECTS: &str = r#"{"projects":[{"id":"0b0b0b0b-0000-4000-8000-000000000001","key":"TRK","name":"Tracker","description":"","public":false,"actions":[]}],"next":""}"#;
const READY: &str = r#"{"items":[{"key":"TRK-5","title":"Fix it","state":"open","priority":"high"}],"next":""}"#;

/// A config root whose default profile `me` is logged in against `base`.
fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    store.save_profile("me", &profile(base)).unwrap();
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

/// The config root's env plus `vars`.
fn env(dir: &TempDir, vars: &[(&str, &str)]) -> Env {
    let root = dir.path.to_str().unwrap();
    let mut pairs = vec![("TRACKER_CONFIG_DIR", root)];
    pairs.extend_from_slice(vars);
    Env::from_pairs(&pairs)
}

fn file_of(dir: &TempDir, session: &str) -> Vec<Held> {
    load(&dir.store().claim_path("me", session)).unwrap().claims
}

fn hold(dir: &TempDir, session: &str, claims: &[(&str, &str, u64)]) {
    let claims = claims
        .iter()
        .map(|(key, token, expires_at)| Held {
            key: key.to_string(),
            token: token.to_string(),
            expires_at: *expires_at,
        })
        .collect();
    write_json(&dir.store().claim_path("me", session), &ClaimFile { claims }).unwrap();
}

fn next(seen: &Receiver<Seen>) -> (String, Value) {
    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.header("authorization"), Some("Bearer access"));
    (seen.line, serde_json::from_str(&seen.body).unwrap())
}

fn live() -> u64 {
    rfc3339_secs(LIVE).unwrap()
}

#[test]
fn summary_tags_a_titled_milestone_and_only_that() {
    let on = json!({"key":"TRK-7","title":"Fix it","milestone":{"id":"m-1","title":"Beta Launch"}});
    assert_eq!(summary(&on), "TRK-7  Fix it  [Beta Launch]");
    let off = json!({"key":"TRK-7","title":"Fix it","milestone":{"id":"","title":""}});
    assert_eq!(summary(&off), "TRK-7  Fix it");
    assert_eq!(summary(&json!({"key":"TRK-7","title":"Fix it"})), "TRK-7  Fix it");
}

#[test]
fn rfc3339_reads_utc_fractions_and_offsets() {
    assert_eq!(rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(rfc3339_secs("2026-12-12T23:00:00Z"), Some(1_797_116_400));
    assert_eq!(rfc3339_secs("2026-12-12T23:00:00.123456Z"), Some(1_797_116_400));
    assert_eq!(rfc3339_secs("2026-12-13T01:00:00+02:00"), Some(1_797_116_400));
    assert_eq!(rfc3339_secs(""), None);
    assert_eq!(rfc3339_secs("2026-13-01T00:00:00Z"), None);
}

#[test]
fn claim_posts_and_keeps_the_token_in_the_session_file() {
    let (base, seen) = stub(vec![(200, CLAIM_ANSWER)]);
    let dir = caller(&base);
    let env = env(&dir, &[("CLAUDE_CODE_SESSION_ID", "s-1"), ("TRACKER_MODEL", "opus")]);
    let (code, out, err) = run(&env, &["claim", "TRK-5", "--ttl", "600", "--for", "Boss#0001"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), format!("claimed TRK-5 for Boss#0001 until {LIVE}"));
    let (line, body) = next(&seen);
    assert_eq!(line, "POST /tracker/items/TRK-5/claim HTTP/1.1");
    assert_eq!(
        body,
        json!({ "claimed_for": "Boss#0001", "model": "opus", "ttl_secs": 600 })
    );
    assert_eq!(
        file_of(&dir, "s-1"),
        vec![Held {
            key: "TRK-5".into(),
            token: TOKEN_A.into(),
            expires_at: live()
        }]
    );
}

#[test]
fn claim_whose_token_is_not_kept_still_prints_it() {
    let (base, _seen) = stub(vec![(200, CLAIM_ANSWER), (200, CLAIM_ANSWER)]);
    let dir = caller(&base);
    std::fs::create_dir_all(dir.store().claim_path("me", "s-1")).unwrap();
    let env = env(&dir, &[("TRACKER_SESSION_ID", "s-1")]);
    let (code, _, err) = run(&env, &["claim", "TRK-5"]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(
        err.contains("server holds the claim on TRK-5") && err.contains(TOKEN_A),
        "{err}"
    );
    let (code, out, _) = run(&env, &["--json", "claim", "TRK-5"]);
    assert_eq!(code, crate::EXIT_FAILED);
    let error: Value = serde_json::from_str(&out).unwrap();
    assert!(error["error"]["message"].as_str().unwrap().contains(TOKEN_A), "{out}");
}

#[test]
fn claim_with_an_unreadable_expiry_still_prints_the_token() {
    let answer = r#"{"token":"11111111-1111-4111-8111-111111111111","item":{"key":"TRK-5","claim_expires_at":"soon"}}"#;
    let (base, _seen) = stub(vec![(200, answer)]);
    let dir = caller(&base);
    let (code, _, err) = run(&env(&dir, &[("TRACKER_SESSION_ID", "s-1")]), &["claim", "TRK-5"]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(err.contains("soon") && err.contains(TOKEN_A), "{err}");
    assert!(file_of(&dir, "s-1").is_empty());
}

#[test]
fn claim_without_a_session_key_refuses_before_calling() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["claim", "TRK-5"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("TRACKER_SESSION_ID"), "{err}");
}

#[test]
fn two_sessions_keep_separate_files() {
    let (base, seen) = stub(vec![(200, CLAIM_ANSWER), (200, CLAIM_ANSWER_B), (200, ITEM_RELEASED)]);
    let dir = caller(&base);
    assert_eq!(
        run(&env(&dir, &[("CODEX_THREAD_ID", "codex-1")]), &["claim", "TRK-5"]).0,
        0
    );
    assert_eq!(
        run(
            &env(&dir, &[("CLAUDE_CODE_SESSION_ID", "claude-1")]),
            &["claim", "TRK-6"]
        )
        .0,
        0
    );
    assert_eq!(
        file_of(&dir, "codex-1")
            .iter()
            .map(|held| held.key.as_str())
            .collect::<Vec<_>>(),
        ["TRK-5"]
    );
    assert_eq!(
        file_of(&dir, "claude-1")
            .iter()
            .map(|held| held.key.as_str())
            .collect::<Vec<_>>(),
        ["TRK-6"]
    );
    // Codex inside Claude Code: CODEX_THREAD_ID picks the Codex file, whose one claim is TRK-5.
    let nested = env(
        &dir,
        &[("CODEX_THREAD_ID", "codex-1"), ("CLAUDE_CODE_SESSION_ID", "claude-1")],
    );
    let (code, out, err) = run(&nested, &["unclaim"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "unclaimed TRK-5");
    next(&seen);
    next(&seen);
    assert_eq!(
        next(&seen),
        (
            "POST /tracker/items/TRK-5/unclaim HTTP/1.1".into(),
            json!({ "token": TOKEN_A })
        )
    );
    assert!(file_of(&dir, "codex-1").is_empty());
    assert_eq!(file_of(&dir, "claude-1").len(), 1);
}

static CLAIM_ANSWER_B: &str = r#"{"token":"22222222-2222-4222-8222-222222222222","item":{"key":"TRK-6","state":"in_progress","claim_expires_at":"2099-01-01T00:00:00Z"}}"#;

#[test]
fn several_live_claims_refuse_and_name_the_flag() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    hold(&dir, "s-1", &[("TRK-5", TOKEN_A, live()), ("TRK-6", TOKEN_B, live())]);
    for command in ["unclaim", "renew"] {
        let (code, _, err) = run(&env(&dir, &[("TRACKER_SESSION_ID", "s-1")]), &[command]);
        assert_eq!(code, crate::EXIT_USAGE, "{command}");
        assert!(
            err.contains("2 live claims") && err.contains("--claim"),
            "{command}: {err}"
        );
    }
}

#[test]
fn no_live_claim_or_no_session_key_refuses_and_names_the_flag() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    hold(&dir, "s-1", &[("TRK-5", TOKEN_A, 1000)]);
    let (code, _, err) = run(&env(&dir, &[("TRACKER_SESSION_ID", "s-1")]), &["unclaim"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("no live claim") && err.contains("--claim"), "{err}");
    let (code, _, err) = run(&dir.env(), &["renew"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("no session key") && err.contains("--claim"), "{err}");
}

#[test]
fn the_flag_beats_the_env_and_finds_a_lapsed_token() {
    let (base, seen) = stub(vec![(200, ITEM_RENEWED)]);
    let dir = caller(&base);
    hold(&dir, "s-1", &[("TRK-5", TOKEN_A, 1000), ("TRK-6", TOKEN_B, live())]);
    let env = env(&dir, &[("TRACKER_SESSION_ID", "s-1"), ("TRACKER_CLAIM", "TRK-6")]);
    let (code, out, err) = run(&env, &["renew", "--claim", "TRK-5", "--ttl", "900"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "renewed TRK-5 until 2099-06-01T00:00:00Z");
    assert_eq!(
        next(&seen),
        (
            "POST /tracker/items/TRK-5/renew HTTP/1.1".into(),
            json!({ "token": TOKEN_A, "ttl_secs": 900 })
        )
    );
    assert_eq!(
        file_of(&dir, "s-1")[0].expires_at,
        rfc3339_secs("2099-06-01T00:00:00Z").unwrap()
    );
}

#[test]
fn tracker_claim_finds_the_token_in_another_sessions_file() {
    let (base, seen) = stub(vec![(200, ITEM_RELEASED)]);
    let dir = caller(&base);
    hold(&dir, "parent", &[("TRK-5", TOKEN_A, live())]);
    let env = env(&dir, &[("CODEX_THREAD_ID", "child"), ("TRACKER_CLAIM", "TRK-5")]);
    assert_eq!(run(&env, &["unclaim"]).0, 0);
    assert_eq!(next(&seen).1, json!({ "token": TOKEN_A }));
    assert!(file_of(&dir, "parent").is_empty());
}

#[test]
fn unclaim_of_a_key_no_file_holds_sends_no_token() {
    let (base, seen) = stub(vec![(200, ITEM_RELEASED)]);
    let dir = caller(&base);
    assert_eq!(run(&dir.env(), &["unclaim", "--claim", "TRK-9"]).0, 0);
    assert_eq!(
        next(&seen),
        (
            "POST /tracker/items/TRK-9/unclaim HTTP/1.1".into(),
            json!({ "token": "" })
        )
    );
}

#[test]
fn renew_of_a_key_no_file_holds_refuses_before_calling() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["renew", "--claim", "TRK-9"]);
    assert_eq!(code, crate::EXIT_FAILED);
    assert!(err.contains("TRK-9"), "{err}");
}

#[test]
fn a_conflict_is_shown_verbatim_and_keeps_the_entry() {
    let messages = [
        "token: not the item's claim token",
        "tracker: the item holds an unlapsed claim",
    ];
    for message in messages {
        let (base, _seen) = stub(vec![(409, message), (409, message)]);
        let dir = caller(&base);
        hold(&dir, "s-1", &[("TRK-5", TOKEN_A, live())]);
        let env = env(&dir, &[("TRACKER_SESSION_ID", "s-1")]);
        let (code, out, err) = run(&env, &["unclaim"]);
        assert_eq!((code, out.as_str(), err.trim()), (crate::EXIT_FAILED, "", message));
        let (code, out, _) = run(&env, &["--json", "renew"]);
        assert_eq!(code, crate::EXIT_FAILED);
        assert_eq!(
            serde_json::from_str::<Value>(&out).unwrap(),
            json!({ "error": { "status": 409, "message": message } })
        );
        assert_eq!(file_of(&dir, "s-1").len(), 1);
    }
}

#[test]
fn ready_resolves_the_project_once_and_caches_it() {
    let (base, seen) = stub(vec![(200, PROJECTS), (200, READY), (200, READY)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["ready", "--project", "TRK", "--limit", "5"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "TRK-5  high  open  Fix it");
    assert_eq!(
        next(&seen),
        (
            "POST /tracker/projects/list HTTP/1.1".into(),
            json!({ "cursor": "", "limit": 0 })
        )
    );
    let ready = (
        "POST /tracker/projects/0b0b0b0b-0000-4000-8000-000000000001/items/ready HTTP/1.1".to_string(),
        json!({ "limit": 5 }),
    );
    assert_eq!(next(&seen), ready);
    let mut stored = dir.store().profile("me").unwrap().unwrap();
    assert_eq!(
        stored.projects.get("TRK").map(String::as_str),
        Some("0b0b0b0b-0000-4000-8000-000000000001")
    );
    stored.project = Some("TRK".into());
    dir.store().save_profile("me", &stored).unwrap();
    let (code, out, _) = run(&dir.env(), &["--json", "ready"]);
    assert_eq!(code, 0);
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["items"][0]["key"], "TRK-5");
    assert_eq!(next(&seen), (ready.0, json!({ "limit": 0 })));
}

#[test]
fn ready_resolves_a_stale_cached_project_again() {
    let (base, seen) = stub(vec![(404, "tracker: project not found"), (200, PROJECTS), (200, READY)]);
    let dir = caller(&base);
    let mut stored = profile(&base);
    stored
        .projects
        .insert("TRK".into(), "dead0000-0000-4000-8000-000000000000".into());
    dir.store().save_profile("me", &stored).unwrap();
    let (code, _, err) = run(&dir.env(), &["ready", "--project", "TRK"]);
    assert_eq!(code, 0, "{err}");
    assert!(next(&seen).0.contains("/dead0000-"));
    assert_eq!(next(&seen).0, "POST /tracker/projects/list HTTP/1.1");
    assert!(next(&seen).0.contains("/0b0b0b0b-"));
}

#[test]
fn ready_without_a_project_is_a_usage_error() {
    let (base, _seen) = stub(vec![]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["ready"]);
    assert_eq!(code, crate::EXIT_USAGE);
    assert!(err.contains("--project"), "{err}");
}

#[test]
fn mine_posts_the_page_and_names_the_next_cursor() {
    let page = r#"{"items":[{"key":"TRK-5","state":"in_progress","claimed_for":"Boss#0001","claim_expires_at":"2099-01-01T00:00:00Z"}],"next":"c2"}"#;
    let (base, seen) = stub(vec![(200, page)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mine", "--cursor", "c1", "--limit", "10"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out.trim(),
        format!("TRK-5  in_progress  (claimed until {LIVE})  for Boss#0001\nmore: tracker mine --limit 10 --cursor c2")
    );
    assert_eq!(
        next(&seen),
        (
            "POST /tracker/my-claims HTTP/1.1".into(),
            json!({ "cursor": "c1", "limit": 10 })
        )
    );
}
