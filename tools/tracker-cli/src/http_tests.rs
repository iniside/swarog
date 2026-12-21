use std::time::Duration;

use super::*;
use crate::test_support::{profile, stub, TempDir};

const WAIT: Duration = Duration::from_secs(5);

fn session(dir: &TempDir, base: &str) -> Session {
    let store = dir.store();
    store.save_profile("me", &profile(base)).unwrap();
    let tokens = auth::Tokens {
        access_token: "access-1".into(),
        refresh_token: Some("refresh-1".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    let env = dir.env();
    Session::open(&Ctx {
        env: &env,
        json: false,
        profile: Some("me".into()),
        session: None,
        config_dir: None,
    })
    .unwrap()
}

#[test]
fn post_sends_the_key_the_bearer_and_a_json_body() {
    let (base, seen) = stub(vec![(200, r#"{"ok":true}"#)]);
    let dir = TempDir::new();
    let route = Route {
        wire: "tracker.comment",
        method: Method::Post,
        path: "/tracker/items/{key}/comments",
    };
    let got = session(&dir, &base)
        .call(&route, &[("key", "TRK 5/x")], Some(&json!({ "body": "hi" })))
        .unwrap();
    assert_eq!(got, json!({ "ok": true }));
    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.line, "POST /tracker/items/TRK%205%2Fx/comments HTTP/1.1");
    assert_eq!(seen.header("x-api-key"), Some("key-1"));
    assert_eq!(seen.header("authorization"), Some("Bearer access-1"));
    assert_eq!(seen.header("content-type"), Some("application/json"));
    assert_eq!(
        serde_json::from_str::<Value>(&seen.body).unwrap(),
        json!({ "body": "hi" })
    );
}

#[test]
fn get_sends_no_body() {
    let (base, seen) = stub(vec![(200, r#"[]"#)]);
    let dir = TempDir::new();
    let route = Route {
        wire: "accounts.listAgents",
        method: Method::Get,
        path: "/accounts/agents",
    };
    assert_eq!(session(&dir, &base).call(&route, &[], None).unwrap(), json!([]));
    let seen = seen.recv_timeout(WAIT).unwrap();
    assert_eq!(seen.line, "GET /accounts/agents HTTP/1.1");
    assert_eq!(seen.header("authorization"), Some("Bearer access-1"));
    assert_eq!(seen.header("content-type"), None);
    assert!(seen.body.is_empty());
}

#[test]
fn refusals_exit_1_with_the_body_text() {
    let message = "tracker: the item holds an unlapsed claim";
    for status in [401, 403, 409, 503] {
        let (base, _seen) = stub(vec![(status, "tracker: the item holds an unlapsed claim\n")]);
        let dir = TempDir::new();
        let route = Route {
            wire: "tracker.claim",
            method: Method::Post,
            path: "/tracker/items/{key}/claim",
        };
        let fail = session(&dir, &base)
            .call(&route, &[("key", "TRK-1")], None)
            .unwrap_err();
        assert_eq!(
            fail,
            Fail::Failed {
                status: Some(status),
                message: message.into()
            }
        );

        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(crate::report(&fail, false, &mut out, &mut err), 1);
        assert_eq!(
            (String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap()),
            (String::new(), format!("{message}\n"))
        );

        let (mut out, mut err) = (Vec::new(), Vec::new());
        assert_eq!(crate::report(&fail, true, &mut out, &mut err), 1);
        assert!(err.is_empty());
        let doc: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(doc, json!({ "error": { "status": status, "message": message } }));
    }
}

#[test]
fn no_answer_fails_without_a_status() {
    let base = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let dir = TempDir::new();
    let route = Route {
        wire: "tracker.ready",
        method: Method::Post,
        path: "/tracker/ready",
    };
    let fail = session(&dir, &base).call(&route, &[], None).unwrap_err();
    assert!(matches!(fail, Fail::Failed { status: None, .. }), "{fail:?}");
    assert_eq!(
        error_json(None, "m"),
        json!({ "error": { "status": null, "message": "m" } })
    );
}

#[test]
fn fill_path_fills_and_encodes_wildcards() {
    assert_eq!(
        fill_path("/tracker/projects/{id}/items", &[("id", "a b")]),
        "/tracker/projects/a%20b/items"
    );
    assert_eq!(fill_path("/tracker/ready", &[]), "/tracker/ready");
}

#[test]
#[should_panic(expected = "no wildcard takes")]
fn fill_path_refuses_an_unused_argument() {
    fill_path("/tracker/ready", &[("id", "x")]);
}
