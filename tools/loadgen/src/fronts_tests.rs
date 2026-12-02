use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;

use serde_json::json;

use super::*;

fn fronts(base: &str, used: &[Front]) -> Result<Fronts, String> {
    let config = FrontsConfig {
        http_base: base.to_string(),
        quic_addr: "127.0.0.1:9100".to_string(),
        server_name: "localhost".to_string(),
        ca: None,
    };
    Fronts::new(&config, used, Arc::new(Stats::new(used, &crate::mix::all_ops())))
}

/// Answers one HTTP request with `status` and `body`, and hands back the raw request it read.
fn canned(status: u16, body: &'static str) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut request = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let read = stream.read(&mut buf).expect("read");
            request.extend_from_slice(&buf[..read]);
            let text = String::from_utf8_lossy(&request).to_string();
            if let Some(end) = text.find("\r\n\r\n") {
                let length = text
                    .lines()
                    .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                if request.len() >= end + 4 + length || read == 0 {
                    break;
                }
            }
            if read == 0 {
                break;
            }
        }
        let response = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        stream.write_all(response.as_bytes()).expect("write");
        tx.send(String::from_utf8_lossy(&request).to_string()).expect("send");
    });
    (base, rx)
}

#[test]
fn the_declared_success_is_ok_with_its_body() {
    assert_eq!(classify_http(201, 201, r#"{"id":"c1"}"#), Outcome::Ok(json!({"id": "c1"})));
    assert_eq!(classify_http(204, 204, ""), Outcome::Ok(Value::Null));
}

#[test]
fn another_2xx_than_the_declared_success_is_not_ok() {
    assert_eq!(classify_http(201, 200, "{}"), Outcome::Failed(Failure::Http(200)));
}

#[test]
fn refusals_are_typed_by_status() {
    assert_eq!(classify_http(200, 429, "slow down"), Outcome::Failed(Failure::RateLimited));
    assert_eq!(classify_http(201, 409, "conflict"), Outcome::Failed(Failure::Http(409)));
    assert_eq!(classify_http(200, 503, ""), Outcome::Failed(Failure::Http(503)));
}

#[test]
fn a_success_body_that_is_not_json_is_a_transport_failure() {
    assert_eq!(classify_http(200, 200, "<html>"), Outcome::Failed(Failure::Transport));
}

#[test]
fn labels_follow_the_outcome_grammar() {
    let labels: Vec<String> = [
        Outcome::Ok(Value::Null),
        Outcome::Failed(Failure::Http(404)),
        Outcome::Failed(Failure::Domain("Conflict".to_string())),
        Outcome::Failed(Failure::Transport),
        Outcome::Failed(Failure::Timeout),
        Outcome::Failed(Failure::RateLimited),
        Outcome::Failed(Failure::ConnectFailed),
        Outcome::Failed(Failure::WsClosed(1008)),
    ]
    .iter()
    .map(Outcome::label)
    .collect();
    assert_eq!(
        labels,
        ["ok", "http_404", "domain_Conflict", "transport", "timeout", "rate_limited", "connect_failed", "ws_closed_1008"]
    );
}

#[test]
fn fill_path_moves_path_args_out_of_the_body() {
    let mut body = json!({"collection": "loadgen", "key": "save", "owner_id": ""});
    assert_eq!(fill_path("storage.get", "/storage/{collection}/{key}/get", &mut body), "/storage/loadgen/save/get");
    assert_eq!(body, json!({"owner_id": ""}));
    let mut body = json!({"edge_id": "e7"});
    assert_eq!(fill_path("friends.accept", "/friends/requests/{id}/accept", &mut body), "/friends/requests/e7/accept");
}

#[test]
#[should_panic(expected = "body has no \"notification_id\"")]
fn fill_path_refuses_a_body_without_the_path_arg() {
    fill_path("notifications.markRead", "/notifications/{id}/read", &mut json!({}));
}

#[test]
fn quic_and_ws_are_refused_until_step_2b() {
    for front in [Front::Quic, Front::Ws] {
        let err = fronts("http://127.0.0.1:1", &[Front::Http, front]).err().expect("refused");
        assert!(err.contains("not implemented yet"), "{err}");
        assert!(err.contains(front.name()), "{err}");
    }
    assert!(fronts("http://127.0.0.1:1", &[Front::Http]).is_ok());
}

#[test]
fn a_guest_session_parses_from_the_create_guest_body() {
    let body = json!({"player_id": "p", "token": "t", "refresh_token": "r", "access_expires_in_secs": 900, "device_secret": "s"});
    let session = Session::from_guest(&body).expect("session");
    assert_eq!(session, Session { token: "t".to_string(), refresh_token: "r".to_string(), access_expires_in_secs: 900 });
    assert_eq!(Session::from_guest(&json!({"token": "t"})), None);
}

#[tokio::test]
async fn an_http_player_call_routes_by_the_catalog_and_sends_its_bearer() {
    let (base, request) = canned(200, r#"{"version":2}"#);
    let fronts = fronts(&base, &[Front::Http]).expect("fronts");
    let mut conn = fronts.open(Front::Http).await.expect("open");
    conn.authenticate(Session { token: "tok".to_string(), refresh_token: String::new(), access_expires_in_secs: 900 });
    let outcome = conn.call("storage.put", crate::mix::storage_put_body(1, 2)).await;
    assert_eq!(outcome, Outcome::Ok(json!({"version": 2})));
    let request = request.recv().expect("request");
    assert!(request.starts_with("POST /storage/loadgen/save HTTP/1.1\r\n"), "{request}");
    let lower = request.to_ascii_lowercase();
    assert!(lower.contains("x-api-key: dev-key-client\r\n"), "{request}");
    assert!(lower.contains("authorization: bearer tok\r\n"), "{request}");
    let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).expect("body")).expect("json body");
    assert_eq!(body, json!({"value": "{\"write\":2}", "expected_version": 1, "acl": ""}));
}

#[tokio::test]
async fn an_anonymous_op_sends_no_bearer_and_a_get_sends_no_body() {
    let (base, request) = canned(200, "[]");
    let fronts = fronts(&base, &[Front::Http]).expect("fronts");
    let mut conn = fronts.open(Front::Http).await.expect("open");
    conn.authenticate(Session { token: "tok".to_string(), refresh_token: String::new(), access_expires_in_secs: 900 });
    assert_eq!(conn.call("leaderboard.topScores", Value::Null).await, Outcome::Ok(json!([])));
    let request = request.recv().expect("request").to_ascii_lowercase();
    assert!(request.starts_with("get /leaderboard http/1.1\r\n"), "{request}");
    assert!(!request.contains("authorization:"), "{request}");
    assert!(!request.contains("content-length:") || request.contains("content-length: 0"), "{request}");
}

#[tokio::test]
async fn a_refused_connection_is_connect_failed() {
    let base = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let fronts = fronts(&base, &[Front::Http]).expect("fronts");
    let mut conn = fronts.open(Front::Http).await.expect("open");
    assert_eq!(conn.call("accounts.me", Value::Null).await, Outcome::Failed(Failure::ConnectFailed));
}
