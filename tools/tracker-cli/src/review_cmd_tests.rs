use serde_json::{json, Value};

use crate::auth::{self, Tokens};
use crate::config::{Env, Settings};
use crate::test_support::{profile, run, stub, Seen, TempDir};

const HEAD: &str = "888d6cd3c7d463487a1686905891b10e2911cc240d73365780debbe9a3d90f7c";
const MOVED: &str = "the merge request moved on; review the new head";

fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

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
    ]);
    (dir, env)
}

fn view() -> &'static str {
    leak(
        json!({ "merge_request": { "id": "mr-uuid", "source_head": HEAD, "state": "open" }, "reviewers": [], "comments": [], "next_cursor": "" }),
    )
}

const REVIEWER: &str = r#"{"handle":"Ann#0001","state":"approved","reviewed_head":"aaaa","rounds":1}"#;

fn body(seen: &Seen) -> Value {
    serde_json::from_str(&seen.body).unwrap()
}

#[test]
fn the_verdict_carries_the_head_review_start_saved() {
    let (base, seen) = stub(vec![
        (200, view()),
        (200, view()),
        (200, REVIEWER),
        (200, "[]"),
        (200, view()),
        (200, view()),
        (200, REVIEWER),
        (200, "[]"),
    ]);
    let (dir, env) = caller(&base);
    assert_eq!(
        run(
            &env,
            &["review", "start", "mr-4", "--agent", "core-reviewer", "--model", "opus"]
        )
        .0,
        0
    );
    let path = dir.store().review_path("me", "s1");
    assert!(std::fs::read_to_string(path).unwrap().contains(HEAD));
    let (code, out, err) = run(&env, &["review", "pass", "mr-4"]);
    assert_eq!(code, 0, "{out}{err}");
    let all: Vec<Seen> = seen.try_iter().collect();
    assert_eq!(
        body(&all[2]),
        json!({ "verdict": "approve", "body": "", "head": HEAD, "model": "opus", "agent_type": "core-reviewer" })
    );
    assert!(
        !std::fs::read_to_string(dir.store().review_path("me", "s1"))
            .unwrap()
            .contains(HEAD),
        "a verdict consumes the saved head"
    );
    assert_eq!(
        run(
            &env,
            &["review", "start", "mr-4", "--agent", "core-reviewer", "--model", "opus"]
        )
        .0,
        0
    );
    let _ = seen.try_iter().count();
    let file = dir.path.join("why.txt");
    std::fs::write(&file, "fix it").unwrap();
    let (code, out, err) = run(
        &env,
        &["review", "reject", "mr-4", "--body-file", file.to_str().unwrap()],
    );
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(
        body(&seen.try_iter().nth(1).unwrap()),
        json!({ "verdict": "request_changes", "body": "fix it", "head": HEAD, "model": "opus", "agent_type": "core-reviewer" })
    );
}

#[test]
fn a_moved_head_is_exit_122_naming_review_start() {
    let (base, _seen) = stub(vec![(200, view()), (200, view()), (409, MOVED)]);
    let (_dir, env) = caller(&base);
    assert_eq!(
        run(
            &env,
            &["review", "start", "mr-4", "--agent", "core-reviewer", "--model", "opus"]
        )
        .0,
        0
    );
    let (code, out, _) = run(&env, &["--json", "review", "pass", "mr-4"]);
    assert_eq!(code, 122, "{out}");
    assert!(
        out.contains("head-moved") && out.contains("tracker review start mr-4"),
        "{out}"
    );
}

#[test]
fn pass_without_start_is_a_usage_error_naming_review_start() {
    let (base, _seen) = stub(vec![(200, view())]);
    let (_dir, env) = caller(&base);
    let (code, _, err) = run(&env, &["review", "pass", "mr-4"]);
    assert_eq!(code, 2);
    assert!(err.contains("review start mr-4"), "{err}");
}

#[test]
fn an_alias_id_resolves_to_the_saved_head_and_a_second_pass_is_a_usage_error() {
    let (base, seen) = stub(vec![
        (200, view()),
        (200, view()),
        (200, REVIEWER),
        (200, "[]"),
        (200, view()),
    ]);
    let (_dir, env) = caller(&base);
    assert_eq!(
        run(
            &env,
            &[
                "review",
                "start",
                "mr-uuid",
                "--agent",
                "core-reviewer",
                "--model",
                "opus"
            ]
        )
        .0,
        0
    );
    let (code, out, err) = run(&env, &["review", "pass", "!4"]);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(body(&seen.try_iter().nth(2).unwrap())["head"], HEAD);
    let (code, _, err) = run(&env, &["review", "pass", "mr-uuid"]);
    assert_eq!(code, 2);
    assert!(err.contains("review start mr-uuid"), "{err}");
}

#[test]
fn reject_needs_a_body() {
    let (base, _seen) = stub(vec![]);
    let (_dir, env) = caller(&base);
    let (code, _, err) = run(&env, &["review", "reject", "mr-4"]);
    assert_eq!(code, 2);
    assert!(err.contains("--body-file"), "{err}");
}

#[test]
fn start_needs_an_agent_and_a_model() {
    let (base, seen) = stub(vec![]);
    let (_dir, env) = caller(&base);
    for argv in [
        vec!["review", "start", "mr-4"],
        vec!["review", "start", "mr-4", "--agent", "core-reviewer"],
        vec!["review", "start", "mr-4", "--model", "opus"],
        vec!["review", "start", "mr-4", "--agent", "a\nb", "--model", "opus"],
    ] {
        let (code, _, err) = run(&env, &argv);
        assert_eq!(code, 2, "{argv:?}: {err}");
    }
    assert!(seen.try_recv().is_err(), "no request before the flags are valid");
}

#[test]
fn tracker_model_stands_in_for_the_model_flag() {
    let (base, seen) = stub(vec![(200, view()), (200, view()), (200, REVIEWER)]);
    let (dir, _) = caller(&base);
    let env = Env::from_pairs(&[
        ("TRACKER_CONFIG_DIR", dir.path.to_str().unwrap()),
        ("TRACKER_SESSION_ID", "s1"),
        ("TRACKER_MODEL", "sonnet"),
    ]);
    assert_eq!(run(&env, &["review", "start", "mr-4", "--agent", "core-reviewer"]).0, 0);
    assert_eq!(run(&env, &["review", "pass", "mr-4"]).0, 0);
    let sent = body(&seen.try_iter().nth(2).unwrap());
    assert_eq!(
        (sent["model"].as_str(), sent["agent_type"].as_str()),
        (Some("sonnet"), Some("core-reviewer"))
    );
}

#[test]
fn pass_with_a_session_file_from_the_old_cli_is_refused_naming_review_start() {
    let (base, _seen) = stub(vec![]);
    let (dir, env) = caller(&base);
    let path = dir.store().review_path("me", "s1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"heads":{"mr-uuid":"aaaa"}}"#).unwrap();
    let (code, _, err) = run(&env, &["review", "pass", "mr-4"]);
    assert_eq!(code, 2);
    assert!(err.contains("--agent") && err.contains("--model"), "{err}");
}

#[test]
fn mr_comment_sends_the_started_identity_and_flags_override_it() {
    let (base, seen) = stub(vec![(200, view()), (201, r#"{"id":"c1"}"#), (201, r#"{"id":"c2"}"#)]);
    let (_dir, env) = caller(&base);
    assert_eq!(
        run(
            &env,
            &["review", "start", "mr-4", "--agent", "core-reviewer", "--model", "opus"]
        )
        .0,
        0
    );
    assert_eq!(run(&env, &["mr", "comment", "mr-4", "nit"]).0, 0);
    let all: Vec<Seen> = seen.try_iter().collect();
    let first = body(&all[1]);
    assert_eq!(
        (first["model"].as_str(), first["agent_type"].as_str()),
        (Some("opus"), Some("core-reviewer"))
    );
    assert_eq!(
        run(&env, &["mr", "comment", "mr-4", "--agent", "x", "--model", "m", "nit"]).0,
        0
    );
    let second = body(&seen.try_iter().next().unwrap());
    assert_eq!(
        (second["model"].as_str(), second["agent_type"].as_str()),
        (Some("m"), Some("x"))
    );
}

#[test]
fn mr_comment_without_a_session_sends_no_identity() {
    let (base, seen) = stub(vec![(201, r#"{"id":"c1"}"#)]);
    let (_dir, env) = caller(&base);
    assert_eq!(run(&env, &["mr", "comment", "mr-4", "nit"]).0, 0);
    let sent = body(&seen.try_iter().next().unwrap());
    assert_eq!(
        (sent["model"].as_str(), sent["agent_type"].as_str()),
        (Some(""), Some(""))
    );
}
