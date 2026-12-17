use std::time::Duration;

use super::*;
use crate::test_support::{profile, run, stub, TempDir};

const WAIT: Duration = Duration::from_secs(5);
const TOKENS: &str =
    r#"{"access_token":"access-9","token_type":"Bearer","expires_in":900,"refresh_token":"refresh-9"}"#;
const PENDING: &str = r#"{"error":"authorization_pending"}"#;

fn code(interval: u64) -> DeviceCode {
    DeviceCode {
        device_code: "dev-code-1".into(),
        user_code: "ABCD-EFGH".into(),
        verification_uri: "http://issuer/device".into(),
        verification_uri_complete: None,
        expires_in: 600,
        interval,
    }
}

fn form(body: &str) -> Vec<String> {
    let mut form: Vec<String> = body.split('&').map(str::to_string).collect();
    form.sort();
    form
}

#[test]
fn authorize_asks_under_the_profiles_client_id() {
    let answer = r#"{"device_code":"d","user_code":"ABCD-EFGH","verification_uri":"http://i/device","verification_uri_complete":"http://i/device?user_code=ABCD-EFGH","expires_in":600,"interval":5}"#;
    let (base, seen) = stub(vec![(200, answer)]);
    let got = authorize(&http::client().unwrap(), &profile(&base)).unwrap();
    assert_eq!((got.user_code.as_str(), got.interval), ("ABCD-EFGH", 5));
    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.line, "POST /accounts/oidc/device_authorization HTTP/1.1");
    assert_eq!(seen.body, "client_id=tracker-cli");
}

#[test]
fn a_refused_authorization_fails_with_the_servers_text() {
    let (base, _seen) = stub(vec![(400, r#"{"error":"unauthorized_client"}"#)]);
    let fail = authorize(&http::client().unwrap(), &profile(&base)).unwrap_err();
    assert_eq!(
        fail,
        Fail::Failed {
            status: Some(400),
            message: r#"{"error":"unauthorized_client"}"#.into()
        }
    );
}

#[test]
fn pending_polls_on_and_slow_down_adds_five_seconds() {
    let (base, seen) = stub(vec![
        (400, PENDING),
        (400, r#"{"error":"slow_down"}"#),
        (400, PENDING),
        (200, TOKENS),
    ]);
    let mut slept = Vec::new();
    let tokens = poll(&http::client().unwrap(), &profile(&base), &code(5), &mut |d| {
        slept.push(d.as_secs())
    })
    .unwrap();
    assert_eq!(slept, [5, 5, 10, 10]);
    assert_eq!(
        (tokens.access_token.as_str(), tokens.refresh_token.as_deref()),
        ("access-9", Some("refresh-9"))
    );
    for _ in 0..4 {
        let seen = seen.recv_timeout(WAIT).unwrap();
        assert_eq!(seen.line, "POST /accounts/oidc/token HTTP/1.1");
        assert_eq!(
            form(&seen.body),
            [
                "client_id=tracker-cli",
                "device_code=dev-code-1",
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"
            ]
        );
    }
}

#[test]
fn an_expired_code_fails() {
    let (base, _seen) = stub(vec![(400, PENDING), (400, r#"{"error":"expired_token"}"#)]);
    let fail = poll(&http::client().unwrap(), &profile(&base), &code(0), &mut |_| {}).unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: Some(400), message } if message.contains("expired")),
        "{fail:?}"
    );
}

#[test]
fn a_denied_sign_in_fails() {
    let (base, _seen) = stub(vec![(400, r#"{"error":"access_denied"}"#)]);
    let fail = poll(&http::client().unwrap(), &profile(&base), &code(0), &mut |_| {}).unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: Some(400), message } if message.contains("denied")),
        "{fail:?}"
    );
}

#[test]
fn another_poll_error_fails_with_the_servers_text() {
    let (base, _seen) = stub(vec![(400, r#"{"error":"invalid_grant"}"#)]);
    let fail = poll(&http::client().unwrap(), &profile(&base), &code(0), &mut |_| {}).unwrap_err();
    assert_eq!(
        fail,
        Fail::Failed {
            status: Some(400),
            message: r#"{"error":"invalid_grant"}"#.into()
        }
    );
}

#[test]
fn a_lost_answer_doubles_the_interval_and_polls_on() {
    let (base, seen) = stub(vec![(0, ""), (503, "unavailable"), (400, PENDING), (200, TOKENS)]);
    let mut slept = Vec::new();
    let tokens = poll(&http::client().unwrap(), &profile(&base), &code(5), &mut |d| {
        slept.push(d.as_secs())
    })
    .unwrap();
    assert_eq!(slept, [5, 10, 20, 20]);
    assert_eq!(tokens.access_token, "access-9");
    for _ in 0..4 {
        assert_eq!(
            seen.recv_timeout(WAIT).unwrap().line,
            "POST /accounts/oidc/token HTTP/1.1"
        );
    }
}

#[test]
fn invalid_grant_after_a_lost_answer_says_the_answer_was_lost() {
    let (base, _seen) = stub(vec![(0, ""), (400, r#"{"error":"invalid_grant"}"#)]);
    let fail = poll(&http::client().unwrap(), &profile(&base), &code(0), &mut |_| {}).unwrap_err();
    assert_eq!(
        fail,
        Fail::Failed {
            status: Some(400),
            message: LOST_ANSWER.into()
        }
    );
}

#[test]
fn a_lost_answer_after_the_code_expired_fails_without_another_poll() {
    let (base, seen) = stub(vec![(0, ""), (200, TOKENS)]);
    let mut expired = code(0);
    expired.expires_in = 0;
    let fail = poll(&http::client().unwrap(), &profile(&base), &expired, &mut |_| {}).unwrap_err();
    assert!(
        matches!(&fail, Fail::Failed { status: None, message } if message.starts_with("no answer from")),
        "{fail:?}"
    );
    assert!(seen.recv_timeout(WAIT).is_ok());
    assert!(
        seen.recv_timeout(Duration::from_millis(200)).is_err(),
        "polled again after the code expired"
    );
}

#[test]
fn login_prints_the_code_and_stores_the_tokens_in_the_chosen_profile() {
    let answer = r#"{"device_code":"d","user_code":"WXYZ-1234","verification_uri":"http://i/device","verification_uri_complete":"http://i/device?user_code=WXYZ-1234","expires_in":600,"interval":0}"#;
    let (base, _seen) = stub(vec![(200, answer), (400, PENDING), (200, TOKENS)]);
    let dir = TempDir::new();
    let store = dir.store();
    store.save_profile("me", &profile(&base)).unwrap();
    store.save_profile("other", &profile(&base)).unwrap();
    let (code, out, err) = run(&dir.env(), &["--profile", "me", "login"]);
    assert_eq!(code, 0, "{err}");
    assert!(
        err.contains("http://i/device") && err.contains("WXYZ-1234") && err.contains("?user_code=WXYZ-1234"),
        "{err}"
    );
    assert_eq!(out.trim(), "profile `me` logged in");
    assert_eq!(
        auth::load(&store, "me", auth::Slot::Main)
            .unwrap()
            .unwrap()
            .access_token,
        "access-9"
    );
    assert!(auth::load(&store, "other", auth::Slot::Main).unwrap().is_none());
    assert!(!store.lock_path("me").exists());
}

#[test]
fn logout_removes_the_lore_slot_too() {
    let dir = TempDir::new();
    let store = dir.store();
    let tokens = Tokens {
        access_token: "a".into(),
        refresh_token: Some("r".into()),
        expires_at: auth::now_secs() + 900,
    };
    store.save_profile("me", &profile("http://127.0.0.1:1")).unwrap();
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    auth::save(&store, "me", auth::Slot::Lore, &tokens).unwrap();
    let (code, out, _) = run(&dir.env(), &["--profile", "me", "--json", "logout"]);
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({ "profile": "me", "logged_out": true })
    );
    assert!(!store.tokens_path("me").exists());
    assert!(!store.lore_tokens_path("me").exists());
    // Only a Lore slot held still counts as logged in.
    auth::save(&store, "me", auth::Slot::Lore, &tokens).unwrap();
    let (_, out, _) = run(&dir.env(), &["--profile", "me", "logout"]);
    assert_eq!(out.trim(), "profile `me` logged out");
    assert!(!store.lore_tokens_path("me").exists());
}

#[test]
fn logout_deletes_only_that_profiles_tokens() {
    let dir = TempDir::new();
    let store = dir.store();
    let tokens = Tokens {
        access_token: "a".into(),
        refresh_token: Some("r".into()),
        expires_at: auth::now_secs() + 900,
    };
    for name in ["me", "other"] {
        store.save_profile(name, &profile("http://127.0.0.1:1")).unwrap();
        auth::save(&store, name, auth::Slot::Main, &tokens).unwrap();
    }
    let (code, out, _) = run(&dir.env(), &["--profile", "me", "--json", "logout"]);
    assert_eq!(code, 0);
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        json!({ "profile": "me", "logged_out": true })
    );
    assert!(auth::load(&store, "me", auth::Slot::Main).unwrap().is_none());
    assert!(auth::load(&store, "other", auth::Slot::Main).unwrap().is_some());
    let (code, out, _) = run(&dir.env(), &["--profile", "me", "logout"]);
    assert_eq!((code, out.trim()), (0, "profile `me` was not logged in"));
}
