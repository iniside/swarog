use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::{Env, Settings};
use crate::test_support::{profile, run, stub, Seen, TempDir, HANG};

const HEAD: &str = "888d6cd3c7d463487a1686905891b10e2911cc240d73365780debbe9a3d90f7c";
const REVIEWER: &str = r#"{"handle":"Ann#0001","state":"approved","reviewed_head":"aaaa","rounds":1}"#;
const SILENT: &str = r#"{"handle":"Ann#0001","state":"","reviewed_head":"","rounds":0}"#;
const DRAFTS: &str = r#"[{"id":"d1","body":"nit","file":"a.rs","line":3,"side":"old","revision":"r","thread_root":""},{"id":"d2","body":"two\nlines","file":"","line":0,"side":"","revision":"","thread_root":"c9"}]"#;
const VIEW: &str = r#"{"merge_request":{"id":"mr-uuid","source_head":"888d6cd3c7d463487a1686905891b10e2911cc240d73365780debbe9a3d90f7c","state":"open"},"reviewers":[],"comments":[],"next_cursor":""}"#;
const MOVED_DRAFTS: &str = "a draft comment changed or is gone; reload your drafts";

fn caller(gateway: &str) -> (TempDir, Env) {
    let dir = TempDir::new();
    let store = dir.store();
    store.save_profile("me", &profile(gateway)).unwrap();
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
    let env = Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
        ("TRACKER_MODEL", "from-env"),
    ]);
    (dir, env)
}

/// The requests as (path, body).
fn calls(seen: &std::sync::mpsc::Receiver<Seen>) -> Vec<(String, Value)> {
    seen.try_iter()
        .map(|seen| {
            let path = seen.line.split(' ').nth(1).unwrap().to_string();
            (path, serde_json::from_str(&seen.body).unwrap_or(Value::Null))
        })
        .collect()
}

const DRAFTS_PATH: &str = "/review/merge-requests/mr-4/drafts/list";
const REVIEW_PATH: &str = "/review/merge-requests/mr-4/review";

#[test]
fn comment_draft_saves_a_draft_and_takes_no_identity() {
    let (base, seen) = stub(vec![(200, r#"{"id":"d1"}"#)]);
    let (_dir, env) = caller(&base);
    let (code, out, err) = run(
        &env,
        &[
            "mr", "comment", "mr-4", "--draft", "--file", "a.rs", "--line", "3", "nit",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("draft d1"), "{out}");
    assert_eq!(
        calls(&seen),
        vec![(
            "/review/merge-requests/mr-4/drafts".to_string(),
            json!({ "draft_id": "", "body": "nit", "file": "a.rs", "line": 3, "side": "new", "revision": "", "thread_root": "" })
        )]
    );
    for flag in [["--agent", "x"], ["--model", "m"]] {
        let (code, _, err) = run(&env, &["mr", "comment", "mr-4", "--draft", flag[0], flag[1], "nit"]);
        assert_eq!(code, 2, "{err}");
        assert!(err.contains("--draft"), "{err}");
    }
    assert!(calls(&seen).is_empty());
}

#[test]
fn drafts_lists_and_deletes() {
    let (base, seen) = stub(vec![(200, DRAFTS), (200, "[]"), (204, "")]);
    let (_dir, env) = caller(&base);
    let (code, out, err) = run(&env, &["mr", "drafts", "mr-4"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "d1  a.rs:3 (old)  nit\nd2  reply to c9  two\n    lines\n");
    assert_eq!(run(&env, &["mr", "drafts", "mr-4"]).1, "no drafts\n");
    let (code, out, err) = run(&env, &["mr", "drafts", "mr-4", "--delete", "d1"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("deleted draft d1"), "{out}");
    let all = calls(&seen);
    assert_eq!(all[0].0, DRAFTS_PATH);
    assert_eq!(
        all[2],
        (
            "/review/merge-requests/mr-4/drafts/delete".to_string(),
            json!({ "draft_id": "d1" })
        )
    );
}

#[test]
fn a_verdict_without_the_flag_counts_the_drafts_and_sends_none() {
    for argv in [
        vec!["mr", "approve", "mr-4", "--head", HEAD],
        vec!["mr", "request-changes", "mr-4", "--head", HEAD, "fix"],
    ] {
        let (base, seen) = stub(vec![(200, REVIEWER), (200, DRAFTS)]);
        let (_dir, env) = caller(&base);
        let (code, out, err) = run(&env, &argv);
        assert_eq!(code, 0, "{err}");
        assert!(
            out.contains("Ann#0001") && out.contains("2 draft comment(s) stay unsent"),
            "{out}"
        );
        let all = calls(&seen);
        assert_eq!(
            all.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(),
            [REVIEW_PATH, DRAFTS_PATH]
        );
        assert!(all[0].1.get("draft_ids").is_none(), "{}", all[0].1);
    }
}

#[test]
fn a_failed_count_is_a_note_and_keeps_the_exit_code() {
    for (status, body) in [(404, "404 page not found"), (403, "forbidden"), (200, "{}"), (0, "")] {
        let (base, _seen) = stub(vec![(200, REVIEWER), (status, body)]);
        let (_dir, env) = caller(&base);
        let (code, out, err) = run(&env, &["--json", "mr", "approve", "mr-4", "--head", HEAD]);
        assert_eq!(code, 0, "{status}: {err}");
        let answer: Value = serde_json::from_str(&out).unwrap();
        assert!(answer["drafts_note"].is_string(), "{status}: {out}");
    }
}

#[test]
fn a_count_that_never_answers_gives_up_well_before_the_request_timeout() {
    let (base, _seen) = stub(vec![(200, REVIEWER), (HANG, ""), (200, "[]")]);
    let (_dir, env) = caller(&base);
    let started = std::time::Instant::now();
    let (code, out, err) = run(&env, &["mr", "approve", "mr-4", "--head", HEAD]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("note: could not read your unsent drafts"), "{out}");
    assert!(started.elapsed() < crate::http::TIMEOUT / 2, "{:?}", started.elapsed());
}

#[test]
fn with_drafts_sends_the_ids_read_just_before() {
    for (argv, verdict) in [
        (
            vec!["mr", "approve", "mr-4", "--head", HEAD, "--with-drafts"],
            "approve",
        ),
        (
            vec!["mr", "request-changes", "mr-4", "--head", HEAD, "--with-drafts", "fix"],
            "request_changes",
        ),
    ] {
        let (base, seen) = stub(vec![(200, DRAFTS), (200, REVIEWER)]);
        let (_dir, env) = caller(&base);
        let (code, out, err) = run(&env, &argv);
        assert_eq!(code, 0, "{err}");
        assert!(out.contains("sent 2 draft comment(s)"), "{out}");
        let all = calls(&seen);
        assert_eq!(all.len(), 2, "{all:?}");
        assert_eq!(all[0].0, DRAFTS_PATH);
        assert_eq!(all[1].1["verdict"], verdict);
        assert_eq!(all[1].1["draft_ids"], json!(["d1", "d2"]));
        assert_eq!(all[1].1["model"], "from-env");
    }
}

#[test]
fn with_drafts_and_a_failed_read_sends_no_verdict() {
    for (status, body) in [
        (404, "404 page not found"),
        (403, "forbidden"),
        (500, "boom"),
        (200, "{}"),
        (0, ""),
    ] {
        for argv in [
            vec!["mr", "approve", "mr-4", "--head", HEAD, "--with-drafts"],
            vec!["mr", "send-drafts", "mr-4", "body"],
        ] {
            let (base, seen) = stub(vec![(status, body), (200, REVIEWER)]);
            let (_dir, env) = caller(&base);
            let (code, out, err) = run(&env, &argv);
            assert_eq!(code, 1, "{status} {argv:?}: {out}{err}");
            assert_eq!(calls(&seen).len(), 1, "{status} {argv:?}");
        }
    }
}

#[test]
fn a_draft_gone_between_the_read_and_the_send_says_it_is_safe_to_run_again() {
    let (base, seen) = stub(vec![(200, DRAFTS), (409, MOVED_DRAFTS), (200, DRAFTS)]);
    let (_dir, env) = caller(&base);
    let (code, _, err) = run(&env, &["mr", "approve", "mr-4", "--head", HEAD, "--with-drafts"]);
    assert_eq!(code, 1);
    assert!(
        err.contains("nothing was sent") && err.contains("again is safe"),
        "{err}"
    );
    assert_eq!(calls(&seen).len(), 2, "no retry of its own");
}

#[test]
fn the_reviewer_flow_sends_its_drafts_with_review_pass() {
    let (base, seen) = stub(vec![
        (200, VIEW),
        (200, VIEW),
        (200, DRAFTS),
        (409, "the merge request moved on; review the new head"),
        (200, VIEW),
        (200, DRAFTS),
        (200, REVIEWER),
    ]);
    let (_dir, env) = caller(&base);
    let start = ["review", "start", "mr-4", "--agent", "core-reviewer", "--model", "opus"];
    assert_eq!(run(&env, &start).0, 0);
    let (code, out, _) = run(&env, &["--json", "review", "pass", "mr-4", "--with-drafts"]);
    assert_eq!(code, 122, "{out}");
    let (code, out, err) = run(&env, &["review", "pass", "mr-4", "--with-drafts"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("sent 2 draft comment(s)"), "{out}");
    let sent = calls(&seen).pop().unwrap().1;
    assert_eq!(
        sent,
        json!({ "verdict": "approve", "body": "", "head": HEAD, "model": "opus", "agent_type": "core-reviewer", "draft_ids": ["d1", "d2"] })
    );
}

#[test]
fn review_reject_takes_the_flag() {
    let (base, seen) = stub(vec![(200, VIEW), (200, VIEW), (200, DRAFTS), (200, REVIEWER)]);
    let (dir, env) = caller(&base);
    let start = ["review", "start", "mr-4", "--agent", "core-reviewer", "--model", "opus"];
    assert_eq!(run(&env, &start).0, 0);
    let file = dir.path.join("why.txt");
    std::fs::write(&file, "fix it").unwrap();
    let argv = [
        "review",
        "reject",
        "mr-4",
        "--with-drafts",
        "--body-file",
        file.to_str().unwrap(),
    ];
    let (code, _, err) = run(&env, &argv);
    assert_eq!(code, 0, "{err}");
    let sent = calls(&seen).pop().unwrap().1;
    assert_eq!(
        (sent["verdict"].as_str(), &sent["draft_ids"]),
        (Some("request_changes"), &json!(["d1", "d2"]))
    );
}

#[test]
fn send_drafts_is_the_comment_verdict() {
    let (base, seen) = stub(vec![(200, DRAFTS), (200, SILENT), (200, "[]"), (200, SILENT)]);
    let (_dir, env) = caller(&base);
    let (code, out, err) = run(&env, &["mr", "send-drafts", "mr-4"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "sent 2 draft comment(s)\n");
    let argv = [
        "mr",
        "send-drafts",
        "mr-4",
        "--head",
        HEAD,
        "--agent",
        "a",
        "--model",
        "m",
        "body",
    ];
    assert_eq!(run(&env, &argv).0, 0);
    let all = calls(&seen);
    assert_eq!(all.len(), 4, "no count after a send: {all:?}");
    assert_eq!(
        all[1].1,
        json!({ "verdict": "comment", "body": "", "head": "", "model": "from-env", "agent_type": "", "draft_ids": ["d1", "d2"] })
    );
    assert_eq!(
        all[3].1,
        json!({ "verdict": "comment", "body": "body", "head": HEAD, "model": "m", "agent_type": "a", "draft_ids": [] })
    );
}

#[test]
fn an_inherited_key_reads_and_sends_no_drafts() {
    let (base, seen) = stub(vec![]);
    let (dir, env) = caller(&base);
    let mut inherited = profile(&base);
    inherited.api_key_inherited = true;
    dir.store().save_profile("me", &inherited).unwrap();
    for argv in [
        vec!["mr", "drafts", "mr-4"],
        vec!["mr", "send-drafts", "mr-4"],
        vec!["mr", "comment", "mr-4", "--draft", "nit"],
    ] {
        assert_eq!(run(&env, &argv).0, 1, "{argv:?}");
    }
    assert!(calls(&seen).is_empty());
}
