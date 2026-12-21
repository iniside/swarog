use std::sync::mpsc::Receiver;
use std::time::Duration;

use serde_json::Value;

use super::*;
use crate::config::Settings;
use crate::test_support::{profile, run, stub, Seen, TempDir};

const WAIT: Duration = Duration::from_secs(5);
const BOT: &str = r#"{"id":"agent-1","handle":"Bot#0001","display_name":"Bot","created_at":"2026-12-12T00:00:00Z","suspended":false,"suspended_by":"none"}"#;
const BOT_SUSPENDED: &str = r#"{"id":"agent-1","handle":"Bot#0001","display_name":"Bot","created_at":"2026-12-12T00:00:00Z","suspended":true,"suspended_by":"parent"}"#;
const LIST: &str = r#"[{"id":"agent-1","handle":"Bot#0001","display_name":"Bot","created_at":"2026-12-12T00:00:00Z","suspended":false}]"#;
const SESSION: &str =
    r#"{"user_id":"agent-1","token":"agent-access","refresh_token":"agent-refresh","access_expires_in_secs":900}"#;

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
        access_token: "parent-access".into(),
        refresh_token: Some("parent-refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    dir
}

fn next(seen: &Receiver<Seen>) -> (String, Value) {
    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.header("authorization"), Some("Bearer parent-access"));
    assert_eq!(seen.header("x-api-key"), Some("key-1"));
    let body = if seen.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&seen.body).unwrap()
    };
    (seen.line, body)
}

#[test]
fn create_posts_the_display_name() {
    let (base, seen) = stub(vec![(201, BOT)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["agent", "create", "Bot"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out.trim(), "agent Bot#0001 created: agent-1");
    assert_eq!(
        next(&seen),
        ("POST /accounts/agents HTTP/1.1".into(), json!({ "displayName": "Bot" }))
    );
}

#[test]
fn list_gets_without_a_body() {
    let (base, seen) = stub(vec![(200, LIST)]);
    let dir = caller(&base);
    let (code, out, _) = run(&dir.env(), &["--json", "agent", "list"]);
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap()["agents"][0]["id"],
        "agent-1"
    );
    assert_eq!(next(&seen), ("GET /accounts/agents HTTP/1.1".into(), Value::Null));
}

#[test]
fn disable_enable_and_delete_post_the_agent_id() {
    let cases = [
        ("disable", 200, BOT_SUSPENDED, "/accounts/agents/disable"),
        ("enable", 200, BOT, "/accounts/agents/enable"),
        ("delete", 204, "", "/accounts/agents/delete"),
    ];
    for (verb, status, answer, path) in cases {
        let (base, seen) = stub(vec![(status, answer)]);
        let dir = caller(&base);
        let (code, out, err) = run(&dir.env(), &["agent", verb, "agent-1"]);
        assert_eq!(code, 0, "{verb}: {err}");
        assert!(out.contains("agent-1"), "{verb}: {out}");
        assert_eq!(
            next(&seen),
            (format!("POST {path} HTTP/1.1"), json!({ "agentId": "agent-1" })),
            "{verb}"
        );
    }
}

#[test]
fn a_handle_is_resolved_through_the_list() {
    let (base, seen) = stub(vec![(200, LIST), (200, BOT_SUSPENDED)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["agent", "disable", "Bot#0001"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("(disabled)"), "{out}");
    assert_eq!(next(&seen).0, "GET /accounts/agents HTTP/1.1");
    assert_eq!(
        next(&seen),
        (
            "POST /accounts/agents/disable HTTP/1.1".into(),
            json!({ "agentId": "agent-1" })
        )
    );
}

#[test]
fn a_line_says_who_holds_the_suspension() {
    let agent = |suspended: bool, by: &str| -> Agent {
        let json = format!(
            r#"{{"id":"agent-1","handle":"Bot#0001","display_name":"Bot","suspended":{suspended},"suspended_by":"{by}"}}"#
        );
        serde_json::from_str(&json).unwrap()
    };
    let cases = [
        (agent(false, "none"), ""),
        (agent(true, "parent"), "  (disabled)"),
        (agent(true, "operator"), "  (suspended by an operator)"),
        (agent(true, "none"), "  (suspended)"),
    ];
    for (agent, suffix) in cases {
        assert_eq!(line(&agent), format!("agent-1  Bot#0001  Bot{suffix}"), "{agent:?}");
    }
}

#[test]
fn a_refusal_prints_the_servers_text() {
    let (base, _seen) = stub(vec![(403, "an agent cannot own agents")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["agent", "create", "Bot"]);
    assert_eq!((code, err.trim()), (1, "an agent cannot own agents"));
}

#[test]
fn a_session_lands_in_a_new_target_profile_never_the_callers() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller(&base);
    let store = dir.store();
    let (code, out, err) = run(
        &dir.env(),
        &["--json", "agent", "session", "agent-1", "--profile", "bot"],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({ "profile": "bot", "agent": "agent-1", "profile_created": true })
    );
    assert_eq!(
        next(&seen),
        (
            "POST /accounts/agents/session HTTP/1.1".into(),
            json!({ "agentId": "agent-1", "clientId": "tracker-cli" })
        )
    );

    let target = store.profile("bot").unwrap().unwrap();
    assert_eq!(
        (
            target.gateway.as_str(),
            target.api_key.as_str(),
            target.client_id.as_str()
        ),
        (base.as_str(), "key-1", "tracker-cli")
    );
    assert!(target.api_key_inherited, "the copied key must be flagged");
    let tokens = auth::load(&store, "bot", auth::Slot::Main).unwrap().unwrap();
    assert_eq!(
        (tokens.access_token.as_str(), tokens.refresh_token.as_deref()),
        ("agent-access", Some("agent-refresh"))
    );
    assert!(tokens.expires_at >= auth::now_secs() + 890);
    assert_eq!(
        auth::load(&store, "me", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "parent-access",
        "the caller's tokens changed"
    );
    assert_eq!(store.settings().unwrap().default_profile.as_deref(), Some("me"));
}

#[test]
fn a_new_target_profile_takes_the_callers_client_id() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller(&base);
    let store = dir.store();
    let mut me = profile(&base);
    me.client_id = "c_X".into();
    store.save_profile("me", &me).unwrap();
    let (code, _, err) = run(&dir.env(), &["agent", "session", "agent-1", "--profile", "bot"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(next(&seen).1, json!({ "agentId": "agent-1", "clientId": "c_X" }));
    assert_eq!(store.profile("bot").unwrap().unwrap().client_id, "c_X");
}

#[test]
fn a_session_for_an_existing_target_uses_its_client_id() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller(&base);
    let store = dir.store();
    let mut target = profile(&base);
    target.client_id = "other-cli".into();
    store.save_profile("bot", &target).unwrap();
    let (code, out, err) = run(
        &dir.env(),
        &["agent", "session", "agent-1", "--profile=bot", "--from", "me"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("created"), "{out}");
    assert_eq!(next(&seen).1, json!({ "agentId": "agent-1", "clientId": "other-cli" }));
    assert_eq!(
        auth::load(&store, "bot", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "agent-access"
    );
    assert_eq!(
        auth::load(&store, "me", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "parent-access"
    );
}

/// A config root whose `me` is logged in and whose `bot` already holds an older agent session.
fn caller_and_live_bot(base: &str) -> TempDir {
    let dir = caller(base);
    let store = dir.store();
    store.save_profile("bot", &profile(base)).unwrap();
    let old = Tokens {
        access_token: "old-access".into(),
        refresh_token: Some("old-refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "bot", auth::Slot::Main, &old).unwrap();
    dir
}

#[test]
fn a_target_holding_a_session_is_refused_before_any_request() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller_and_live_bot(&base);
    let (code, _, err) = run(&dir.env(), &["agent", "session", "agent-1", "--profile", "bot"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(
        seen.recv_timeout(Duration::from_millis(200)).is_err(),
        "the stub saw a request"
    );
    assert_eq!(
        auth::load(&dir.store(), "bot", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "old-access"
    );
}

#[test]
fn replace_mints_over_a_target_holding_a_session() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller_and_live_bot(&base);
    let (code, out, err) = run(
        &dir.env(),
        &["agent", "session", "agent-1", "--profile", "bot", "--replace"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(!out.contains("created"), "{out}");
    assert_eq!(next(&seen).0, "POST /accounts/agents/session HTTP/1.1");
    let tokens = auth::load(&dir.store(), "bot", auth::Slot::Main).unwrap().unwrap();
    assert_eq!(
        (tokens.access_token.as_str(), tokens.refresh_token.as_deref()),
        ("agent-access", Some("agent-refresh"))
    );
    assert_eq!(
        auth::load(&dir.store(), "me", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "parent-access"
    );
}

#[test]
fn a_session_into_the_calling_profile_is_refused_before_any_request() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["agent", "session", "agent-1", "--profile", "me"]);
    assert_eq!(code, 2, "{err}");
    let (code, _, _) = run(&dir.env(), &["agent", "session", "agent-1"]);
    assert_eq!(code, 2, "no target profile");
    assert!(seen.try_recv().is_err());
    assert_eq!(
        auth::load(&dir.store(), "me", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "parent-access"
    );
}

#[test]
fn a_target_on_another_gateway_is_refused_before_any_request() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = caller(&base);
    dir.store()
        .save_profile("bot", &profile("http://elsewhere.example"))
        .unwrap();
    let (code, _, err) = run(&dir.env(), &["agent", "session", "agent-1", "--profile", "bot"]);
    assert_eq!(code, 1, "{err}");
    assert!(seen.try_recv().is_err());
    assert!(auth::load(&dir.store(), "bot", auth::Slot::Main).unwrap().is_none());
}

const LORE_SESSION: &str =
    r#"{"user_id":"agent-1","token":"lore-access","refresh_token":"lore-refresh","access_expires_in_secs":900}"#;

#[test]
fn lore_client_stores_a_second_slot_and_leaves_the_main_one() {
    let (base, seen) = stub(vec![(201, SESSION), (201, LORE_SESSION)]);
    let dir = caller(&base);
    let store = dir.store();
    let (code, out, err) = run(
        &dir.env(),
        &[
            "--json",
            "agent",
            "session",
            "agent-1",
            "--profile",
            "bot",
            "--lore-client",
            "c_lore",
        ],
    );
    assert_eq!(code, 0, "{err}");
    assert_eq!(serde_json::from_str::<Value>(&out).unwrap()["lore_client_id"], "c_lore");
    assert_eq!(
        next(&seen),
        (
            "POST /accounts/agents/session HTTP/1.1".into(),
            json!({ "agentId": "agent-1", "clientId": "tracker-cli" })
        )
    );
    assert_eq!(
        next(&seen),
        (
            "POST /accounts/agents/session HTTP/1.1".into(),
            json!({ "agentId": "agent-1", "clientId": "c_lore" })
        )
    );

    let target = store.profile("bot").unwrap().unwrap();
    assert_eq!(
        (target.client_id.as_str(), target.lore_client_id.as_str()),
        ("tracker-cli", "c_lore")
    );
    let main = auth::load(&store, "bot", Slot::Main).unwrap().unwrap();
    assert_eq!(
        (main.access_token.as_str(), main.refresh_token.as_deref()),
        ("agent-access", Some("agent-refresh"))
    );
    let lore = auth::load(&store, "bot", Slot::Lore).unwrap().unwrap();
    assert_eq!(
        (lore.access_token.as_str(), lore.refresh_token.as_deref()),
        ("lore-access", Some("lore-refresh"))
    );
    assert!(store.lore_tokens_path("bot").ends_with("tokens/bot.lore.json"));
    assert!(auth::load(&store, "me", Slot::Lore).unwrap().is_none());
    assert_eq!(
        auth::load(&store, "me", Slot::Main).unwrap().unwrap().access_token,
        "parent-access"
    );
}

#[test]
fn without_lore_client_no_lore_slot_or_client_is_written() {
    let (base, _seen) = stub(vec![(201, SESSION)]);
    let dir = caller(&base);
    let store = dir.store();
    let (code, _, err) = run(&dir.env(), &["agent", "session", "agent-1", "--profile", "bot"]);
    assert_eq!(code, 0, "{err}");
    assert!(store.profile("bot").unwrap().unwrap().lore_client_id.is_empty());
    assert!(auth::load(&store, "bot", Slot::Lore).unwrap().is_none());
    assert!(!std::fs::read_to_string(store.profile_path("bot"))
        .unwrap()
        .contains("lore_client_id"));
}

#[test]
fn a_refused_lore_mint_writes_nothing() {
    let (base, _seen) = stub(vec![(201, SESSION), (403, "no such client")]);
    let dir = caller(&base);
    let store = dir.store();
    let (code, _, err) = run(
        &dir.env(),
        &[
            "agent",
            "session",
            "agent-1",
            "--profile",
            "bot",
            "--lore-client",
            "c_lore",
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(store.profile("bot").unwrap().is_none());
    assert!(auth::load(&store, "bot", Slot::Main).unwrap().is_none());
    assert!(auth::load(&store, "bot", Slot::Lore).unwrap().is_none());
}

fn live_lore_bot(base: &str) -> TempDir {
    let dir = caller(base);
    let store = dir.store();
    let mut bot = profile(base);
    bot.lore_client_id = "c_lore".into();
    store.save_profile("bot", &bot).unwrap();
    let old = Tokens {
        access_token: "old-lore".into(),
        refresh_token: Some("old-refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "bot", Slot::Lore, &old).unwrap();
    dir
}

#[test]
fn replace_without_lore_client_clears_a_held_lore_slot() {
    let (base, _seen) = stub(vec![(201, SESSION)]);
    let dir = live_lore_bot(&base);
    let store = dir.store();
    let (code, _, err) = run(
        &dir.env(),
        &["agent", "session", "agent-1", "--profile", "bot", "--replace"],
    );
    assert_eq!(code, 0, "{err}");
    assert!(auth::load(&store, "bot", Slot::Lore).unwrap().is_none());
    assert!(!store.lore_tokens_path("bot").exists());
    assert!(store.profile("bot").unwrap().unwrap().lore_client_id.is_empty());
    assert!(auth::load(&store, "bot", Slot::Main).unwrap().is_some());
}

#[test]
fn a_plain_session_is_refused_while_only_a_lore_slot_is_held() {
    let (base, seen) = stub(vec![(201, SESSION)]);
    let dir = live_lore_bot(&base);
    let (code, _, err) = run(&dir.env(), &["agent", "session", "agent-1", "--profile", "bot"]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(
        seen.recv_timeout(Duration::from_millis(200)).is_err(),
        "the stub saw a request"
    );
    assert_eq!(
        auth::load(&dir.store(), "bot", Slot::Lore)
            .unwrap()
            .unwrap()
            .access_token,
        "old-lore"
    );
}

#[test]
fn a_target_holding_a_lore_session_is_refused_without_replace() {
    let (base, seen) = stub(vec![(201, SESSION), (201, LORE_SESSION)]);
    let dir = caller(&base);
    let store = dir.store();
    let mut bot = profile(&base);
    bot.lore_client_id = "c_lore".into();
    store.save_profile("bot", &bot).unwrap();
    let old = Tokens {
        access_token: "old-lore".into(),
        refresh_token: Some("old-refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "bot", Slot::Lore, &old).unwrap();
    let (code, _, err) = run(
        &dir.env(),
        &[
            "agent",
            "session",
            "agent-1",
            "--profile",
            "bot",
            "--lore-client",
            "c_lore",
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("--replace"), "{err}");
    assert!(
        seen.recv_timeout(Duration::from_millis(200)).is_err(),
        "the stub saw a request"
    );
    let (code, _, err) = run(
        &dir.env(),
        &[
            "agent",
            "session",
            "agent-1",
            "--profile",
            "bot",
            "--lore-client",
            "c_other",
        ],
    );
    assert_eq!(code, 2, "{err}");
    assert_eq!(
        auth::load(&store, "bot", Slot::Lore).unwrap().unwrap().access_token,
        "old-lore"
    );
}
