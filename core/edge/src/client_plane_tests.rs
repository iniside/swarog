use super::*;
use crate::frame::frame_bytes;
use crate::tls::DevCA;

use std::time::Duration;

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

/// A trivial client-plane server that echoes its payload — enough to keep an admitted
/// connection live while a test holds it open.
fn echo_server() -> ClientPlaneServer {
    let srv = ClientPlaneServer::new();
    srv.set_handler(Arc::new(|_method, _token, _key, payload| {
        Box::pin(async move { Ok(payload) })
    }));
    srv
}

/// Dials the client plane, bounding the attempt so a REFUSED connection (which quinn
/// surfaces as a connection error) can't hang the test. `Ok(Some)` = admitted,
/// `Ok(None)` = refused/failed, `Err` = the dial didn't resolve within the window.
async fn try_dial(addr: SocketAddr, trust: &TrustAnchor) -> Result<Option<ClientPlaneClient>, ()> {
    match tokio::time::timeout(
        Duration::from_secs(3),
        ClientPlaneClient::dial(addr, "localhost", trust),
    )
    .await
    {
        Ok(Ok(client)) => Ok(Some(client)),
        Ok(Err(_)) => Ok(None),
        Err(_) => Err(()),
    }
}

// Admission control: the global cap refuses a connection over the ceiling BEFORE the
// handshake, and releasing an admitted connection (RAII guard drop) frees a slot for a
// subsequent dial. with_conn_limits(2, 2): two live connections fill the global budget,
// a third is refused, and after dropping one a fourth is admitted within a bounded window.
#[tokio::test]
async fn client_plane_global_conn_cap_refuses_over_limit_and_frees_on_drop() {
    let ca = DevCA::generate().unwrap();
    let running = echo_server()
        .with_conn_limits(2, 2)
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let addr = running.local_addr();
    let trust = ca.trust_anchor();

    // Two admitted, held open — the global budget (2) is now full.
    let c1 = try_dial(addr, &trust).await.unwrap().expect("first dial admitted");
    let c2 = try_dial(addr, &trust).await.unwrap().expect("second dial admitted");

    // The third is over the global cap → refused (no handshake completes).
    assert!(
        try_dial(addr, &trust).await.unwrap().is_none(),
        "third dial must be refused while the global cap is full"
    );

    // Free one slot; the server-side guard drops once it notices the close.
    c1.close();
    drop(c1);

    // Poll-retry until the freed slot admits a fourth connection (bounded).
    let mut admitted = None;
    for _ in 0..50 {
        if let Some(c) = try_dial(addr, &trust).await.unwrap() {
            admitted = Some(c);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(admitted.is_some(), "a fourth dial must succeed after a slot is freed");

    drop(c2);
    drop(admitted);
    running.close();
}

// The per-IP cap is a distinct counter from the global one: with a generous global cap
// (10) but a per-IP cap of 1, the SECOND connection from the same loopback IP is refused
// even though the global budget is nowhere near full.
#[tokio::test]
async fn client_plane_per_ip_conn_cap_refuses_second_from_same_ip() {
    let ca = DevCA::generate().unwrap();
    let running = echo_server()
        .with_conn_limits(10, 1)
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let addr = running.local_addr();
    let trust = ca.trust_anchor();

    let c1 = try_dial(addr, &trust).await.unwrap().expect("first dial admitted");
    assert!(
        try_dial(addr, &trust).await.unwrap().is_none(),
        "second dial from the same IP must be refused by the per-IP cap"
    );

    drop(c1);
    running.close();
}

// Address-validation gate (anti-spoof admission): every FIRST Incoming from a fresh
// dial is UNVALIDATED, so the accept loop answers it with a stateless Retry and
// reserves NO slot; the dialer echoes the token and re-arrives validated, and only
// then is a slot taken. With BOTH caps at 1, admission of the retried dial proves the
// slot was reserved exactly once (a buggy pre-validation reservation would either trip
// the cap on the validated re-arrival or leak a phantom slot), and the follow-up
// refusal proves the validated connection genuinely holds it. A true off-path spoofed
// source cannot be forged at this level — quinn only surfaces an `Incoming` for a
// well-formed Initial, and a loopback dialer is on-path, so it always completes the
// Retry. That negative (spoof flood never consumes budget) rests on quinn's Retry
// semantics and is deferred to the live split assertions (Step 9a).
#[tokio::test]
async fn client_plane_dial_traverses_retry_gate_and_reserves_slot_exactly_once() {
    let ca = DevCA::generate().unwrap();
    let running = echo_server()
        .with_conn_limits(1, 1)
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let addr = running.local_addr();
    let trust = ca.trust_anchor();

    // Admitted despite caps of 1 — the unvalidated first Incoming reserved nothing.
    let client = try_dial(addr, &trust).await.unwrap().expect("retried dial admitted");
    let echoed = client.call("echo", None, None, br#"{"ping":1}"#).await.unwrap();
    assert_eq!(echoed, br#"{"ping":1}"#);

    // The single slot is held by the validated connection, so a second dial is refused.
    assert!(
        try_dial(addr, &trust).await.unwrap().is_none(),
        "second dial must be refused while the only slot is held"
    );

    drop(client);
    running.close();
}

// The serde(default) proof at the envelope level: a request with the token AND the
// api_key OMITTED — the shape every pre-key unauthenticated caller sends — must
// parse (it then fails the FRONT's key check as a domain 401, never as a malformed
// envelope here).
#[test]
fn omitted_token_and_api_key_envelope_parses() {
    let req: ClientPlaneRequest =
        serde_json::from_slice(br#"{"method":"leaderboard.top","payload":{"n":10}}"#).unwrap();
    assert_eq!(req.method, "leaderboard.top");
    assert_eq!(req.token, None);
    assert_eq!(req.api_key, None);
    assert_eq!(req.payload.get(), r#"{"n":10}"#);
}

#[test]
fn token_and_api_key_roundtrip_and_absent_fields_are_not_serialised() {
    let with = ClientPlaneRequest {
        method: "characters.create".into(),
        token: Some("dev-alice".into()),
        api_key: Some("dev-key-client".into()),
        payload: RawValue::from_string(r#"{"name":"hero"}"#.into()).unwrap(),
    };
    let bytes = serde_json::to_vec(&with).unwrap();
    let back: ClientPlaneRequest = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(back.token.as_deref(), Some("dev-alice"));
    assert_eq!(back.api_key.as_deref(), Some("dev-key-client"));
    assert_eq!(back.payload.get(), r#"{"name":"hero"}"#);

    let without = ClientPlaneRequest {
        method: "leaderboard.top".into(),
        token: None,
        api_key: None,
        payload: RawValue::from_string("null".into()).unwrap(),
    };
    let s = serde_json::to_string(&without).unwrap();
    assert!(!s.contains("token"), "absent token must not be serialised: {s}");
    assert!(!s.contains("api_key"), "absent api_key must not be serialised: {s}");
}

#[test]
fn request_limiter_shares_ip_and_isolates_connections() {
    let limits = ClientPlaneRequestLimits {
        per_ip_rps: 0.0,
        per_ip_burst: 2,
        per_conn_rps: 0.0,
        per_conn_burst: 1,
    };
    let disabled = RequestLimiter::new(limits);
    let ip = "127.0.0.1".parse().unwrap();
    let a = disabled.connect(ip);
    assert!(disabled.allow(ip, a.id));
    assert!(
        disabled.allow(ip, a.id),
        "zero rate disables that level even with a burst"
    );

    let limited = RequestLimiter::new(ClientPlaneRequestLimits {
        per_ip_rps: 1.0,
        per_ip_burst: 2,
        per_conn_rps: 1.0,
        per_conn_burst: 1,
    });
    let a = limited.connect(ip);
    let b = limited.connect(ip);
    assert!(limited.allow(ip, a.id));
    assert!(limited.allow(ip, b.id), "separate connection starts with its own token");
    assert!(
        !limited.allow(ip, a.id),
        "shared IP burst and connection burst are exhausted"
    );
}

#[test]
fn accepted_stream_keeps_connection_bucket_alive_after_loop_exits() {
    let limiter = RequestLimiter::new(ClientPlaneRequestLimits {
        per_ip_rps: 0.0,
        per_ip_burst: 0,
        per_conn_rps: 1.0,
        per_conn_burst: 1,
    });
    let ip = "127.0.0.1".parse().unwrap();
    let connection_loop_guard = limiter.connect(ip);

    // This clone is the ownership handed to an accepted stream before its task is
    // scheduled. The connection loop then closes/shuts down while the stream is
    // still gated before admission.
    let accepted_stream_guard = connection_loop_guard.clone();
    let connection_id = accepted_stream_guard.id;
    drop(connection_loop_guard);

    assert!(
        limiter.state.lock().unwrap().conns.contains_key(&connection_id),
        "accepted stream must retain its connection bucket after the loop exits"
    );
    let handler_calls = std::sync::atomic::AtomicUsize::new(0);
    if limiter.allow(ip, connection_id) {
        handler_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    assert_eq!(
        handler_calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "released accepted stream must be admitted and run its handler"
    );

    drop(accepted_stream_guard);
    assert!(
        !limiter.state.lock().unwrap().conns.contains_key(&connection_id),
        "the bucket is removed after the final accepted stream finishes"
    );
}

// --- Stream-grace tests (live QUIC over loopback), mirroring server_tests.rs ---
//
// An attacker-chosen keepalive resets the 30s idle timeout, so a peer that opens a
// stream but never completes a frame (or never drains the reply) would pin the
// stream task — its in-flight guard, RequestConnGuard clone and stream slot —
// forever. `serve_stream`/`respond` bound BOTH peer-controlled waits with the
// stream grace; these tests shrink it via the `set_stream_grace` test seam and
// prove the reap by watching `in_flight` — one guard per live connection task plus
// one per live stream task. The codebase never uses tokio paused time (real quinn
// timers don't advance under it) — the shrunk grace is the seam instead.

/// Polls until `in_flight` equals `want` (or fails after 2s) — the accept/reap path
/// runs in background tasks, so the count moves asynchronously.
async fn wait_in_flight(state: &Arc<ShutdownState>, want: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let got = state.in_flight_count();
        if got == want {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "in_flight never reached {want} (last seen {got})"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A raw quinn client on the client plane (server-cert-only trust): live keepalive
/// (defeats the idle reaper, the attacker's move) + a caller-chosen stream receive
/// window so a test can withhold flow-control credit for the response.
async fn raw_client_plane_conn(addr: SocketAddr, ca: &DevCA, window: u32) -> (quinn::Endpoint, quinn::Connection) {
    let qcc = QuicClientConfig::try_from(ca.trust_anchor().client_tls_public().unwrap()).unwrap();
    let mut endpoint = quinn::Endpoint::client(client_bind_addr(addr)).unwrap();
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_millis(500)));
    transport.stream_receive_window(quinn::VarInt::from_u32(window));
    let mut cfg = quinn::ClientConfig::new(Arc::new(qcc));
    cfg.transport_config(Arc::new(transport));
    endpoint.set_default_client_config(cfg);
    let conn = endpoint.connect(addr, "localhost").unwrap().await.unwrap();
    (endpoint, conn)
}

fn client_plane_envelope(method: &str, payload: &str) -> Vec<u8> {
    let req = ClientPlaneRequest {
        method: method.to_string(),
        token: None,
        api_key: None,
        payload: RawValue::from_string(payload.to_string()).unwrap(),
    };
    serde_json::to_vec(&req).unwrap()
}

// The INPUT half is bounded: a peer that opens a bidi stream and sends only a
// partial frame (with a live keepalive holding the connection open) has its stream
// task reaped after the grace — and the CONNECTION survives, so a well-formed call
// on the same connection still succeeds afterwards.
#[tokio::test]
async fn hung_request_read_is_reaped_after_grace() {
    let ca = DevCA::generate().unwrap();
    let mut srv = echo_server();
    srv.set_stream_grace(Duration::from_millis(200));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();

    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1024).await;
    // One connection task in flight.
    wait_in_flight(&running.shutdown, 1).await;

    // Open a stream and send 2 of the 4 length-prefix bytes, then stall forever.
    let (mut hung_send, _hung_recv) = conn.open_bi().await.unwrap();
    hung_send.write_all(&[0u8, 0]).await.unwrap();
    // The server accepted the stream: conn + stream = 2.
    wait_in_flight(&running.shutdown, 2).await;
    // ...and reaped it after the grace, while the connection stayed up.
    wait_in_flight(&running.shutdown, 1).await;

    // A well-formed call on the SAME connection still works.
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &client_plane_envelope("echo", r#"{"n":1}"#))
        .await
        .unwrap();
    send.finish().unwrap();
    let resp_bytes = read_frame_max(&mut recv, MAX_CLIENT_FRAME).await.unwrap();
    let resp: Response = serde_json::from_slice(&resp_bytes).unwrap();
    assert!(resp.ok, "connection must survive a single reaped stream");
    assert_eq!(resp.payload.unwrap().get(), r#"{"n":1}"#);

    conn.close(0u32.into(), b"bye");
    running.close();
}

// The end-of-stream read is inside the same grace: a peer that sends a whole request
// frame but never finishes the stream has its stream task reaped after the grace,
// the handler is never called and the frame's budget is returned.
#[tokio::test]
async fn unfinished_request_stream_is_reaped_after_grace() {
    let ca = DevCA::generate().unwrap();
    let g = Gated::new();
    let mut srv = gated_server(g.clone());
    // Long enough for assert_budget_free's 16 MiB to arrive within it, as in
    // request_waiting_for_budget_is_reaped_at_grace.
    srv.set_stream_grace(Duration::from_secs(2));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1 << 20).await;
    wait_in_flight(&running.shutdown, 1).await;

    // A whole 8 KiB frame, then no FIN: the stream stays open. 8 KiB is more than the
    // 4 KiB the 16 just-under-max requests of assert_budget_free leave over, so a
    // budget held by the reaped stream fails that check.
    let (mut hung_send, _hung_recv) = conn.open_bi().await.unwrap();
    write_frame(&mut hung_send, &sized_envelope("hold", 8 << 10))
        .await
        .unwrap();
    wait_in_flight(&running.shutdown, 2).await;
    // The reap comes at the grace, past wait_in_flight's own 2s deadline.
    bounded("the unfinished stream's reap", async {
        while running.shutdown.in_flight_count() != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(g.entered(), 0, "an unfinished request must not reach the handler");

    assert_budget_free(&conn, &g).await;

    conn.close(0u32.into(), b"bye");
    running.close();
}

// The OUTPUT half is bounded: a peer that sends a full request but never grants
// flow-control credit for the response (tiny stream receive window, never reads)
// pins the delivery — with a live keepalive defeating the idle reaper — and is
// reaped after the grace.
#[tokio::test]
async fn undrained_response_is_reaped_after_grace() {
    let ca = DevCA::generate().unwrap();
    // Response far larger than the client's 1 KiB stream receive window below.
    let big = format!("\"{}\"", "a".repeat(256 * 1024)).into_bytes();
    let mut srv = ClientPlaneServer::new();
    srv.set_handler(Arc::new(move |_method, _token, _key, _payload| {
        let big = big.clone();
        Box::pin(async move { Ok(big) })
    }));
    srv.set_stream_grace(Duration::from_millis(200));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();

    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1024).await;
    wait_in_flight(&running.shutdown, 1).await;

    let (mut send, _recv) = conn.open_bi().await.unwrap();
    write_frame(&mut send, &client_plane_envelope("big", "null"))
        .await
        .unwrap();
    send.finish().unwrap();

    // Stream accepted + handler dispatched; the delivery stalls on flow control...
    wait_in_flight(&running.shutdown, 2).await;
    // ...and the grace reaps it while the connection stays alive.
    wait_in_flight(&running.shutdown, 1).await;
    assert!(
        conn.close_reason().is_none(),
        "the connection itself must survive the stream reap"
    );

    conn.close(0u32.into(), b"bye");
    running.close();
}

// The rate-denied EARLY-RETURN path is bounded too: its `respond` call site shares
// the one timeout in `respond`, so a denied peer that withholds ALL flow-control
// credit (zero stream receive window — even the tiny denial reply cannot be
// written) is reaped after the grace instead of pinning the stream task on
// `write_frame`/`stopped()`. The handler-call count proves the second stream took
// the denied path, not the dispatch path.
#[tokio::test]
async fn rate_denied_response_is_reaped_after_grace() {
    let ca = DevCA::generate().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    // Per-connection budget of ONE request; refill slow enough (0.01/s) that the
    // second request cannot re-earn a token within the test window.
    let mut srv = ClientPlaneServer::new().with_request_limits(0.0, 0, 0.01, 1);
    srv.set_handler(Arc::new(move |_method, _token, _key, payload| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move { Ok(payload) })
    }));
    srv.set_stream_grace(Duration::from_millis(200));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();

    // ZERO receive window: the server cannot write even one response byte.
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 0).await;
    wait_in_flight(&running.shutdown, 1).await;

    // First request: admitted, dispatched, then its response delivery stalls on the
    // zero window — reaped after the grace (the main-response call site).
    let (mut s1, _r1) = conn.open_bi().await.unwrap();
    write_frame(&mut s1, &client_plane_envelope("echo", r#"{"n":1}"#))
        .await
        .unwrap();
    s1.finish().unwrap();
    wait_in_flight(&running.shutdown, 2).await;
    wait_in_flight(&running.shutdown, 1).await;

    // Second request: DENIED by the per-conn bucket; the denial reply also cannot
    // be delivered — the rate-denied call site is reaped after the grace too.
    let (mut s2, _r2) = conn.open_bi().await.unwrap();
    write_frame(&mut s2, &client_plane_envelope("echo", r#"{"n":2}"#))
        .await
        .unwrap();
    s2.finish().unwrap();
    wait_in_flight(&running.shutdown, 2).await;
    wait_in_flight(&running.shutdown, 1).await;

    assert_eq!(
        calls.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the second stream must have taken the rate-denied path, not dispatch"
    );
    assert!(
        conn.close_reason().is_none(),
        "the connection itself must survive both reaps"
    );

    conn.close(0u32.into(), b"bye");
    running.close();
}

// Pin the client plane's timing/size invariants: the production stream grace stays
// at the documented 30s (twin of server_tests::edge_timing_invariants — the two
// planes' consts are deliberately separate, so each plane pins its own).
#[test]
fn client_plane_timing_invariants() {
    assert_eq!(CLIENT_STREAM_GRACE, Duration::from_secs(30));
    assert_eq!(MAX_CLIENT_BIDI_STREAMS, 128);
    assert_eq!(CLIENT_CONN_RECEIVE_WINDOW as usize, 16 * MAX_CLIENT_FRAME);
    assert_eq!(CLIENT_CONN_BYTE_BUDGET, 16 * MAX_CLIENT_FRAME);
    assert_eq!(CLIENT_STREAM_RECEIVE_WINDOW, 64 * 1024);
    // The listener's transport carries the caps; the leading space keeps the
    // connection window's match from hitting the stream window's field.
    let cfg = format!("{:?}", client_plane_transport_config());
    assert!(cfg.contains("max_concurrent_bidi_streams: 128,"), "{cfg}");
    assert!(cfg.contains(" stream_receive_window: 65536,"), "{cfg}");
    assert!(
        cfg.contains(&format!(" receive_window: {},", 16 * MAX_CLIENT_FRAME)),
        "{cfg}"
    );
}

#[tokio::test]
async fn request_denial_is_exact_and_handler_is_not_called() {
    let ca = DevCA::generate().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    // per_conn_rps 0.01 (burst 1): the first call spends the one token; refilling a
    // second at 0.01/s would take ~100s, far beyond the two back-to-back calls, so the
    // second is denied deterministically with no dependence on the real gap staying
    // under a refill window. (0.0 would DISABLE the limiter — see client_plane.rs:372's
    // `per_conn_rps > 0.0` gate — which is why the sibling test at :360 also uses 0.01.)
    let srv = ClientPlaneServer::new().with_request_limits(0.0, 0, 0.01, 1);
    srv.set_handler(Arc::new(move |_method, _token, _key, payload| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move { Ok(payload) })
    }));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();
    let client = ClientPlaneClient::dial(running.local_addr(), "localhost", &ca.trust_anchor())
        .await
        .unwrap();
    assert!(client.call("echo", None, None, br#"{}"#).await.is_ok());
    let err = client.call("echo", None, None, br#"{}"#).await.unwrap_err();
    assert!(err.to_string().contains("client request rate limit exceeded"));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    running.close();
}

/// An admitted client connection sits in the client ledger's live set while it serves
/// (so a scrape counts its current stats) and leaves it when the server's connection
/// task ends. The server's graceful shutdown waits for that task, whose `ConnEnd` drop
/// does the move, so no clock is raced. The connection is found by the client's own
/// port, which this test holds bound throughout, so no other test's connection matches.
#[tokio::test]
async fn client_plane_connection_is_live_in_the_quic_ledger_until_it_ends() {
    use crate::quic_metrics::{ledger, Role};
    let ca = DevCA::generate().unwrap();
    let running = echo_server()
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let client = ClientPlaneClient::dial(running.local_addr(), "localhost", &ca.trust_anchor())
        .await
        .unwrap();
    assert!(client.call("echo", None, None, br#"{}"#).await.is_ok());
    let port = client._endpoint.local_addr().unwrap().port();
    assert!(
        ledger(Role::Client).live_remote_ports().contains(&port),
        "served connection is not live"
    );

    client.close();
    running.shutdown(Duration::from_secs(30)).await;
    assert!(
        !ledger(Role::Client).live_remote_ports().contains(&port),
        "ended connection is still live"
    );
    drop(client);
}

/// A client-plane dial to a bound UDP socket that never answers must end in `Error::Connect`
/// once `DIAL_DEADLINE` elapses — not wait out quinn's idle timeout, and not be
/// reported as a handshake failure.
#[tokio::test]
async fn client_plane_dial_to_silent_socket_times_out_as_connect_within_the_deadline() {
    let silent = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = silent.local_addr().unwrap();
    let ca = DevCA::generate().unwrap();
    let headroom = Duration::from_secs(10);

    let started = std::time::Instant::now();
    let res = tokio::time::timeout(
        crate::client::DIAL_DEADLINE + headroom,
        ClientPlaneClient::dial(addr, "localhost", &ca.trust_anchor()),
    )
    .await
    .expect("dial must be bounded by DIAL_DEADLINE, not by the outer hang guard");
    let elapsed = started.elapsed();

    match res {
        Err(Error::Connect(text)) => assert!(text.contains("timed out"), "{text}"),
        other => panic!("expected Error::Connect on a dial timeout, got {:?}", other.err()),
    }
    assert!(
        elapsed >= crate::client::DIAL_DEADLINE,
        "the dial failed after {elapsed:?}, before the deadline: it was not a deadline timeout"
    );
    drop(silent);
}

// --- Per-connection byte budget (live QUIC over loopback) ---

/// Handler state for the budget tests: `hold` calls block on `gate` (counting
/// entries and peak concurrency), `fail` calls return an error, `len` replies with
/// the payload length.
struct Gated {
    entered: std::sync::atomic::AtomicUsize,
    inside: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
    gate: tokio::sync::Semaphore,
    entry: tokio::sync::Notify,
}

impl Gated {
    fn new() -> Arc<Self> {
        Arc::new(Gated {
            entered: Default::default(),
            inside: Default::default(),
            peak: Default::default(),
            gate: tokio::sync::Semaphore::new(0),
            entry: tokio::sync::Notify::new(),
        })
    }

    fn entered(&self) -> usize {
        self.entered.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn wait_entered(&self, want: usize) {
        loop {
            let entry = self.entry.notified();
            if self.entered() >= want {
                return;
            }
            entry.await;
        }
    }
}

/// A client-plane server with the [`Gated`] handler and the request rate limits off, so a
/// burst of calls on one connection is limited by the budget alone.
fn gated_server(g: Arc<Gated>) -> ClientPlaneServer {
    let srv = ClientPlaneServer::new().with_request_limits(0.0, 0, 0.0, 0);
    srv.set_handler(Arc::new(move |method, _token, _key, payload| {
        let g = g.clone();
        Box::pin(async move {
            use std::sync::atomic::Ordering::SeqCst;
            match method.as_str() {
                "fail" => Err("handler failed".into()),
                "hold" => {
                    let now = g.inside.fetch_add(1, SeqCst) + 1;
                    g.peak.fetch_max(now, SeqCst);
                    g.entered.fetch_add(1, SeqCst);
                    g.entry.notify_waiters();
                    g.gate.acquire().await.unwrap().forget();
                    g.inside.fetch_sub(1, SeqCst);
                    Ok(b"{}".to_vec())
                }
                _ => Ok(payload.len().to_string().into_bytes()),
            }
        })
    }));
    srv
}

/// A request envelope of exactly `len` bytes.
fn sized_envelope(method: &str, len: usize) -> Vec<u8> {
    let overhead = client_plane_envelope(method, r#""""#).len();
    let env = client_plane_envelope(method, &format!("\"{}\"", "a".repeat(len - overhead)));
    assert_eq!(env.len(), len);
    env
}

/// A request just under one max frame: 16 fit the budget at once, 17 do not.
fn big_envelope(method: &str) -> Vec<u8> {
    let env = sized_envelope(method, MAX_CLIENT_FRAME - 256);
    assert!(16 * env.len() <= CLIENT_CONN_BYTE_BUDGET && 17 * env.len() > CLIENT_CONN_BYTE_BUDGET);
    env
}

/// One call on its own stream; `None` when the server reset the stream.
async fn raw_call(conn: quinn::Connection, req: Vec<u8>) -> Option<Response> {
    let (mut send, mut recv) = conn.open_bi().await.ok()?;
    write_frame(&mut send, &req).await.ok()?;
    send.finish().ok()?;
    let bytes = read_frame_max(&mut recv, MAX_CLIENT_FRAME).await.ok()?;
    Some(serde_json::from_slice(&bytes).unwrap())
}

fn spawn_calls(conn: &quinn::Connection, req: &[u8], n: usize) -> Vec<tokio::task::JoinHandle<Option<Response>>> {
    (0..n)
        .map(|_| tokio::spawn(raw_call(conn.clone(), req.to_vec())))
        .collect()
}

async fn join_ok(calls: Vec<tokio::task::JoinHandle<Option<Response>>>) {
    for call in calls {
        let resp = call.await.unwrap().expect("the call must get a reply");
        assert!(resp.ok, "{:?}", resp.error);
    }
}

/// Hang guard: a leaked or missing permit shows up as a wait that never ends.
async fn bounded<F: std::future::Future>(what: &str, f: F) -> F::Output {
    tokio::time::timeout(Duration::from_secs(60), f)
        .await
        .unwrap_or_else(|_| panic!("{what} never finished"))
}

/// The whole budget is free: 16 just-under-max requests are inside the handler at once.
async fn assert_budget_free(conn: &quinn::Connection, g: &Arc<Gated>) {
    let before = g.entered();
    let calls = spawn_calls(conn, &big_envelope("hold"), 16);
    bounded("16 concurrent requests filling the budget", g.wait_entered(before + 16)).await;
    g.gate.add_permits(16);
    bounded("the released requests", join_ok(calls)).await;
}

// More request bytes than the budget on one connection: all succeed, and at most 16
// just-under-max bodies are held at once — the 17th waits for an earlier one.
#[tokio::test]
async fn requests_over_the_byte_budget_wait_and_all_succeed() {
    let ca = DevCA::generate().unwrap();
    let g = Gated::new();
    let running = gated_server(g.clone())
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1 << 20).await;

    let calls = spawn_calls(&conn, &big_envelope("hold"), 17);
    bounded("16 requests entering the handler", g.wait_entered(16)).await;
    g.gate.add_permits(17);
    bounded("the 17 requests", join_ok(calls)).await;
    assert_eq!(g.entered(), 17);
    assert_eq!(
        g.peak.load(std::sync::atomic::Ordering::SeqCst),
        16,
        "the budget admits 16 bodies at once"
    );

    conn.close(0u32.into(), b"bye");
    running.close();
}

// A request that waits for budget past the grace is reaped without ever being read
// (it never reaches the handler), the connection keeps serving, and every permit
// is back once the holders finish.
#[tokio::test]
async fn request_waiting_for_budget_is_reaped_at_grace() {
    let ca = DevCA::generate().unwrap();
    let g = Gated::new();
    let mut srv = gated_server(g.clone());
    srv.set_stream_grace(Duration::from_secs(2));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1 << 20).await;

    let holders = spawn_calls(&conn, &big_envelope("hold"), 16);
    bounded("16 requests entering the handler", g.wait_entered(16)).await;
    let waiter = raw_call(conn.clone(), big_envelope("hold"));
    tokio::select! {
        resp = waiter => assert!(resp.is_none(), "the over-budget request must be reset, got {resp:?}"),
        _ = g.wait_entered(17) => panic!("the over-budget request was read and dispatched"),
    }
    assert_eq!(g.entered(), 16);

    g.gate.add_permits(16);
    bounded("the holders", join_ok(holders)).await;
    assert_budget_free(&conn, &g).await;

    conn.close(0u32.into(), b"bye");
    running.close();
}

// A handler error releases its request's budget.
#[tokio::test]
async fn handler_error_returns_the_budget() {
    let ca = DevCA::generate().unwrap();
    let g = Gated::new();
    let running = gated_server(g.clone())
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1 << 20).await;

    for call in spawn_calls(&conn, &big_envelope("fail"), 16) {
        let resp = bounded("a failing call", call)
            .await
            .unwrap()
            .expect("the call must get a reply");
        assert!(!resp.ok);
        assert_eq!(resp.error.as_deref(), Some("handler failed"));
    }
    assert_budget_free(&conn, &g).await;

    conn.close(0u32.into(), b"bye");
    running.close();
}

// A request of exactly MAX_CLIENT_FRAME bytes still arrives whole through the 64 KiB
// stream receive window.
#[tokio::test]
async fn max_frame_request_crosses_the_stream_window() {
    let ca = DevCA::generate().unwrap();
    let g = Gated::new();
    let running = gated_server(g.clone())
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1 << 20).await;

    let req = sized_envelope("len", MAX_CLIENT_FRAME);
    let overhead = client_plane_envelope("len", r#""""#).len();
    let resp = bounded("the max-frame call", raw_call(conn.clone(), req))
        .await
        .expect("a reply");
    assert!(resp.ok, "{:?}", resp.error);
    assert_eq!(
        resp.payload.unwrap().get(),
        (MAX_CLIENT_FRAME - overhead + 2).to_string()
    );

    conn.close(0u32.into(), b"bye");
    running.close();
}

// A normal call reads each stream to its end on both sides, so neither side stops a
// receive half: over N calls through the production client the client connection
// sends and receives no STOP_SENDING and no RESET_STREAM. Each call's STOP_SENDING
// would be queued when its `recv` drops and goes out ahead of the next request's
// data, so at least the first N - 1 calls are counted when the loop ends.
#[tokio::test]
async fn client_plane_calls_send_no_stop_sending_or_reset() {
    let ca = DevCA::generate().unwrap();
    let running = echo_server()
        .listen(loopback(), ca.server_tls_public().unwrap())
        .unwrap();
    let client = ClientPlaneClient::dial(running.local_addr(), "localhost", &ca.trust_anchor())
        .await
        .unwrap();
    for i in 0..8 {
        let payload = format!("{i}");
        assert_eq!(
            client.call("echo", None, None, payload.as_bytes()).await.unwrap(),
            payload.as_bytes()
        );
    }
    let stats = client.connection().stats();
    assert_eq!(stats.frame_tx.stop_sending, 0, "client sent STOP_SENDING");
    assert_eq!(stats.frame_rx.stop_sending, 0, "client received STOP_SENDING");
    assert_eq!(stats.frame_tx.reset_stream, 0, "client sent RESET_STREAM");
    assert_eq!(stats.frame_rx.reset_stream, 0, "client received RESET_STREAM");
    client.close();
    running.close();
}

// A request with one byte after its frame is malformed: the server never dispatches
// it and sends no reply, and the connection keeps serving well-formed calls.
#[tokio::test]
async fn request_with_trailing_byte_is_rejected() {
    let ca = DevCA::generate().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    let srv = ClientPlaneServer::new();
    srv.set_handler(Arc::new(move |_method, _token, _key, payload| {
        seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async move { Ok(payload) })
    }));
    let running = srv.listen(loopback(), ca.server_tls_public().unwrap()).unwrap();
    let (_endpoint, conn) = raw_client_plane_conn(running.local_addr(), &ca, 1 << 20).await;

    let mut req = frame_bytes(&client_plane_envelope("echo", "1")).unwrap();
    req.push(0);
    let (mut send, mut recv) = conn.open_bi().await.unwrap();
    send.write_all(&req).await.unwrap();
    send.finish().unwrap();
    let reply = bounded("the rejected request", read_frame_max(&mut recv, MAX_CLIENT_FRAME)).await;
    assert!(reply.is_err(), "a request with a trailing byte got a reply");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);

    let resp = bounded(
        "a well-formed call",
        raw_call(conn.clone(), client_plane_envelope("echo", "2")),
    )
    .await;
    assert!(resp.expect("a reply").ok);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    conn.close(0u32.into(), b"bye");
    running.close();
}

// A response with one byte after its frame is an error at the production client.
// The server is a bare quinn endpoint with the client-plane TLS that answers one call with
// a valid ok envelope plus a trailing byte.
#[tokio::test]
async fn response_with_trailing_byte_is_an_error() {
    let ca = DevCA::generate().unwrap();
    let qsc = QuicServerConfig::try_from(ca.server_tls_public().unwrap().server_config()).unwrap();
    let endpoint = quinn::Endpoint::server(quinn::ServerConfig::with_crypto(Arc::new(qsc)), loopback()).unwrap();
    let addr = endpoint.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let conn = endpoint.accept().await.unwrap().await.unwrap();
        let (mut send, mut recv) = conn.accept_bi().await.unwrap();
        read_frame_max(&mut recv, MAX_CLIENT_FRAME).await.unwrap();
        let mut resp = frame_bytes(&serde_json::to_vec(&ok_response(b"1".to_vec())).unwrap()).unwrap();
        resp.push(0);
        send.write_all(&resp).await.unwrap();
        send.finish().unwrap();
        let _ = send.stopped().await;
        conn.closed().await;
    });
    let client = ClientPlaneClient::dial(addr, "localhost", &ca.trust_anchor())
        .await
        .unwrap();
    let err = bounded("the call", client.call("echo", None, None, b"1"))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Stream(_)), "{err}");
    client.close();
    bounded("the raw server", server).await.unwrap();
}
