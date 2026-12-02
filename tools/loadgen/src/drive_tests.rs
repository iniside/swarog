use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::mpsc;

use futures::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::fronts::{route, Failure};

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let vars: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name| vars.get(name).cloned()
}

#[test]
fn flags_parse_and_win_over_env() {
    let parsed = parse(
        &args("--http-base http://server:8080 --players 7 --think-ms 10 --fronts 100,0,0 --out-dir /out --api-key k1 --smoke"),
        &env(&[("LOADGEN_PLAYERS", "99"), ("LOADGEN_DURATION_SECS", "30"), ("HOSTNAME", "abc123")]),
    )
    .expect("parse");
    assert_eq!(parsed.http_base, "http://server:8080");
    assert_eq!(parsed.players, 7);
    assert_eq!(parsed.duration_secs, 30);
    assert_eq!(parsed.ramp_per_sec, 50);
    assert_eq!(parsed.think_ms, 10);
    assert_eq!(parsed.fronts, FrontRatio { http: 100, quic: 0, ws: 0 });
    assert_eq!(parsed.out_dir, PathBuf::from("/out"));
    assert!(parsed.smoke);
    assert_eq!(parsed.host, "abc123");
    assert_eq!(parsed.api_key, "k1");
}

#[test]
fn defaults_are_the_plan_defaults() {
    let parsed = parse(&[], &env(&[])).expect("parse");
    assert_eq!(parsed.fronts, FrontRatio { http: 40, quic: 30, ws: 30 });
    assert_eq!(parsed.think_ms, 2000);
    assert_eq!(parsed.host, "local");
    assert_eq!(parsed.api_key, "dev-key-client");
}

#[test]
fn bad_flags_are_refused() {
    assert!(parse(&args("--players"), &env(&[])).is_err());
    assert!(parse(&args("--players 0"), &env(&[])).is_err());
    assert!(parse(&args("--bogus 1"), &env(&[])).is_err());
    assert!(parse(&[], &env(&[("LOADGEN_RAMP_PER_SEC", "fast")])).is_err());
    assert!(FrontRatio::parse("40,30").is_err());
    assert!(FrontRatio::parse("0,0,0").is_err());
}

#[test]
fn assignment_keeps_the_ratio_on_every_prefix() {
    let ratio = FrontRatio { http: 40, quic: 30, ws: 30 };
    let fronts = ratio.assign(10);
    let count = |front| fronts.iter().filter(|f| **f == front).count();
    assert_eq!((count(Front::Http), count(Front::Quic), count(Front::Ws)), (4, 3, 3));
    assert_eq!(&fronts[..3], &[Front::Http, Front::Quic, Front::Ws]);
    assert!(FrontRatio { http: 1, quic: 0, ws: 0 }.assign(5).iter().all(|front| *front == Front::Http));
    assert_eq!(ratio.used(), Front::ALL.to_vec());
}

#[test]
fn players_pair_up_two_by_two() {
    let partners = partners(5);
    assert!(matches!(partners[0], Partner::Requester { .. }));
    assert!(matches!(partners[1], Partner::Accepter { .. }));
    assert!(matches!(partners[3], Partner::Accepter { .. }));
    assert!(matches!(partners[4], Partner::Alone));
}

#[test]
fn think_time_is_jittered_around_its_mean() {
    let think = Duration::from_millis(2000);
    assert_eq!(jittered(think, 0), Duration::from_millis(1000));
    assert_eq!(jittered(think, 1999), Duration::from_millis(2999));
    assert_eq!(jittered(Duration::ZERO, 5), Duration::ZERO);
}

#[test]
fn a_ramp_that_cannot_start_every_player_in_the_duration_is_refused() {
    let err = parse(&args("--players 101 --ramp-per-sec 10 --duration-secs 10"), &env(&[])).expect_err("refused");
    assert!(err.contains("--duration-secs 10"), "{err}");
    assert!(parse(&args("--players 100 --ramp-per-sec 10 --duration-secs 10"), &env(&[])).is_ok(), "the last player starts at 9.9 s");
    assert!(parse(&args("--players 101 --ramp-per-sec 10 --duration-secs 10 --smoke"), &env(&[])).is_ok());
}

#[test]
fn a_successful_storage_read_resyncs_the_expected_version() {
    let read = Outcome::Ok(json!({"collection": "loadgen", "key": "save", "version": 7}));
    assert_eq!(storage_version_after("storage.get", &read, 3), 7);
    assert_eq!(storage_version_after("storage.put", &Outcome::Ok(json!({"version": 4})), 3), 4);
    assert_eq!(storage_version_after("storage.get", &Outcome::Failed(Failure::Timeout), 3), 3);
    assert_eq!(storage_version_after("storage.list", &Outcome::Ok(json!({"version": 9})), 3), 3);
}

#[test]
fn smoke_fails_on_an_op_that_never_ran() {
    let ops = mix::all_ops();
    let stats = Stats::with_cells(mix::cells(&[Front::Http]));
    let ok = Outcome::Ok(Value::Null);
    for op in ops.iter().filter(|op| **op != "notifications.markRead") {
        stats.record(Front::Http, op, &ok, Duration::from_micros(1));
    }
    assert_eq!(stats.uncalled(), vec![(Front::Http, "notifications.markRead")]);
    assert!(!smoke_passed(&stats));
    stats.record(Front::Http, "notifications.markRead", &ok, Duration::from_micros(1));
    assert!(smoke_passed(&stats));
    stats.record(Front::Http, "friends.accept", &Outcome::Failed(Failure::Http(409)), Duration::from_micros(1));
    assert!(!smoke_passed(&stats));
}

#[tokio::test]
async fn the_report_counts_planned_started_and_set_up_players() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", closed.local_addr().expect("addr"));
    drop(closed);
    let out_dir = std::env::temp_dir().join(format!("loadgen-drive-test-{}", std::process::id()));
    let parsed = parse(
        &args(&format!("--http-base {base} --players 3 --ramp-per-sec 100 --duration-secs 5 --think-ms 0 --fronts 100,0,0 --out-dir {}", out_dir.display())),
        &env(&[("HOSTNAME", "counts")]),
    )
    .expect("parse");
    assert!(run(parsed).await.expect("run"));
    let path = out_dir.join("gen-counts.json");
    let report: GenReport = serde_json::from_slice(&std::fs::read(&path).expect("read report")).expect("decode report");
    let _ = std::fs::remove_dir_all(&out_dir);
    assert_eq!((report.players_planned, report.players_started, report.players_setup), (3, 3, 0));
}

/// Answers one HTTP request per response, in order, each on its own connection, and hands back
/// each raw request it read.
fn serve(responses: Vec<(u16, String)>) -> (String, mpsc::Receiver<String>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for (status, body) in responses {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let read = stream.read(&mut buf).expect("read");
                request.extend_from_slice(&buf[..read]);
                let text = String::from_utf8_lossy(&request).to_string();
                let complete = text.find("\r\n\r\n").is_some_and(|end| {
                    let length = text
                        .lines()
                        .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                        .unwrap_or(0);
                    request.len() >= end + 4 + length
                });
                if complete || read == 0 {
                    break;
                }
            }
            let response = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(response.as_bytes()).expect("write");
            let _ = tx.send(String::from_utf8_lossy(&request).to_string());
        }
    });
    (base, rx)
}

fn success(op: &str, body: &str) -> (u16, String) {
    (route(op).success, body.to_string())
}

fn fronts_for(base: &str, front: Front) -> Fronts {
    let config = FrontsConfig {
        http_base: base.to_string(),
        quic_addr: "127.0.0.1:9100".to_string(),
        server_name: "localhost".to_string(),
        ca: None,
        api_key: DEFAULT_API_KEY.to_string(),
    };
    Fronts::new(&config, &[front], Arc::new(Stats::with_cells(mix::cells(&[front])))).expect("fronts")
}

async fn player(fronts: &Fronts, front: Front, smoke: bool) -> Player {
    Player {
        conn: fronts.open(front).await.expect("open"),
        session: None,
        stats: Arc::clone(fronts.stats()),
        smoke,
        index: 0,
        deadline: Instant::now() + Duration::from_secs(20),
        storage_version: 0,
        writes: 0,
        rng: 1,
        ended: None,
        looping: false,
    }
}

fn op_count(report: &GenReport, op: &str) -> u64 {
    report.ops.iter().find(|row| row.op == op).map_or(0, |row| row.count)
}

#[tokio::test]
async fn a_storage_read_in_the_loop_resyncs_the_version_the_next_write_expects() {
    let (base, requests) = serve(vec![success("storage.get", r#"{"version":7}"#), success("storage.put", r#"{"version":8}"#)]);
    let fronts = fronts_for(&base, Front::Http);
    let mut player = player(&fronts, Front::Http, false).await;
    player.storage_version = 3;
    let read = mix::MIX
        .iter()
        .map(|entry| &entry.action)
        .find(|action| matches!(action, Action::Read { op: "storage.get", .. }))
        .expect("the mix reads storage.get");
    player.act(read).await;
    player.act(&Action::StoragePut).await;
    requests.recv().expect("get");
    let put = requests.recv().expect("put");
    let body: Value = serde_json::from_str(put.split("\r\n\r\n").nth(1).expect("body")).expect("json body");
    assert_eq!(body["expected_version"], 7);
    assert_eq!(player.storage_version, 8);
}

#[tokio::test]
async fn a_completed_setup_counts_a_set_up_player() {
    let guest = r#"{"token":"t","refresh_token":"r","access_expires_in_secs":900}"#;
    let (base, _requests) = serve(vec![
        success("accounts.createGuest", guest),
        success("characters.create", "{}"),
        success("storage.put", r#"{"version":1}"#),
    ]);
    let fronts = fronts_for(&base, Front::Http);
    let mut player = player(&fronts, Front::Http, false).await;
    let deadline = player.deadline;
    assert!(player.setup(&fronts, Partner::Alone, deadline).await);
    assert_eq!(fronts.stats().players_setup.load(Ordering::Relaxed), 1);
    assert_eq!(player.storage_version, 1);
}

#[tokio::test]
async fn only_loop_calls_count_in_the_throughput_windows() {
    let guest = r#"{"token":"t","refresh_token":"r","access_expires_in_secs":900}"#;
    let next = r#"{"token":"t2","refresh_token":"r2","access_expires_in_secs":900}"#;
    let (base, _requests) = serve(vec![
        success("accounts.createGuest", guest),
        success("characters.create", "{}"),
        success("storage.put", r#"{"version":1}"#),
        success(mix::REFRESH_OP, next),
        success("storage.put", r#"{"version":2}"#),
    ]);
    let fronts = fronts_for(&base, Front::Http);
    let mut player = player(&fronts, Front::Http, false).await;
    let deadline = player.deadline;
    assert!(player.setup(&fronts, Partner::Alone, deadline).await);
    assert!(fronts.stats().report("gen", 1).windows.is_empty(), "setup calls are not loop calls");
    player.looping = true;
    player.keep_session(true).await;
    assert!(fronts.stats().report("gen", 1).windows.is_empty(), "a refresh is not a loop call");
    player.act(&Action::StoragePut).await;
    let report = fronts.stats().report("gen", 1);
    let calls: Vec<(Front, u64, u64)> = report.windows.iter().map(|window| (window.front, window.calls, window.failures)).collect();
    assert_eq!(calls, [(Front::Http, 1, 0)]);
    assert_eq!(op_count(&report, "storage.put"), 2, "the op cell still holds the setup call");
}

#[tokio::test]
async fn a_smoke_player_polls_an_empty_inbox_until_a_row_arrives_then_marks_it_read() {
    let (base, requests) = serve(vec![
        success("notifications.list", r#"{"items":[]}"#),
        success("notifications.list", r#"{"items":[{"id":"n1"}]}"#),
        success("notifications.markRead", ""),
    ]);
    let fronts = fronts_for(&base, Front::Http);
    let mut player = player(&fronts, Front::Http, true).await;
    player.act(&Action::MarkNewestRead).await;
    let lines: Vec<String> = (0..3)
        .map(|_| requests.recv_timeout(Duration::from_secs(5)).expect("request").lines().next().unwrap_or("").to_string())
        .collect();
    assert!(lines[2].contains("n1"), "{lines:?}");
    let report = fronts.stats().report("gen", 1);
    assert_eq!((op_count(&report, "notifications.list"), op_count(&report, "notifications.markRead")), (2, 1));
    assert!(!fronts.stats().uncalled().contains(&(Front::Http, "notifications.markRead")));
}

#[tokio::test]
async fn a_final_ws_close_stops_the_player_and_is_recorded_once() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.expect("accept");
        let mut socket = tokio_tungstenite::accept_async(stream).await.expect("upgrade");
        socket.send(Message::Text(json!({"type": "ack", "connection_id": 1}).to_string())).await.expect("ack");
        while let Some(Ok(frame)) = socket.next().await {
            if frame.is_text() {
                break;
            }
        }
        let close = json!({"type": "close", "code": "unauthorized", "retryable": false, "reason": "unauthorized"});
        socket.send(Message::Text(close.to_string())).await.expect("close");
        let _ = socket.close(None).await;
    });
    let fronts = fronts_for(&base, Front::Ws);
    let mut player = player(&fronts, Front::Ws, false).await;
    let session = Session { token: "a".to_string(), refresh_token: "r".to_string(), access_expires_in_secs: 900 };
    player.conn.authenticate(&session).await.expect("bind");
    let refused = Outcome::Failed(Failure::WsClosed("unauthorized".to_string()));
    assert_eq!(player.call("party.get", Value::Null).await, refused);
    assert!(player.ended().is_some());
    assert_eq!(player.call("party.get", Value::Null).await, refused);
    server.await.expect("server");
    let stats = fronts.stats();
    let report = stats.report("gen", 1);
    assert_eq!(op_count(&report, "party.get"), 1, "the call that saw the close records it, and no later call is timed");
    let ws = report.fronts.iter().find(|counters| counters.front == Front::Ws).expect("ws counters");
    assert_eq!(ws.players_stopped_by_close, BTreeMap::from([("unauthorized".to_string(), 1)]));
    assert_eq!(stats.players_stopped(), 1);
    assert!(!smoke_passed(stats));
}

/// Answers one HTTP request on `listener` with `status` and `body`.
async fn answer_http(listener: &tokio::net::TcpListener, status: u16, body: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut stream, _) = listener.accept().await.expect("accept");
    let mut request = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let read = stream.read(&mut buf).await.expect("read");
        request.extend_from_slice(&buf[..read]);
        let text = String::from_utf8_lossy(&request).to_string();
        let complete = text.find("\r\n\r\n").is_some_and(|end| {
            let length = text
                .lines()
                .find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                .unwrap_or(0);
            request.len() >= end + 4 + length
        });
        if complete || read == 0 {
            break;
        }
    }
    let response = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(response.as_bytes()).await.expect("write");
}

const GUEST: &str = r#"{"token":"t","refresh_token":"r","access_expires_in_secs":900}"#;

fn ws_player_run(deadline: Instant) -> PlayerRun {
    PlayerRun { index: 0, front: Front::Ws, partner: Partner::Alone, deadline, smoke: false, think: Duration::ZERO }
}

#[tokio::test]
async fn a_player_whose_socket_closes_for_good_leaves_its_loop_before_the_deadline() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        answer_http(&listener, route("accounts.createGuest").success, GUEST).await;
        let (stream, _) = listener.accept().await.expect("accept");
        let mut socket = tokio_tungstenite::accept_async(stream).await.expect("upgrade");
        socket.send(Message::Text(json!({"type": "ack", "connection_id": 1}).to_string())).await.expect("ack");
        let mut answered = 0;
        while let Some(Ok(frame)) = socket.next().await {
            let Message::Text(text) = frame else { continue };
            let id = serde_json::from_str::<Value>(&text).expect("json")["id"].clone();
            if answered < 2 {
                let result = json!({"type": "result", "id": id, "response": {"status": "Ok", "value": {"version": 1}}});
                socket.send(Message::Text(result.to_string())).await.expect("result");
                answered += 1;
                continue;
            }
            let close = json!({"type": "close", "code": "unauthorized", "retryable": false, "reason": "unauthorized"});
            socket.send(Message::Text(close.to_string())).await.expect("close");
            let _ = socket.close(None).await;
            break;
        }
    });
    let fronts = Arc::new(fronts_for(&base, Front::Ws));
    let started = Instant::now();
    ws_player_run(started + Duration::from_secs(10)).run(Arc::clone(&fronts)).await;
    assert!(started.elapsed() < Duration::from_secs(5), "the loop ended at the final close, not at the deadline");
    server.await.expect("server");
    let stats = fronts.stats();
    assert_eq!(stats.players_setup.load(Ordering::Relaxed), 1, "the setup ran over the socket before the close");
    assert_eq!(stats.players_stopped(), 1);
    let report = stats.report("gen", 1);
    assert_eq!(op_count(&report, mix::WS_SETUP_GUEST), 1, "the WS player's guest is a setup cell, not an HTTP op");
    assert!(report.ops.iter().all(|op| op.front == Front::Ws));
}

#[tokio::test]
async fn a_final_close_at_the_handshake_counts_a_stopped_player() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = tokio::spawn(async move {
        answer_http(&listener, route("accounts.createGuest").success, GUEST).await;
        let (stream, _) = listener.accept().await.expect("accept");
        let mut socket = tokio_tungstenite::accept_async(stream).await.expect("upgrade");
        let close = json!({"type": "close", "code": "unauthorized", "retryable": false, "reason": "unauthorized"});
        socket.send(Message::Text(close.to_string())).await.expect("close");
        let _ = socket.close(None).await;
    });
    let fronts = Arc::new(fronts_for(&base, Front::Ws));
    ws_player_run(Instant::now() + Duration::from_secs(10)).run(Arc::clone(&fronts)).await;
    server.await.expect("server");
    let report = fronts.stats().report("gen", 1);
    let ws = report.fronts.iter().find(|counters| counters.front == Front::Ws).expect("ws counters");
    assert_eq!(ws.players_stopped_by_close, BTreeMap::from([("unauthorized".to_string(), 1)]));
    assert_eq!(ws.connect_failures_outside_calls, 1);
}

#[test]
fn only_an_outcome_that_proves_the_token_unspent_retries_a_refresh() {
    let retried = |failure: Failure| refresh_unconsumed(&Outcome::Failed(failure));
    assert!(retried(Failure::RateLimited));
    assert!(retried(Failure::ConnectFailed));
    for spent in [
        Failure::Http(401),
        Failure::Http(500),
        Failure::Domain("Unauthenticated".to_string()),
        Failure::Transport,
        Failure::Timeout,
        Failure::WsClosed("1006".to_string()),
    ] {
        assert!(!retried(spent.clone()), "{spent:?}");
    }
    assert!(!refresh_unconsumed(&Outcome::Ok(Value::Null)));
}

fn refresh_of(report: &GenReport) -> (u64, u64) {
    report.refresh.iter().find(|row| row.calls.front == Front::Http).map_or((0, 0), |row| (row.calls.count, row.retries))
}

#[tokio::test]
async fn a_rate_limited_refresh_is_retried_once_with_the_same_token() {
    let next = r#"{"token":"t2","refresh_token":"r2","access_expires_in_secs":900}"#;
    let (base, requests) = serve(vec![(429, String::new()), success(mix::REFRESH_OP, next)]);
    let fronts = fronts_for(&base, Front::Http);
    let mut player = player(&fronts, Front::Http, false).await;
    let first = Session { token: "t1".to_string(), refresh_token: "r1".to_string(), access_expires_in_secs: 900 };
    player.session = Some(SessionKeeper::new(first, Instant::now()));
    player.keep_session(true).await;
    for _ in 0..2 {
        let request = requests.recv_timeout(Duration::from_secs(5)).expect("request");
        assert!(request.contains(r#""refresh_token":"r1""#), "{request}");
    }
    assert_eq!(player.session.as_ref().expect("session").session().token, "t2");
    let report = fronts.stats().report("gen", 1);
    assert_eq!(refresh_of(&report), (2, 1));
    assert_eq!(op_count(&report, mix::REFRESH_OP), 0, "a refresh is not an op cell");
}

#[tokio::test]
async fn a_refused_refresh_is_not_retried() {
    let (base, _requests) = serve(vec![(401, String::new())]);
    let fronts = fronts_for(&base, Front::Http);
    let mut player = player(&fronts, Front::Http, false).await;
    let first = Session { token: "t1".to_string(), refresh_token: "r1".to_string(), access_expires_in_secs: 900 };
    player.session = Some(SessionKeeper::new(first, Instant::now()));
    player.keep_session(true).await;
    let keeper = player.session.as_ref().expect("session");
    assert_eq!((keeper.session().token.as_str(), keeper.session().refresh_token.as_str()), ("t1", ""));
    assert_eq!(refresh_of(&fronts.stats().report("gen", 1)), (1, 0));
}
