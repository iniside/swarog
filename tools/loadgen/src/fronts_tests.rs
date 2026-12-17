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
        api_key: "test-key".to_string(),
    };
    Fronts::new(&config, used, Arc::new(Stats::with_cells(crate::mix::cells(used))))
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
                    .find_map(|line| {
                        line.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + length || read == 0 {
                    break;
                }
            }
            if read == 0 {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).expect("write");
        tx.send(String::from_utf8_lossy(&request).to_string()).expect("send");
    });
    (base, rx)
}

#[test]
fn the_declared_success_is_ok_with_its_body() {
    assert_eq!(
        classify_http(201, 201, r#"{"id":"c1"}"#),
        Outcome::Ok(json!({"id": "c1"}))
    );
    assert_eq!(classify_http(204, 204, ""), Outcome::Ok(Value::Null));
}

#[test]
fn another_2xx_than_the_declared_success_is_not_ok() {
    assert_eq!(classify_http(201, 200, "{}"), Outcome::Failed(Failure::Http(200)));
}

#[test]
fn refusals_are_typed_by_status() {
    assert_eq!(
        classify_http(200, 429, "slow down"),
        Outcome::Failed(Failure::RateLimited)
    );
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
        Outcome::Failed(Failure::WsClosed("unauthorized".to_string())),
    ]
    .iter()
    .map(Outcome::label)
    .collect();
    assert_eq!(
        labels,
        [
            "ok",
            "http_404",
            "domain_Conflict",
            "transport",
            "timeout",
            "rate_limited",
            "connect_failed",
            "ws_closed_unauthorized"
        ]
    );
}

#[test]
fn fill_path_moves_path_args_out_of_the_body() {
    let mut body = json!({"collection": "loadgen", "key": "save", "owner_id": ""});
    assert_eq!(fill_path(route("storage.get"), &mut body), "/storage/loadgen/save/get");
    assert_eq!(body, json!({"owner_id": ""}));
    let mut body = json!({"edge_id": "e7"});
    assert_eq!(
        fill_path(route("friends.accept"), &mut body),
        "/friends/requests/e7/accept"
    );
}

/// The row's own `path_args` name the body field of each wildcard: an op no hand table knows
/// fills from its catalog row alone.
#[test]
fn fill_path_reads_the_rows_path_args() {
    let row = OpInfo {
        method: "things.rename",
        verb: "POST",
        path: "/things/{id}/owners/{owner}",
        auth: "user",
        success: 200,
        path_args: &[("owner_id", "owner"), ("thing_id", "id")],
    };
    let mut body = json!({"thing_id": "t1", "owner_id": "o2", "name": "x"});
    assert_eq!(fill_path(&row, &mut body), "/things/t1/owners/o2");
    assert_eq!(body, json!({"name": "x"}));
}

#[test]
#[should_panic(expected = "body has no \"notification_id\"")]
fn fill_path_refuses_a_body_without_the_path_arg() {
    fill_path(route("notifications.markRead"), &mut json!({}));
}

#[test]
#[should_panic(expected = "no path_args entry for {id}")]
fn fill_path_refuses_a_wildcard_the_row_does_not_map() {
    let row = OpInfo {
        method: "things.get",
        verb: "GET",
        path: "/things/{id}",
        auth: "none",
        success: 200,
        path_args: &[],
    };
    fill_path(&row, &mut json!({"id": "t1"}));
}

#[test]
fn every_front_opens_and_the_ws_front_refuses_tls() {
    assert!(fronts("http://127.0.0.1:1", &Front::ALL).is_ok());
    assert_eq!(ws_url("http://server:8080/").expect("ws url"), "ws://server:8080/push");
    let err = fronts("https://server", &[Front::Ws]).err().expect("refused");
    assert!(err.contains("http://"), "{err}");
    assert!(fronts("https://server", &[Front::Http]).is_ok());
}

#[test]
fn a_guest_session_parses_from_the_create_guest_body() {
    let body = json!({"user_id": "p", "token": "t", "refresh_token": "r", "access_expires_in_secs": 900, "device_secret": "s"});
    let session = Session::from_body(&body).expect("session");
    assert_eq!(
        session,
        Session {
            token: "t".to_string(),
            refresh_token: "r".to_string(),
            access_expires_in_secs: 900
        }
    );
    assert_eq!(Session::from_body(&json!({"token": "t"})), None);
}

#[tokio::test]
async fn an_http_user_call_routes_by_the_catalog_and_sends_its_bearer() {
    let (base, request) = canned(200, r#"{"version":2}"#);
    let fronts = fronts(&base, &[Front::Http]).expect("fronts");
    let mut conn = fronts.open(Front::Http).await.expect("open");
    conn.authenticate(&session("tok", "")).await.expect("authenticate");
    let outcome = conn.call("storage.put", crate::mix::storage_put_body(1, 2)).await;
    assert_eq!(outcome, Outcome::Ok(json!({"version": 2})));
    let request = request.recv().expect("request");
    assert!(
        request.starts_with("POST /storage/loadgen/save HTTP/1.1\r\n"),
        "{request}"
    );
    let lower = request.to_ascii_lowercase();
    assert!(lower.contains("x-api-key: test-key\r\n"), "{request}");
    assert!(lower.contains("authorization: bearer tok\r\n"), "{request}");
    let body: Value = serde_json::from_str(request.split("\r\n\r\n").nth(1).expect("body")).expect("json body");
    assert_eq!(
        body,
        json!({"value": "{\"write\":2}", "expected_version": 1, "acl": ""})
    );
}

#[tokio::test]
async fn an_anonymous_op_sends_no_bearer_and_a_get_sends_no_body() {
    let (base, request) = canned(200, "[]");
    let fronts = fronts(&base, &[Front::Http]).expect("fronts");
    let mut conn = fronts.open(Front::Http).await.expect("open");
    conn.authenticate(&session("tok", "")).await.expect("authenticate");
    assert_eq!(
        conn.call("leaderboard.topScores", Value::Null).await,
        Outcome::Ok(json!([]))
    );
    let request = request.recv().expect("request").to_ascii_lowercase();
    assert!(request.starts_with("get /leaderboard http/1.1\r\n"), "{request}");
    assert!(!request.contains("authorization:"), "{request}");
    assert!(
        !request.contains("content-length:") || request.contains("content-length: 0"),
        "{request}"
    );
}

#[tokio::test]
async fn a_refused_connection_is_connect_failed() {
    let base = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let fronts = fronts(&base, &[Front::Http]).expect("fronts");
    let mut conn = fronts.open(Front::Http).await.expect("open");
    assert_eq!(
        conn.call("accounts.me", Value::Null).await,
        Outcome::Failed(Failure::ConnectFailed)
    );
}

fn session(token: &str, refresh_token: &str) -> Session {
    Session {
        token: token.to_string(),
        refresh_token: refresh_token.to_string(),
        access_expires_in_secs: 900,
    }
}

#[test]
fn a_user_envelope_is_ok_only_on_status_ok() {
    assert_eq!(
        classify_envelope(json!({"status": "Ok", "value": {"id": "c1"}})),
        Outcome::Ok(json!({"id": "c1"}))
    );
    assert_eq!(classify_envelope(json!({"status": "Ok"})), Outcome::Ok(Value::Null));
    assert_eq!(
        classify_envelope(json!({"status": "Unauthorized", "err": "bad token"})),
        Outcome::Failed(Failure::Domain("Unauthorized".to_string()))
    );
    assert_eq!(
        classify_envelope(json!({"status": "Unavailable", "err": "rate limited"})),
        Outcome::Failed(Failure::RateLimited)
    );
    assert_eq!(
        classify_envelope(json!({"status": "Unavailable", "err": "invoke timed out"})),
        Outcome::Failed(Failure::Domain("Unavailable".to_string()))
    );
    assert_eq!(
        classify_envelope(json!({"value": 1})),
        Outcome::Failed(Failure::Transport)
    );
    assert_eq!(
        classify_envelope_bytes(br#"{"status":"Conflict"}"#),
        Outcome::Failed(Failure::Domain("Conflict".to_string()))
    );
    assert_eq!(
        classify_envelope_bytes(b"not json"),
        Outcome::Failed(Failure::Transport)
    );
}

#[test]
fn a_quic_transport_fault_is_transport_unless_rate_limited() {
    let limited = edge::Error::Remote("user request rate limit exceeded".to_string());
    assert_eq!(classify_quic_error(&limited), Failure::RateLimited);
    let malformed = edge::Error::Remote("edge: malformed user request envelope".to_string());
    assert_eq!(classify_quic_error(&malformed), Failure::Transport);
    assert_eq!(
        classify_quic_error(&edge::Error::Connection("closed".to_string())),
        Failure::Transport
    );
}

#[test]
fn an_op_without_arguments_invokes_with_an_empty_object() {
    assert_eq!(invoke_payload(Value::Null), b"{}".to_vec());
    assert_eq!(invoke_payload(json!({"a": 1})), br#"{"a":1}"#.to_vec());
}

#[test]
fn ws_frames_parse_by_type_and_a_close_says_whether_to_reconnect() {
    assert_eq!(parse_frame(r#"{"type":"ack","connection_id":42}"#), Frame::Ack);
    assert_eq!(
        parse_frame(r#"{"type":"message","hub":"party","topic":"party.state","payload":"e30="}"#),
        Frame::Push
    );
    assert_eq!(
        parse_frame(r#"{"type":"result","id":7,"response":{"status":"Ok","value":[1]}}"#),
        Frame::Result {
            id: 7,
            outcome: Outcome::Ok(json!([1]))
        }
    );
    assert_eq!(
        parse_frame(r#"{"type":"result","response":{"status":"Ok"}}"#),
        Frame::Other
    );
    assert_eq!(parse_frame(r#"{"type":"join","group":"g"}"#), Frame::Other);
    assert_eq!(parse_frame("not json"), Frame::Other);
    let expired = r#"{"type":"close","code":"session_expired","retryable":true,"reason":"session no longer valid"}"#;
    assert_eq!(
        parse_frame(expired),
        Frame::Close(WsClose {
            code: "session_expired".to_string(),
            retryable: true
        })
    );
    let shutdown = r#"{"type":"close","code":"shutdown","retryable":true,"reason":"server shutting down"}"#;
    assert_eq!(
        parse_frame(shutdown),
        Frame::Close(WsClose {
            code: "shutdown".to_string(),
            retryable: true
        })
    );
    let Frame::Close(refused) =
        parse_frame(r#"{"type":"close","code":"unauthorized","retryable":false,"reason":"unauthorized"}"#)
    else {
        panic!("a close frame");
    };
    assert!(!refused.retryable);
    assert_eq!(refused.failure().label(), "ws_closed_unauthorized");
}

#[tokio::test]
async fn ws_results_reach_their_caller_by_id_in_any_order_between_pushes() {
    let pending = Pending::default();
    let receivers: Vec<_> = (1..=3).map(|id| pending.register(id).expect("open")).collect();
    let frames = [
        r#"{"type":"result","id":3,"response":{"status":"Ok","value":"third"}}"#,
        r#"{"type":"message","hub":"notifications","topic":"notifications.new","payload":"e30="}"#,
        r#"{"type":"result","id":1,"response":{"status":"NotFound","err":"no party"}}"#,
        r#"{"type":"result","id":99,"response":{"status":"Ok"}}"#,
        r#"{"type":"message","hub":"party","topic":"party.state","payload":"e30="}"#,
        r#"{"type":"result","id":2,"response":{"status":"Ok","value":"second"}}"#,
    ];
    let pushes = frames.iter().filter(|frame| pending.dispatch(frame)).count();
    assert_eq!(pushes, 2);
    let mut outcomes = Vec::new();
    for receiver in receivers {
        outcomes.push(receiver.await.expect("answered"));
    }
    assert_eq!(
        outcomes,
        [
            Outcome::Failed(Failure::Domain("NotFound".to_string())),
            Outcome::Ok(json!("second")),
            Outcome::Ok(json!("third"))
        ]
    );
    assert_eq!(pending.closed(), None);
}

#[tokio::test]
async fn a_typed_close_fails_the_waiters_and_wins_over_the_protocol_close() {
    let pending = Pending::default();
    let waiter = pending.register(7).expect("open");
    pending
        .dispatch(r#"{"type":"close","code":"session_expired","retryable":true,"reason":"session no longer valid"}"#);
    pending.close(WsClose {
        code: "1000".to_string(),
        retryable: false,
    });
    assert!(waiter.await.is_err());
    let close = pending.closed().expect("closed");
    assert_eq!(
        close,
        WsClose {
            code: "session_expired".to_string(),
            retryable: true
        }
    );
    assert_eq!(pending.register(8).err(), Some(close));
}

#[test]
fn a_session_refreshes_at_eighty_percent_of_its_access_lifetime() {
    assert_eq!(session("t", "r").refresh_after(), Duration::from_secs(720));
    let short = Session {
        access_expires_in_secs: 10,
        ..session("t", "r")
    };
    assert_eq!(short.refresh_after(), Duration::from_secs(8));
    let start = Instant::now();
    let keeper = SessionKeeper::new(session("t", "r"), start);
    assert_eq!(keeper.refresh_at(), start + Duration::from_secs(720));
    assert!(!keeper.due(start + Duration::from_secs(719)));
    assert!(keeper.due(start + Duration::from_secs(720)));
    let no_grant = SessionKeeper::new(session("t", ""), start);
    assert!(!no_grant.due(start + Duration::from_secs(3600)));
}

#[test]
fn a_refresh_token_is_presented_once_and_the_rotated_one_replaces_it() {
    let start = Instant::now();
    let mut keeper = SessionKeeper::new(session("t1", "r1"), start);
    let late = start + Duration::from_secs(720);
    assert_eq!(keeper.take_refresh_token().as_deref(), Some("r1"));
    assert_eq!(keeper.take_refresh_token(), None);
    assert!(!keeper.due(late), "a consumed token is never due again");
    keeper.rotate(session("t2", "r2"), late);
    assert_eq!(keeper.session(), &session("t2", "r2"));
    assert_eq!(keeper.refresh_at(), late + Duration::from_secs(720));
    assert_eq!(keeper.take_refresh_token().as_deref(), Some("r2"));
    assert_eq!(keeper.take_refresh_token(), None);
}

#[test]
fn a_refresh_body_parses_as_a_session() {
    let body = json!({"user_id": "p", "token": "t2", "refresh_token": "r2", "access_expires_in_secs": 900});
    assert_eq!(Session::from_body(&body), Some(session("t2", "r2")));
}

type ServerSocket = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// Accepts one `/push` upgrade and answers the bearer and API key headers it carried.
#[allow(clippy::result_large_err)] // the closure's type is tungstenite's handshake callback
async fn ws_accept(listener: &tokio::net::TcpListener) -> (ServerSocket, String, String) {
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
    let (stream, _) = listener.accept().await.expect("accept");
    let (tx, rx) = mpsc::channel();
    let socket = tokio_tungstenite::accept_hdr_async(
        stream,
        move |request: &Request, response: Response| -> Result<Response, ErrorResponse> {
            let header = |name: &str| {
                request
                    .headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string()
            };
            tx.send((
                request.uri().path().to_string(),
                header("authorization"),
                header("x-api-key"),
            ))
            .expect("send");
            Ok(response)
        },
    )
    .await
    .expect("upgrade");
    let (path, bearer, api_key) = rx.recv().expect("headers");
    assert_eq!(path, "/push");
    (socket, bearer, api_key)
}

async fn next_invoke(socket: &mut ServerSocket) -> (i64, String) {
    loop {
        if let Message::Text(text) = socket.next().await.expect("frame").expect("read") {
            let frame: Value = serde_json::from_str(&text).expect("json");
            assert_eq!(frame["type"], "invoke");
            return (
                frame["id"].as_i64().expect("id"),
                frame["method"].as_str().expect("method").to_string(),
            );
        }
    }
}

async fn send(socket: &mut ServerSocket, frame: Value) {
    socket
        .send(Message::Text(frame.to_string().into()))
        .await
        .expect("send");
}

#[tokio::test]
async fn a_ws_user_binds_by_headers_reconnects_on_a_retryable_close_and_stops_on_a_refusal() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        let (mut first, bearer, api_key) = ws_accept(&listener).await;
        assert_eq!((bearer.as_str(), api_key.as_str()), ("Bearer a", "test-key"));
        send(&mut first, json!({"type": "ack", "connection_id": 1})).await;
        let (id, method) = next_invoke(&mut first).await;
        assert_eq!(method, "party.get");
        send(
            &mut first,
            json!({"type": "message", "hub": "party", "topic": "party.state", "payload": "e30="}),
        )
        .await;
        send(
            &mut first,
            json!({"type": "result", "id": id, "response": {"status": "Ok", "value": {"revision": 3}}}),
        )
        .await;
        next_invoke(&mut first).await;
        send(
            &mut first,
            json!({"type": "close", "code": "session_expired", "retryable": true, "reason": "session no longer valid"}),
        )
        .await;
        let _ = first.close(None).await;

        let (mut second, bearer, _) = ws_accept(&listener).await;
        assert_eq!(bearer, "Bearer a", "the reconnect carries the current token");
        send(&mut second, json!({"type": "ack", "connection_id": 2})).await;
        let (id, _) = next_invoke(&mut second).await;
        send(
            &mut second,
            json!({"type": "result", "id": id, "response": {"status": "Ok"}}),
        )
        .await;

        let (mut third, bearer, _) = ws_accept(&listener).await;
        assert_eq!(bearer, "Bearer b", "a refreshed session rebinds the socket");
        send(&mut third, json!({"type": "ack", "connection_id": 3})).await;
        next_invoke(&mut third).await;
        send(
            &mut third,
            json!({"type": "close", "code": "unauthorized", "retryable": false, "reason": "unauthorized"}),
        )
        .await;
        let _ = third.close(None).await;
        drop(second);
    });
    let fronts = fronts(&base, &[Front::Ws]).expect("fronts");
    let mut conn = fronts.open(Front::Ws).await.expect("open");
    conn.authenticate(&session("a", "r")).await.expect("bind");
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        Outcome::Ok(json!({"revision": 3}))
    );
    let closed = conn.call("party.get", Value::Null).await;
    assert_eq!(
        closed,
        Outcome::Failed(Failure::WsClosed("session_expired".to_string()))
    );
    assert_eq!(conn.call("party.get", Value::Null).await, Outcome::Ok(Value::Null));
    conn.authenticate(&session("b", "r2")).await.expect("rebind");
    let refused = Outcome::Failed(Failure::WsClosed("unauthorized".to_string()));
    assert_eq!(conn.call("party.get", Value::Null).await, refused);
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        refused,
        "a non-retryable close does not reconnect"
    );
    server.await.expect("server");
    let report = fronts.stats().report("gen", 1);
    let ws = report
        .fronts
        .iter()
        .find(|counters| counters.front == Front::Ws)
        .expect("ws counters");
    assert_eq!(
        (
            ws.connections,
            ws.reconnects_after_close,
            ws.session_rebinds,
            ws.redials
        ),
        (3, 1, 1, 0)
    );
    assert_eq!((ws.connect_failures_outside_calls, ws.push_messages), (0, 1));
}

#[tokio::test]
async fn a_dropped_ws_socket_redials_on_the_next_call_and_a_protocol_close_stays_final() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        let (mut first, _, _) = ws_accept(&listener).await;
        send(&mut first, json!({"type": "ack", "connection_id": 1})).await;
        next_invoke(&mut first).await;
        drop(first);

        let (mut second, _, _) = ws_accept(&listener).await;
        send(&mut second, json!({"type": "ack", "connection_id": 2})).await;
        let (id, _) = next_invoke(&mut second).await;
        send(
            &mut second,
            json!({"type": "result", "id": id, "response": {"status": "Ok"}}),
        )
        .await;
        next_invoke(&mut second).await;
        let _ = second.close(None).await;
        let redial = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
        assert!(redial.is_err(), "a protocol close is final and is not dialed again");
    });
    let fronts = fronts(&base, &[Front::Ws]).expect("fronts");
    let mut conn = fronts.open(Front::Ws).await.expect("open");
    conn.authenticate(&session("a", "r")).await.expect("bind");
    let dropped = Outcome::Failed(Failure::WsClosed("1006".to_string()));
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        dropped,
        "the call in flight fails with the drop"
    );
    assert_eq!(
        conn.final_close(),
        None,
        "a drop without a close frame does not end the user"
    );
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        Outcome::Ok(Value::Null),
        "the next call redials"
    );
    let closed = Outcome::Failed(Failure::WsClosed("1005".to_string()));
    assert_eq!(conn.call("party.get", Value::Null).await, closed);
    assert_eq!(
        conn.final_close(),
        Some(WsClose {
            code: "1005".to_string(),
            retryable: false
        })
    );
    assert_eq!(conn.call("party.get", Value::Null).await, closed);
    server.await.expect("server");
    let report = fronts.stats().report("gen", 1);
    let ws = report
        .fronts
        .iter()
        .find(|counters| counters.front == Front::Ws)
        .expect("ws counters");
    assert_eq!((ws.connections, ws.reconnects_after_close, ws.redials), (2, 1, 0));
}

#[tokio::test]
async fn a_ws_call_cut_off_by_its_timeout_forgets_its_waiter() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (done_tx, done_rx) = oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let (mut socket, _, _) = ws_accept(&listener).await;
        send(&mut socket, json!({"type": "ack", "connection_id": 1})).await;
        next_invoke(&mut socket).await;
        let _ = done_rx.await;
    });
    let fronts = fronts(&base, &[Front::Ws]).expect("fronts");
    let mut conn = fronts.open(Front::Ws).await.expect("open");
    conn.authenticate(&session("a", "r")).await.expect("bind");
    let cut = tokio::time::timeout(Duration::from_millis(200), conn.call("party.get", Value::Null)).await;
    assert!(cut.is_err(), "the server never answers");
    let Conn::Ws(ws) = &conn else { panic!("a WS conn") };
    let pending = &ws.link.as_ref().expect("still connected").pending;
    assert!(pending.lock().waiters.is_empty());
    let _ = done_tx.send(());
    server.await.expect("server");
}

#[tokio::test]
async fn a_failed_ws_connect_counts_once_outside_a_call_and_as_the_outcome_inside_one() {
    let base = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        format!("http://{}", listener.local_addr().expect("addr"))
    };
    let fronts = fronts(&base, &[Front::Ws]).expect("fronts");
    let mut conn = fronts.open(Front::Ws).await.expect("open");
    assert_eq!(conn.authenticate(&session("a", "r")).await, Err(Failure::ConnectFailed));
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        Outcome::Failed(Failure::ConnectFailed)
    );
    let report = fronts.stats().report("gen", 1);
    let ws = report
        .fronts
        .iter()
        .find(|counters| counters.front == Front::Ws)
        .expect("ws counters");
    assert_eq!((ws.connections, ws.connect_failures_outside_calls), (0, 1));
    assert_eq!(
        fronts.stats().failures(),
        1,
        "the call's own outcome is recorded by its caller"
    );
}

#[test]
fn a_failed_dial_counts_outside_calls_only_when_no_call_records_it() {
    for (dial, outside) in [
        (Dial::Open, 1),
        (Dial::Rebind, 1),
        (Dial::AfterClose, 0),
        (Dial::Redial, 0),
    ] {
        let counters = FrontCounters::default();
        dial.record(&counters, false);
        let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        assert_eq!(count(&counters.connect_failures_outside_calls), outside, "{dial:?}");
        assert_eq!(count(&counters.connections), 0, "{dial:?}");
    }
    for (dial, rebinds, after_close, redials) in [
        (Dial::Open, 0, 0, 0),
        (Dial::Rebind, 1, 0, 0),
        (Dial::AfterClose, 0, 1, 0),
        (Dial::Redial, 0, 0, 1),
    ] {
        let counters = FrontCounters::default();
        dial.record(&counters, true);
        let count = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        let got = (
            count(&counters.connections),
            count(&counters.session_rebinds),
            count(&counters.reconnects_after_close),
            count(&counters.redials),
        );
        assert_eq!(got, (1, rebinds, after_close, redials), "{dial:?}");
        assert_eq!(count(&counters.connect_failures_outside_calls), 0, "{dial:?}");
    }
}

#[tokio::test]
async fn a_final_close_at_the_handshake_ends_the_socket_and_a_retryable_one_does_not() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        let (mut first, _, _) = ws_accept(&listener).await;
        send(
            &mut first,
            json!({"type": "close", "code": "session_expired", "retryable": true, "reason": "again"}),
        )
        .await;
        let _ = first.close(None).await;
        let (mut second, _, _) = ws_accept(&listener).await;
        send(
            &mut second,
            json!({"type": "close", "code": "unauthorized", "retryable": false, "reason": "unauthorized"}),
        )
        .await;
        let _ = second.close(None).await;
        let redial = tokio::time::timeout(Duration::from_millis(300), listener.accept()).await;
        assert!(redial.is_err(), "a socket refused for good is not dialed again");
    });
    let fronts = fronts(&base, &[Front::Ws]).expect("fronts");
    let mut conn = fronts.open(Front::Ws).await.expect("open");
    let expired = Failure::WsClosed("session_expired".to_string());
    assert_eq!(conn.authenticate(&session("a", "r")).await, Err(expired));
    assert_eq!(
        conn.final_close(),
        None,
        "a retryable close at the handshake is not final"
    );
    let refused = Failure::WsClosed("unauthorized".to_string());
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        Outcome::Failed(refused.clone())
    );
    let close = WsClose {
        code: "unauthorized".to_string(),
        retryable: false,
    };
    assert_eq!(conn.final_close(), Some(close));
    assert_eq!(
        conn.call("party.get", Value::Null).await,
        Outcome::Failed(refused.clone())
    );
    assert_eq!(conn.authenticate(&session("b", "r2")).await, Err(refused));
    server.await.expect("server");
    let report = fronts.stats().report("gen", 1);
    let ws = report
        .fronts
        .iter()
        .find(|counters| counters.front == Front::Ws)
        .expect("ws counters");
    assert_eq!(
        (ws.connections, ws.connect_failures_outside_calls),
        (0, 1),
        "only the first dial was outside a call"
    );
}
