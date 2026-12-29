//! Tests for the HTTP passthrough: the pure prefix/origin/XFF helpers, and one
//! end-to-end proxy round-trip against a live upstream axum server (proving method +
//! path + headers are preserved, the body is relayed, `X-Forwarded-For` is extended,
//! and an unmatched prefix stays 404).

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Request, StatusCode};
use axum::routing::any;
use axum::Router;

use super::*;

/// Builds a table directly (bypassing env) for deterministic tests.
fn table(routes: &[(&str, &str)]) -> ProxyTable {
    let mut routes: Vec<(String, String)> = routes
        .iter()
        .map(|(p, o)| (p.to_string(), normalize_origin(o)))
        .collect();
    routes.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
    ProxyTable {
        routes,
        ..ProxyTable::from_routes(Vec::new())
    }
}

/// The origin production's matcher (`route_for`) picks for `path`, asserting it is an
/// HTTP route.
fn origin<'a>(t: &'a ProxyTable, path: &str) -> Option<&'a str> {
    t.route_for(path).map(|(_, origin, kind)| {
        assert_eq!(kind, RouteKind::Http, "{path}");
        origin
    })
}

// ---- pure helpers -----------------------------------------------------------

#[test]
fn origin_matches_prefix_and_subtree_not_sibling() {
    let t = table(&[("/admin", "127.0.0.1:8085")]);
    assert_eq!(origin(&t, "/admin"), Some("http://127.0.0.1:8085"));
    assert_eq!(origin(&t, "/admin/characters"), Some("http://127.0.0.1:8085"));
    assert_eq!(origin(&t, "/admin/theme.css"), Some("http://127.0.0.1:8085"));
    // A longer sibling word is NOT under the prefix.
    assert_eq!(origin(&t, "/administrator"), None);
    assert_eq!(origin(&t, "/characters"), None);
}

/// The shop's session routes go to accounts-svc; the session operations stay the gateway's.
#[test]
fn the_session_prefix_does_not_capture_the_session_operations() {
    let t = table(&[("/accounts/session", "127.0.0.1:8084")]);
    for route in ["refresh", "guest/register"] {
        let path = format!("/accounts/session/{route}");
        assert_eq!(origin(&t, &path), Some("http://127.0.0.1:8084"), "{route}");
    }
    assert_eq!(origin(&t, "/accounts/sessions"), None);
    assert_eq!(origin(&t, "/accounts/sessions/revoke"), None);
}

#[test]
fn longest_prefix_wins() {
    let t = table(&[("/accounts", "127.0.0.1:1"), ("/accounts/epic", "127.0.0.1:2")]);
    assert_eq!(origin(&t, "/accounts/epic/callback"), Some("http://127.0.0.1:2"));
    assert_eq!(origin(&t, "/accounts/login"), Some("http://127.0.0.1:1"));
}

#[test]
fn from_routes_normalizes_sorts_and_skips_blank() {
    // Longest-prefix-first ordering + `http://` normalization, and a blank origin
    // (the composition root's skip-empty case) drops that prefix so it stays a 404.
    let t = ProxyTable::from_routes(vec![
        ("/accounts".to_string(), "127.0.0.1:1".to_string()),
        ("/accounts/epic".to_string(), "127.0.0.1:2".to_string()),
        ("/admin".to_string(), "   ".to_string()), // blank → dropped
    ]);
    assert_eq!(origin(&t, "/accounts/epic/callback"), Some("http://127.0.0.1:2"));
    assert_eq!(origin(&t, "/accounts/login"), Some("http://127.0.0.1:1"));
    assert_eq!(origin(&t, "/admin"), None, "a blank origin proxies nothing");
}

#[test]
fn from_routes_empty_proxies_nothing() {
    let t = ProxyTable::from_routes(Vec::new());
    assert_eq!(origin(&t, "/admin"), None);
    assert_eq!(origin(&t, "/accounts/epic"), None);
}

#[test]
fn normalize_origin_forms() {
    assert_eq!(normalize_origin("127.0.0.1:8085"), "http://127.0.0.1:8085");
    assert_eq!(normalize_origin("http://host:9/"), "http://host:9");
    assert_eq!(normalize_origin("https://host"), "https://host");
}

#[test]
fn xff_chain_building() {
    let peer: SocketAddr = "203.0.113.7:5000".parse().unwrap();
    // No prior chain, known peer → just the peer IP.
    let v = build_xff(&HeaderMap::new(), Some(peer)).unwrap();
    assert_eq!(v.to_str().unwrap(), "203.0.113.7");
    // Prior chain + peer → appended.
    let mut h = HeaderMap::new();
    h.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.1"));
    let v = build_xff(&h, Some(peer)).unwrap();
    assert_eq!(v.to_str().unwrap(), "198.51.100.1, 203.0.113.7");
    // Neither → header left unset.
    assert!(build_xff(&HeaderMap::new(), None).is_none());
}

#[test]
fn build_xff_keeps_every_incoming_line_in_order() {
    // A proxy in front of us may append its hop as a second line; dropping it would make
    // the client's own first line the chain the upstream walks.
    let peer: SocketAddr = "10.0.0.2:9000".parse().unwrap();
    let mut h = HeaderMap::new();
    h.append("x-forwarded-for", HeaderValue::from_static("1.2.3.4, 198.51.100.1"));
    h.append("x-forwarded-for", HeaderValue::from_static("203.0.113.7"));
    let v = build_xff(&h, Some(peer)).unwrap();
    assert_eq!(v.to_str().unwrap(), "1.2.3.4, 198.51.100.1, 203.0.113.7, 10.0.0.2");
}

#[test]
fn build_xff_forwards_only_the_peer_when_an_incoming_line_is_unreadable() {
    // An unreadable line is an unparsable hop: forwarding the readable lines around it would
    // hand the upstream walk the line the client forged.
    let peer: SocketAddr = "10.0.0.2:9000".parse().unwrap();
    let mut h = HeaderMap::new();
    h.append("x-forwarded-for", HeaderValue::from_static("198.51.100.1"));
    h.append("x-forwarded-for", HeaderValue::from_bytes(b"203.0.113.\xff").unwrap());
    assert_eq!(build_xff(&h, Some(peer)).unwrap().to_str().unwrap(), "10.0.0.2");
    assert!(build_xff(&h, None).is_none(), "no peer: the header is left unset");
}

#[test]
fn strip_hop_by_hop_honors_connection_tokens() {
    // A single connection-scoped header is removed along with the `connection` header
    // itself; an unrelated header survives.
    let mut h = HeaderMap::new();
    h.insert("connection", HeaderValue::from_static("x-internal-auth"));
    h.insert("x-internal-auth", HeaderValue::from_static("secret"));
    h.insert("x-keep", HeaderValue::from_static("v"));
    strip_hop_by_hop(&mut h);
    assert!(h.get("x-internal-auth").is_none(), "connection-named header removed");
    assert!(h.get("connection").is_none(), "connection header itself removed");
    assert_eq!(h.get("x-keep").unwrap(), "v", "unrelated header survives");

    // A comma-separated token list removes every named header (case/space tolerant).
    let mut h = HeaderMap::new();
    h.insert("connection", HeaderValue::from_static("keep-alive, X-A, x-b"));
    h.insert("x-a", HeaderValue::from_static("1"));
    h.insert("x-b", HeaderValue::from_static("2"));
    h.insert("x-c", HeaderValue::from_static("3"));
    strip_hop_by_hop(&mut h);
    assert!(h.get("x-a").is_none(), "x-a listed → removed");
    assert!(h.get("x-b").is_none(), "x-b listed → removed");
    assert_eq!(h.get("x-c").unwrap(), "3", "x-c not listed → survives");
}

// ---- end-to-end proxy round-trip -------------------------------------------

/// Spawns a tiny upstream that echoes `method path xff=<X-Forwarded-For> body=<body>`,
/// returning its base origin (`http://127.0.0.1:<port>`).
async fn spawn_upstream() -> String {
    async fn echo(req: Request<Body>) -> String {
        let method = req.method().clone();
        let path = req.uri().path().to_string();
        let xff = req
            .headers()
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let bytes = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap();
        format!("{method} {path} xff={xff} body={}", String::from_utf8_lossy(&bytes))
    }
    let app = Router::new().fallback(any(echo));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn forward_proxies_verbatim_and_extends_xff() {
    let origin = spawn_upstream().await;
    let t = table(&[("/admin", origin.trim_start_matches("http://"))]);

    let (parts, body) = Request::builder()
        .method("POST")
        .uri("/admin/characters?x=1")
        .header("authorization", "Basic dXNlcjpwYXNz")
        .body(Body::from("payload"))
        .unwrap()
        .into_parts();

    let peer: SocketAddr = "203.0.113.9:4000".parse().unwrap();
    let resp = t.forward(parts, body, Some(peer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    // Method + path + query preserved, body streamed through, XFF set to the peer.
    assert!(text.contains("POST /admin/characters"), "got: {text}");
    assert!(text.contains("xff=203.0.113.9"), "got: {text}");
    assert!(text.contains("body=payload"), "got: {text}");
}

/// Spawns an upstream that always answers `302 Found` with `Location: /#token=abc`,
/// modelling the Epic OAuth callback redirect whose fragment must survive verbatim.
async fn spawn_redirecting_upstream() -> String {
    async fn redirect() -> impl IntoResponse {
        (StatusCode::FOUND, [("location", "/#token=abc")])
    }
    let app = Router::new().fallback(any(redirect));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn forward_relays_redirect_without_following() {
    let origin = spawn_redirecting_upstream().await;
    let t = table(&[("/accounts/epic", origin.trim_start_matches("http://"))]);

    let (parts, body) = Request::builder()
        .method("GET")
        .uri("/accounts/epic/callback?code=x&state=y")
        .body(Body::empty())
        .unwrap()
        .into_parts();

    let resp = t.forward(parts, body, None).await;
    // The proxy must NOT follow the redirect — it relays the 302 + Location verbatim so
    // the browser applies the `#token` fragment (which a server-side follow would drop).
    assert_eq!(resp.status(), StatusCode::FOUND);
    assert_eq!(resp.headers().get("location").unwrap().as_bytes(), b"/#token=abc",);
}

#[tokio::test(flavor = "multi_thread")]
async fn unmatched_prefix_is_404() {
    let t = table(&[("/admin", "127.0.0.1:1")]);
    let (parts, body) = Request::builder()
        .uri("/characters")
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let resp = t.forward(parts, body, None).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_table_is_404() {
    let t = table(&[]);
    let (parts, body) = Request::builder()
        .uri("/admin")
        .body(Body::empty())
        .unwrap()
        .into_parts();
    let resp = t.forward(parts, body, None).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

// ---- hop-by-hop stripping across the wire -----------------------------------

/// Spawns an upstream that echoes `secret=<X-Secret>` so a test can prove whether a
/// request-side header reached the origin.
async fn spawn_secret_echo_upstream() -> String {
    async fn echo(req: Request<Body>) -> String {
        let secret = req
            .headers()
            .get("x-secret")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("<absent>")
            .to_string();
        format!("secret={secret}")
    }
    let app = Router::new().fallback(any(echo));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn forward_strips_connection_named_request_header() {
    let origin = spawn_secret_echo_upstream().await;
    let t = table(&[("/admin", origin.trim_start_matches("http://"))]);

    let (parts, body) = Request::builder()
        .method("GET")
        .uri("/admin/page")
        .header("connection", "x-secret")
        .header("x-secret", "leak-me")
        .body(Body::empty())
        .unwrap()
        .into_parts();

    let resp = t.forward(parts, body, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    // `Connection: x-secret` scopes `x-secret` to our hop → it must NOT reach the origin.
    assert!(text.contains("secret=<absent>"), "got: {text}");
}

/// Spawns an upstream that responds with `Connection: x-leak` + `x-leak: v`, modelling an
/// origin that marks a header connection-scoped on the response side.
async fn spawn_leaking_response_upstream() -> String {
    async fn leak() -> impl IntoResponse {
        (StatusCode::OK, [("connection", "x-leak"), ("x-leak", "v")], "ok")
    }
    let app = Router::new().fallback(any(leak));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_strips_connection_named_response_header() {
    let origin = spawn_leaking_response_upstream().await;
    let t = table(&[("/admin", origin.trim_start_matches("http://"))]);

    let (parts, body) = Request::builder()
        .uri("/admin/page")
        .body(Body::empty())
        .unwrap()
        .into_parts();

    let resp = t.forward(parts, body, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    // Both the `connection` header and the header it scoped must be absent downstream.
    assert!(resp.headers().get("connection").is_none(), "connection header stripped");
    assert!(
        resp.headers().get("x-leak").is_none(),
        "connection-named header stripped"
    );
}

// ---- read-timeout -----------------------------------------------------------

/// Spawns a raw TCP listener that accepts a connection and then never writes a
/// response (holds the socket open), so a proxied request stalls waiting for bytes.
async fn spawn_stalling_upstream() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            // Hold the accepted socket open, never responding.
            tokio::spawn(async move {
                let _held = stream;
                tokio::time::sleep(Duration::from_secs(600)).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test(flavor = "multi_thread")]
async fn stalled_origin_times_out_as_502() {
    let origin = spawn_stalling_upstream().await;
    let t = ProxyTable::from_routes_with_timeouts(
        vec![("/admin".to_string(), origin.trim_start_matches("http://").to_string())],
        Duration::from_secs(5),
        Duration::from_millis(300),
    );

    let (parts, body) = Request::builder()
        .uri("/admin/page")
        .body(Body::empty())
        .unwrap()
        .into_parts();

    let start = std::time::Instant::now();
    let resp = t.forward(parts, body, None).await;
    let elapsed = start.elapsed();
    // The read-timeout fires (~300ms) and the send Err maps to 502, well within 1s.
    assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
    assert!(elapsed < Duration::from_secs(1), "timed out too slowly: {elapsed:?}");
}

// ---- gRPC passthrough --------------------------------------------------------

use std::convert::Infallible;
use std::sync::Arc;

use futures::channel::mpsc;
use http_body_util::{BodyExt, StreamBody};
use hyper_util::rt::TokioIo;

const USER_GET: &str = "/lore.user.v1.UserService/UserGet";

type UpstreamBody = StreamBody<mpsc::UnboundedReceiver<Result<Frame<Bytes>, Infallible>>>;

/// What the loopback h2c upstream does with a call.
#[derive(Clone)]
enum Upstream {
    /// One data frame naming the path, `te`, `x-forwarded-for` and the request body,
    /// then trailers `grpc-status: 0` and `x-upstream-trailer: kept`.
    Echo,
    /// Data frame `one`; data frame `two` and the OK trailers only after `release` is
    /// notified, so the test sees `one` while `two` does not exist yet.
    Stream { release: Arc<tokio::sync::Notify> },
    /// The response head and data frame `one`, then nothing, with the stream held open.
    StallAfterHead,
    /// No response head at all, the stream held open.
    StallBeforeHead,
}

fn grpc_trailers(status: &'static str) -> HeaderMap {
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from_static(status));
    trailers
}

async fn upstream_call(
    behaviour: Upstream,
    req: Request<hyper::body::Incoming>,
) -> Result<axum::http::Response<UpstreamBody>, Infallible> {
    let (tx, rx) = mpsc::unbounded();
    let head = |body| {
        let mut resp = axum::http::Response::new(body);
        resp.headers_mut()
            .insert("content-type", HeaderValue::from_static("application/grpc"));
        Ok(resp)
    };
    match behaviour {
        Upstream::Echo => {
            let header = |name: &str| {
                req.headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string()
            };
            let line = format!(
                "path={} te={} xff={}",
                req.uri().path(),
                header("te"),
                header("x-forwarded-for")
            );
            let body = req.into_body().collect().await.unwrap().to_bytes();
            let line = format!("{line} body={}", String::from_utf8_lossy(&body));
            let mut trailers = grpc_trailers("0");
            trailers.insert("x-upstream-trailer", HeaderValue::from_static("kept"));
            tx.unbounded_send(Ok(Frame::data(Bytes::from(line)))).unwrap();
            tx.unbounded_send(Ok(Frame::trailers(trailers))).unwrap();
            head(StreamBody::new(rx))
        }
        Upstream::Stream { release } => {
            tx.unbounded_send(Ok(Frame::data(Bytes::from_static(b"one")))).unwrap();
            tokio::spawn(async move {
                release.notified().await;
                let _ = tx.unbounded_send(Ok(Frame::data(Bytes::from_static(b"two"))));
                let _ = tx.unbounded_send(Ok(Frame::trailers(grpc_trailers("0"))));
            });
            head(StreamBody::new(rx))
        }
        Upstream::StallAfterHead => {
            tx.unbounded_send(Ok(Frame::data(Bytes::from_static(b"one")))).unwrap();
            tokio::spawn(async move {
                let _held = tx;
                tokio::time::sleep(Duration::from_secs(600)).await;
            });
            head(StreamBody::new(rx))
        }
        Upstream::StallBeforeHead => {
            tokio::time::sleep(Duration::from_secs(600)).await;
            head(StreamBody::new(rx))
        }
    }
}

/// Spawns a loopback HTTP/2-only (h2c prior knowledge) upstream, returning its
/// `host:port`.
async fn spawn_h2_upstream(behaviour: Upstream) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let behaviour = behaviour.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req| upstream_call(behaviour.clone(), req));
                let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });
    addr.to_string()
}

/// A table whose only route is gRPC `/lore.user.v1.UserService` → `origin`, with the
/// idle bound injected.
fn grpc_table(origin: &str, idle: Duration) -> ProxyTable {
    ProxyTable::from_routes_with_timeouts(Vec::new(), Duration::from_secs(5), idle)
        .with_grpc_routes(vec![("/lore.user.v1.UserService".to_string(), origin.to_string())])
}

fn grpc_request(te: bool) -> (Parts, Body) {
    let mut req = Request::builder()
        .method("POST")
        .uri(USER_GET)
        .header("content-type", "application/grpc");
    if te {
        req = req.header("te", "trailers");
    }
    req.body(Body::from("payload")).unwrap().into_parts()
}

/// The next frame of `body`, failing the test after 5 s.
async fn next_frame(body: &mut Body) -> Option<Frame<Bytes>> {
    tokio::time::timeout(Duration::from_secs(5), body.frame())
        .await
        .expect("a frame within 5 s")
        .map(|frame| frame.expect("the relayed body never errors"))
}

fn grpc_status_of(headers: &HeaderMap) -> Option<&str> {
    headers.get("grpc-status").and_then(|v| v.to_str().ok())
}

#[test]
fn grpc_routes_match_like_http_routes_and_drop_blank_origins() {
    let t = ProxyTable::from_routes(vec![("/admin".to_string(), "127.0.0.1:1".to_string())]).with_grpc_routes(vec![
        ("/lore.user.v1.UserService".to_string(), "127.0.0.1:2".to_string()),
        ("/lore.user.v1.RepositoryRegistryService".to_string(), " ".to_string()),
    ]);
    assert_eq!(
        t.route_for(USER_GET),
        Some(("/lore.user.v1.UserService", "http://127.0.0.1:2", RouteKind::Grpc))
    );
    assert_eq!(
        t.route_for("/lore.user.v1.UserServiceX/UserGet"),
        None,
        "no sibling word"
    );
    assert_eq!(
        t.route_for("/lore.user.v1.RepositoryRegistryService/RepositoryList"),
        None
    );
    assert_eq!(t.route_for("/admin/x").map(|r| r.2), Some(RouteKind::Http));
    assert_eq!(t.pattern_for(USER_GET).as_deref(), Some("/lore.user.v1.UserService/*"));
}

/// Trailers (`grpc-status` and a custom one) reach the client, `te: trailers` survives
/// the hop-by-hop strip, the request body streams through and XFF is extended.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_trailers_and_te_reach_across() {
    let origin = spawn_h2_upstream(Upstream::Echo).await;
    let t = grpc_table(&origin, PROXY_READ_TIMEOUT);
    let (parts, body) = grpc_request(true);
    let peer: SocketAddr = "203.0.113.9:4000".parse().unwrap();

    let resp = t.forward(parts, body, Some(peer)).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(grpc_status_of(resp.headers()), None, "not a trailers-only answer");
    let mut body = resp.into_body();
    let data = next_frame(&mut body).await.unwrap().into_data().unwrap();
    let text = String::from_utf8_lossy(&data);
    assert!(text.contains(&format!("path={USER_GET} ")), "got: {text}");
    assert!(
        text.contains("te=trailers "),
        "te must survive the hop-by-hop strip: {text}"
    );
    assert!(text.contains("xff=203.0.113.9 "), "got: {text}");
    assert!(text.contains("body=payload"), "got: {text}");
    let trailers = next_frame(&mut body).await.unwrap().into_trailers().unwrap();
    assert_eq!(grpc_status_of(&trailers), Some("0"));
    assert_eq!(trailers.get("x-upstream-trailer").unwrap(), "kept");
    assert!(next_frame(&mut body).await.is_none());
}

/// A client that sent no `te` gets none invented, and the HTTP route still strips it.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_te_is_kept_only_when_the_client_sent_it() {
    let origin = spawn_h2_upstream(Upstream::Echo).await;
    let t = grpc_table(&origin, PROXY_READ_TIMEOUT);
    let (parts, body) = grpc_request(false);
    let mut body = t.forward(parts, body, None).await.into_body();
    let data = next_frame(&mut body).await.unwrap().into_data().unwrap();
    assert!(String::from_utf8_lossy(&data).contains("te= "), "{data:?}");
}

/// A server stream arrives frame by frame: `one` reaches the client while `two` has
/// not been produced, so nothing waits for the whole response.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_server_stream_arrives_frame_by_frame() {
    let release = Arc::new(tokio::sync::Notify::new());
    let origin = spawn_h2_upstream(Upstream::Stream {
        release: release.clone(),
    })
    .await;
    let t = grpc_table(&origin, PROXY_READ_TIMEOUT);
    let (parts, body) = grpc_request(true);
    let mut body = t.forward(parts, body, None).await.into_body();

    let first = next_frame(&mut body).await.unwrap().into_data().unwrap();
    assert_eq!(&first[..], b"one");
    release.notify_one();
    let second = next_frame(&mut body).await.unwrap().into_data().unwrap();
    assert_eq!(&second[..], b"two");
    let trailers = next_frame(&mut body).await.unwrap().into_trailers().unwrap();
    assert_eq!(grpc_status_of(&trailers), Some("0"));
}

/// An origin nobody listens on answers a trailers-only UNAVAILABLE, not a 502.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_unreachable_origin_is_trailers_only_unavailable() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = listener.local_addr().unwrap().to_string();
    drop(listener);
    let t = grpc_table(&origin, PROXY_READ_TIMEOUT);
    let (parts, body) = grpc_request(true);

    let resp = t.forward(parts, body, None).await;
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(grpc_status_of(resp.headers()), Some("14"));
    assert_eq!(resp.headers().get("content-type").unwrap(), "application/grpc");
    assert!(
        http_body::Body::is_end_stream(resp.body()),
        "trailers-only: no body follows"
    );
}

/// An origin that sends its head and one frame and then stalls ends the stream with an
/// UNAVAILABLE trailers frame once the idle bound passes.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_stalled_stream_ends_unavailable() {
    let origin = spawn_h2_upstream(Upstream::StallAfterHead).await;
    let t = grpc_table(&origin, Duration::from_millis(300));
    let (parts, body) = grpc_request(true);
    let mut body = t.forward(parts, body, None).await.into_body();

    let first = next_frame(&mut body).await.unwrap().into_data().unwrap();
    assert_eq!(&first[..], b"one");
    let start = std::time::Instant::now();
    let trailers = next_frame(&mut body).await.unwrap().into_trailers().unwrap();
    assert_eq!(grpc_status_of(&trailers), Some("14"));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "stall cut late: {:?}",
        start.elapsed()
    );
    assert!(next_frame(&mut body).await.is_none());
}

/// An origin that never sends a response head answers a trailers-only UNAVAILABLE once
/// the idle bound passes.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_origin_without_a_head_is_unavailable() {
    let origin = spawn_h2_upstream(Upstream::StallBeforeHead).await;
    let t = grpc_table(&origin, Duration::from_millis(300));
    let (parts, body) = grpc_request(true);

    let start = std::time::Instant::now();
    let resp = t.forward(parts, body, None).await;
    assert_eq!(grpc_status_of(resp.headers()), Some("14"));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "stall cut late: {:?}",
        start.elapsed()
    );
}

/// An h2c prior-knowledge request through the front listener — the front door's router
/// served by axum-server with connection info, as `app::run` serves it — reaches the gRPC
/// route and gets the upstream's trailers back.
#[tokio::test(flavor = "multi_thread")]
async fn grpc_h2c_through_the_front_listener_reaches_the_route() {
    let origin = spawn_h2_upstream(Upstream::Echo).await;
    let front = Arc::new(
        crate::FrontDoor::new(
            Arc::new(contrib::Slots::new()),
            Arc::new(crate::DevSessionVerifier::new()),
            Arc::new(crate::AllowAllKeyVerifier::new()),
            Vec::new(),
        )
        .with_grpc_passthrough(vec![("/lore.user.v1.UserService".to_string(), origin)]),
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    let router = front.router();
    tokio::spawn(async move {
        let _ = axum_server::from_tcp(listener)
            .unwrap()
            .serve(router.into_make_service_with_connect_info::<SocketAddr>())
            .await;
    });

    let client: Client<HttpConnector, http_body_util::Full<Bytes>> =
        Client::builder(TokioExecutor::new()).http2_only(true).build_http();
    let req = Request::builder()
        .method("POST")
        .uri(format!("http://{addr}{USER_GET}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .body(http_body_util::Full::new(Bytes::from_static(b"payload")))
        .unwrap();
    let resp = tokio::time::timeout(Duration::from_secs(5), client.request(req))
        .await
        .expect("a response within 5 s")
        .expect("the front listener speaks h2c");
    assert_eq!(resp.version(), Version::HTTP_2);
    assert_eq!(resp.status(), StatusCode::OK);
    let collected = resp.into_body().collect().await.unwrap();
    let trailers = collected.trailers().cloned().expect("trailers reach the client");
    assert_eq!(grpc_status_of(&trailers), Some("0"));
    let text = String::from_utf8_lossy(&collected.to_bytes()).into_owned();
    assert!(text.contains("te=trailers "), "got: {text}");
    assert!(
        text.contains("xff=127.0.0.1 "),
        "the front wires the peer address: {text}"
    );
}

/// Mounts a front door's router, so `app::run` serves it under the layers every
/// process gets (rate limiter, request timeout, contributed layers).
struct FrontRoutes(Arc<crate::FrontDoor>);

#[async_trait::async_trait]
impl lifecycle::Module for FrontRoutes {
    fn name(&self) -> &str {
        "frontroutes"
    }

    fn init(&self, ctx: &lifecycle::Context) -> anyhow::Result<()> {
        ctx.mount(self.0.router());
        Ok(())
    }
}

/// Through `app::run`, whose request timeout (here 300 ms) fires before the gRPC
/// passthrough's own 30 s head wait: a gRPC call to an origin that never answers still
/// ends UNAVAILABLE (a 408 would reach a gRPC client as UNKNOWN), while a plain request
/// to a silent HTTP origin gets 408.
#[tokio::test(flavor = "multi_thread")]
async fn app_request_timeout_answers_a_silent_grpc_origin_with_unavailable() {
    let grpc_origin = spawn_h2_upstream(Upstream::StallBeforeHead).await;
    // An HTTP origin that accepts and never answers.
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_origin = silent.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = silent.accept().await {
            held.push(stream);
        }
    });
    let front = Arc::new(
        crate::FrontDoor::new(
            Arc::new(contrib::Slots::new()),
            Arc::new(crate::DevSessionVerifier::new()),
            Arc::new(crate::AllowAllKeyVerifier::new()),
            vec![("/admin".to_string(), http_origin)],
        )
        .with_grpc_passthrough(vec![("/lore.user.v1.UserService".to_string(), grpc_origin)]),
    );
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut cfg = app::Config::from_env().without_db();
    cfg.listen_addr = format!("127.0.0.1:{port}");
    cfg.http_request_timeout = Some(Duration::from_millis(300));

    // Driven by `select!` on this task: `run` returns only on shutdown.
    tokio::select! {
        res = app::run(cfg, vec![Box::new(FrontRoutes(front))], None, None) => {
            panic!("server exited early: {res:?}")
        }
        _ = async {
            let plain = reqwest::Client::new();
            let mut up = false;
            for _ in 0..100 {
                if plain.get(format!("http://127.0.0.1:{port}/healthz")).send().await.is_ok() {
                    up = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert!(up, "the app never came up");

            let client: Client<HttpConnector, http_body_util::Full<Bytes>> =
                Client::builder(TokioExecutor::new()).http2_only(true).build_http();
            let req = Request::builder()
                .method("POST")
                .uri(format!("http://127.0.0.1:{port}{USER_GET}"))
                .header("content-type", "application/grpc")
                .header("te", "trailers")
                .body(http_body_util::Full::new(Bytes::from_static(b"payload")))
                .unwrap();
            let start = std::time::Instant::now();
            let resp = tokio::time::timeout(Duration::from_secs(5), client.request(req))
                .await
                .expect("a response within 5 s")
                .expect("the front listener speaks h2c");
            assert!(start.elapsed() < Duration::from_secs(5), "cut late: {:?}", start.elapsed());
            assert_eq!(resp.status(), StatusCode::OK);
            assert_eq!(grpc_status_of(resp.headers()), Some("14"));
            assert_eq!(resp.headers().get("content-type").unwrap(), "application/grpc");
            let collected = resp.into_body().collect().await.unwrap();
            assert!(collected.to_bytes().is_empty(), "trailers-only: no body follows");

            let resp = plain
                .get(format!("http://127.0.0.1:{port}/admin"))
                .send()
                .await
                .expect("plain request");
            assert_eq!(resp.status(), StatusCode::REQUEST_TIMEOUT);
        } => {}
    }
}

// ---- request body cap ------------------------------------------------------

/// An upstream that counts the calls reaching it and answers the request body's length,
/// or `broken` when the body stream ended in an error.
async fn spawn_counting_upstream(hits: Arc<std::sync::atomic::AtomicUsize>) -> String {
    let app = Router::new().fallback(any(move |req: Request<Body>| {
        let hits = hits.clone();
        async move {
            hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match axum::body::to_bytes(req.into_body(), usize::MAX).await {
                Ok(bytes) => bytes.len().to_string(),
                Err(_) => "broken".to_string(),
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("{addr}")
}

/// A body of `len` bytes in 64 KiB chunks with no length known up front.
fn chunked_body(len: usize) -> Body {
    let chunks: Vec<Result<Bytes, Infallible>> = (0..len)
        .step_by(64 * 1024)
        .map(|start| Ok(Bytes::from(vec![b'x'; (len - start).min(64 * 1024)])))
        .collect();
    Body::from_stream(futures::stream::iter(chunks))
}

fn post_parts(path: &str, content_length: Option<usize>) -> Parts {
    let mut req = Request::builder().method("POST").uri(path);
    if let Some(len) = content_length {
        req = req.header("content-length", len.to_string());
    }
    req.body(()).unwrap().into_parts().0
}

#[tokio::test(flavor = "multi_thread")]
async fn passthrough_body_over_cap_with_content_length_is_413_and_never_reaches_origin() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let origin = spawn_counting_upstream(hits.clone()).await;
    let t = table(&[("/admin", &origin)]);
    let len = MAX_BODY_BYTES + 1;
    let resp = t
        .forward(post_parts("/admin/x", Some(len)), chunked_body(len), None)
        .await;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0, "origin never called");
}

#[tokio::test(flavor = "multi_thread")]
async fn passthrough_chunked_body_over_cap_is_413() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let origin = spawn_counting_upstream(hits).await;
    let t = table(&[("/admin", &origin)]);
    let resp = t
        .forward(post_parts("/admin/x", None), chunked_body(MAX_BODY_BYTES + 1), None)
        .await;
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test(flavor = "multi_thread")]
async fn passthrough_body_at_cap_reaches_origin_whole() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let origin = spawn_counting_upstream(hits).await;
    let t = table(&[("/admin", &origin)]);
    for (content_length, body) in [
        (Some(MAX_BODY_BYTES), Body::from(vec![b'x'; MAX_BODY_BYTES])),
        (None, chunked_body(MAX_BODY_BYTES)),
    ] {
        let resp = t.forward(post_parts("/admin/x", content_length), body, None).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 10).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes), MAX_BODY_BYTES.to_string());
    }
}

/// The gRPC status of a response: the trailers-only head, else the trailers frame.
async fn grpc_final_status(resp: Response) -> String {
    if let Some(status) = grpc_status_of(resp.headers()) {
        return status.to_string();
    }
    let mut body = resp.into_body();
    while let Some(frame) = next_frame(&mut body).await {
        if let Ok(trailers) = frame.into_trailers() {
            return grpc_status_of(&trailers).unwrap_or("").to_string();
        }
    }
    String::new()
}

#[tokio::test(flavor = "multi_thread")]
async fn grpc_body_over_cap_is_resource_exhausted() {
    let origin = spawn_h2_upstream(Upstream::Echo).await;
    let t = grpc_table(&origin, PROXY_READ_TIMEOUT);
    let (parts, _) = grpc_request(true);
    let resp = t.forward(parts, chunked_body(MAX_BODY_BYTES + 1), None).await;
    assert_eq!(grpc_final_status(resp).await, "8");
}

#[tokio::test(flavor = "multi_thread")]
async fn grpc_content_length_over_cap_is_resource_exhausted_before_dialling() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = listener.local_addr().unwrap().to_string();
    drop(listener);
    let t = grpc_table(&origin, PROXY_READ_TIMEOUT);
    let (mut parts, _) = grpc_request(true);
    parts.headers.insert(
        "content-length",
        HeaderValue::from_str(&(MAX_BODY_BYTES + 1).to_string()).unwrap(),
    );
    let resp = t.forward(parts, Body::empty(), None).await;
    assert_eq!(grpc_status_of(resp.headers()), Some("8"));
}

#[tokio::test(flavor = "multi_thread")]
async fn forward_passes_sec_fetch_site_to_the_origin() {
    async fn echo(req: Request<Body>) -> String {
        req.headers()
            .get("sec-fetch-site")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("absent")
            .to_string()
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, Router::new().fallback(any(echo))).await.unwrap();
    });
    let t = table(&[("/admin", &addr.to_string())]);

    for site in ["same-origin", "cross-site"] {
        let (parts, body) = Request::builder()
            .method("POST")
            .uri("/admin/login")
            .header("sec-fetch-site", site)
            .body(Body::from("username=u&password=p"))
            .unwrap()
            .into_parts();
        let resp = t.forward(parts, body, Some("203.0.113.9:4000".parse().unwrap())).await;
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
        assert_eq!(String::from_utf8_lossy(&bytes), site);
    }
}
