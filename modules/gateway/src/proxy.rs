//! The front door's HTTP reverse-proxy passthrough (port of Go's
//! `gateway/httpproxy.go`). Some public surfaces are HTML/browser flows, NOT typed
//! operations: the admin portal (`/admin`), the Epic web OAuth redirect
//! (`/accounts/epic/*`), the hosted login pages (`/accounts/oidc/*`) and the shop page's session
//! routes (`/accounts/session/*`). They are served by a DIFFERENT process, so the front door
//! reverse-proxies them to that origin instead of dispatching them as ops.
//!
//! A request that matches no operation (the fallback's 404 path) is offered to this
//! [`ProxyTable`]: if its path falls under a configured prefix it is proxied verbatim
//! to the origin (method, path+query, and headers preserved minus hop-by-hop; body
//! streamed; `X-Forwarded-For` extended); otherwise it stays a 404. The prefix→origin
//! table is supplied by the composition root (`Gateway::with_passthrough` → `cmd/*`),
//! so a process wired with no passthrough proxies nothing (every unmatched route is
//! still 404 — the exact prior behaviour).
//!
//! A **gRPC** route (`Gateway::with_grpc_passthrough`) is the same prefix match with a
//! different carrier: HTTP/2 over h2c to the origin, request and response streamed frame
//! by frame with their trailers, `te: trailers` kept. Every failure on that route answers
//! in gRPC's own terms — a trailers-only `grpc-status: 14` (UNAVAILABLE), never a 502 —
//! because a gRPC client reads the status from the trailers, not the HTTP status.
//!
//! Both carriers cap the request body at [`MAX_BODY_BYTES`], counted as it streams: over
//! it, HTTP answers 413 and gRPC a trailers-only `grpc-status: 8` (RESOURCE_EXHAUSTED).

use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Request, StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use http_body::Frame;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::client::legacy::Client;
use hyper_util::rt::{TokioExecutor, TokioTimer};

use crate::reply::{error_response, MAX_BODY_BYTES};

/// Cap on establishing the TCP+TLS connection to an origin. Hardcoded by design: a
/// module never reads env, and nobody tunes a passthrough dial budget — threading a
/// `Duration` through `ProcessWiring`→`with_passthrough` would add public surface for
/// a knob no operator touches (config-as-code, anti-magic). Magnitude follows the
/// repo's other reqwest clients (accounts' Epic clients use 10s); a same-host internal
/// origin dials far faster, so 5s is generous.
const PROXY_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Cap on the gap between response-body chunks from an origin — NOT a whole-request
/// timeout. reqwest's `read_timeout` resets on every chunk, so it tolerates a large
/// admin page that streams steadily while still killing an origin that accepted the
/// connection and then stalled. A whole-request `timeout()` was rejected: it would abort
/// a long-but-flowing body. Hardcoded for the same reason as the connect budget above.
const PROXY_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Hop-by-hop headers (RFC 7230 §6.1) that a proxy must NOT forward, plus `host`
/// (reqwest sets it from the target origin). Matched case-insensitively (header names
/// are already lowercased by `http`).
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "host",
];

/// The prefix→origin reverse-proxy table + the shared HTTP client. Built once from the
/// routes the composition root wired; empty when no passthrough is configured.
pub struct ProxyTable {
    /// `(bare_prefix, origin_base)` pairs, e.g. `("/admin", "http://127.0.0.1:8085")`,
    /// sorted longest-prefix-first so `/accounts/epic` wins over a hypothetical
    /// `/accounts`.
    routes: Vec<(String, String)>,
    client: reqwest::Client,
    /// The gRPC routes, same shape and order as `routes`, e.g.
    /// `("/lore.user.v1.UserService", "http://127.0.0.1:8101")`. Empty unless the
    /// composition root wired one (`Gateway::with_grpc_passthrough`).
    grpc_routes: Vec<(String, String)>,
    /// HTTP/2-only (h2c) client for `grpc_routes`, dialing within the same connect budget
    /// as `client`.
    grpc_client: Client<HttpConnector, Body>,
    /// The longest wait for the next frame of a gRPC response, the response head
    /// included: the same bound as `client`'s read timeout.
    grpc_idle: Duration,
}

/// Which carrier a matched prefix uses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RouteKind {
    Http,
    Grpc,
}

impl ProxyTable {
    /// Builds the passthrough table from the `(prefix, origin)` routes the composition
    /// root wired via `Gateway::with_passthrough` — e.g. `("/admin", "127.0.0.1:8085")`,
    /// `("/accounts/epic", "127.0.0.1:8084")`. A blank origin drops that prefix (so the
    /// route stays a 404 — the old `from_env` skip-empty semantics, now that the
    /// address is resolved by `cmd/*` instead of read here). The caller decides the
    /// prefixes; the origin is a bare `host:port` (an `http://` scheme is added) or a
    /// full URL. Routes are sorted longest-prefix-first so `/accounts/epic` wins over a
    /// hypothetical `/accounts`.
    pub fn from_routes(routes: Vec<(String, String)>) -> ProxyTable {
        Self::from_routes_with_timeouts(routes, PROXY_CONNECT_TIMEOUT, PROXY_READ_TIMEOUT)
    }

    /// [`from_routes`](Self::from_routes) with the connect/read budgets injected, so a
    /// test can shrink the read bound to prove the stall path returns 502. Production
    /// always goes through `from_routes` with the hardcoded constants.
    pub(crate) fn from_routes_with_timeouts(
        routes: Vec<(String, String)>,
        connect: Duration,
        read: Duration,
    ) -> ProxyTable {
        let mut routes: Vec<(String, String)> = routes
            .into_iter()
            .filter_map(|(prefix, origin)| {
                let origin = origin.trim();
                (!origin.is_empty()).then(|| (prefix, normalize_origin(origin)))
            })
            .collect();
        routes.sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
        let mut connector = HttpConnector::new();
        connector.set_connect_timeout(Some(connect));
        connector.set_nodelay(true);
        ProxyTable {
            routes,
            client: outbound::http_builder_env_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(connect)
                .read_timeout(read)
                .build()
                .expect("proxy client"),
            grpc_routes: Vec::new(),
            grpc_client: Client::builder(TokioExecutor::new())
                .http2_only(true)
                .pool_timer(TokioTimer::new())
                .timer(TokioTimer::new())
                .build(connector),
            grpc_idle: read,
        }
    }

    /// Adds the gRPC routes the composition root wired via
    /// `Gateway::with_grpc_passthrough`, with the same rules as
    /// [`from_routes`](Self::from_routes): a blank origin drops the prefix, a bare
    /// `host:port` gets `http://`, longest prefix first.
    pub fn with_grpc_routes(mut self, routes: Vec<(String, String)>) -> ProxyTable {
        self.grpc_routes
            .extend(routes.into_iter().filter_map(|(prefix, origin)| {
                let origin = origin.trim();
                (!origin.is_empty()).then(|| (prefix, normalize_origin(origin)))
            }));
        self.grpc_routes
            .sort_by_key(|(prefix, _)| std::cmp::Reverse(prefix.len()));
        self
    }

    /// The route serving `path`: the longest matching prefix across the HTTP and gRPC
    /// routes. A prefix matches the exact path or a subtree (`/admin` and `/admin/…`)
    /// but NOT a longer sibling word (`/administrator`) — the same semantics as Go
    /// registering both `prefix` and `prefix+"/"`. A path with a dot segment has no route.
    fn route_for(&self, path: &str) -> Option<(&str, &str, RouteKind)> {
        if has_dot_segment(path) {
            return None;
        }
        let http = self.routes.iter().map(|(p, o)| (p, o, RouteKind::Http));
        let grpc = self.grpc_routes.iter().map(|(p, o)| (p, o, RouteKind::Grpc));
        http.chain(grpc)
            .filter(|(prefix, _, _)| prefix_matches(prefix, path))
            .max_by_key(|(prefix, _, _)| prefix.len())
            .map(|(prefix, origin, kind)| (prefix.as_str(), origin.as_str(), kind))
    }

    /// The metrics route-pattern LABEL for a proxied `path`: the matched prefix as a
    /// wildcard subtree (e.g. `/admin` → `"/admin/*"`), so every proxied request records
    /// under one bounded series instead of the raw (attacker-controlled) URL. `None` when
    /// no prefix matches — the request stays a 404 and records under `"unmatched"`. Uses
    /// the SAME route choice as [`forward`](Self::forward), gRPC routes included.
    pub fn pattern_for(&self, path: &str) -> Option<String> {
        self.route_for(path).map(|(prefix, _, _)| format!("{prefix}/*"))
    }

    /// Proxies an unmatched request to its origin, or returns 404 when no prefix
    /// matches (the prior fallback behaviour). Streams the body both ways, preserves
    /// the method + headers (minus hop-by-hop), and extends `X-Forwarded-For` with the
    /// direct peer. A request body over [`MAX_BODY_BYTES`] is a 413, refused before the
    /// origin is dialled when `Content-Length` says so. An upstream dial/transport failure
    /// is a 502. A gRPC route goes to
    /// [`forward_grpc`](Self::forward_grpc) instead.
    pub async fn forward(&self, parts: Parts, body: Body, peer: Option<SocketAddr>) -> Response {
        let Some((_, origin, kind)) = self.route_for(parts.uri.path()) else {
            return (StatusCode::NOT_FOUND, "not found").into_response();
        };
        if kind == RouteKind::Grpc {
            return self.forward_grpc(origin, parts, body, peer).await;
        }
        if content_length_over_cap(&parts.headers) {
            return error_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
        }
        let path = parts.uri.path();

        // origin + path + query, preserved verbatim (Go's target URL has no base path).
        let tail = parts.uri.path_and_query().map(|pq| pq.as_str()).unwrap_or(path);
        let url = format!("{origin}{tail}");

        let mut headers = parts.headers.clone();
        strip_hop_by_hop(&mut headers);
        if let Some(xff) = build_xff(&parts.headers, peer) {
            headers.insert(HeaderName::from_static("x-forwarded-for"), xff);
        }

        let over_cap = Arc::new(AtomicBool::new(false));
        let body = Body::new(CappedBody::new(body, over_cap.clone()));
        let resp = self
            .client
            .request(parts.method.clone(), &url)
            .headers(headers)
            // Stream the request body to the origin without buffering: axum's
            // `into_data_stream` yields the body frames as a `Stream<Bytes>` (axum
            // `Body` itself is `!Sync`, which `wrap` rejects, so wrap the stream).
            .body(reqwest::Body::wrap_stream(body.into_data_stream()))
            .send()
            .await;

        if over_cap.load(Ordering::Relaxed) {
            tracing::warn!(url = %url, "gateway passthrough request body over the cap");
            return error_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large");
        }
        match resp {
            Ok(upstream) => relay_response(upstream),
            Err(e) => {
                tracing::warn!(url = %url, err = %e, "gateway passthrough upstream failed");
                (StatusCode::BAD_GATEWAY, "upstream unavailable").into_response()
            }
        }
    }

    /// Proxies a gRPC call to `origin` over HTTP/2 (h2c): method, path and headers kept
    /// (hop-by-hop stripped, `te: trailers` put back when the client sent it), the
    /// request body streamed as it arrives, `X-Forwarded-For` extended as on the HTTP
    /// route. The response relays frame by frame, trailers included, through
    /// [`GrpcRelayBody`]. A dial failure, an origin that answers no head within
    /// `grpc_idle`, or a bad origin URL answers a trailers-only UNAVAILABLE.
    async fn forward_grpc(&self, origin: &str, parts: Parts, body: Body, peer: Option<SocketAddr>) -> Response {
        let tail = parts
            .uri
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or(parts.uri.path());
        let url = format!("{origin}{tail}");
        let Ok(uri) = url.parse::<Uri>() else {
            tracing::warn!(url = %url, "gateway grpc passthrough origin is not a URI");
            return grpc_unavailable("upstream address invalid");
        };
        if content_length_over_cap(&parts.headers) {
            return grpc_status_only(GRPC_RESOURCE_EXHAUSTED, "request body too large");
        }

        let wants_trailers = parts.headers.get_all("te").iter().any(|v| {
            v.to_str()
                .is_ok_and(|v| v.split(',').any(|tok| tok.trim().eq_ignore_ascii_case("trailers")))
        });
        let mut headers = parts.headers.clone();
        strip_hop_by_hop(&mut headers);
        if wants_trailers {
            headers.insert(axum::http::header::TE, HeaderValue::from_static("trailers"));
        }
        if let Some(xff) = build_xff(&parts.headers, peer) {
            headers.insert(HeaderName::from_static("x-forwarded-for"), xff);
        }

        let over_cap = Arc::new(AtomicBool::new(false));
        let mut req = Request::new(Body::new(CappedBody::new(body, over_cap.clone())));
        *req.method_mut() = parts.method;
        *req.uri_mut() = uri;
        *req.version_mut() = Version::HTTP_2;
        *req.headers_mut() = headers;

        match tokio::time::timeout(self.grpc_idle, self.grpc_client.request(req)).await {
            Ok(Ok(upstream)) => {
                let (mut head, incoming) = upstream.into_parts();
                strip_hop_by_hop(&mut head.headers);
                let relay = GrpcRelayBody::new(incoming, self.grpc_idle, url, over_cap);
                Response::from_parts(head, Body::new(relay))
            }
            Ok(Err(_)) if over_cap.load(Ordering::Relaxed) => {
                tracing::warn!(url = %url, "gateway grpc passthrough request body over the cap");
                grpc_status_only(GRPC_RESOURCE_EXHAUSTED, "request body too large")
            }
            Ok(Err(e)) => {
                tracing::warn!(url = %url, err = %e, "gateway grpc passthrough upstream failed");
                grpc_unavailable("upstream unavailable")
            }
            Err(_) => {
                tracing::warn!(
                    url = %url,
                    idle = ?self.grpc_idle,
                    "gateway grpc passthrough upstream sent no response head in time"
                );
                grpc_unavailable("upstream timed out")
            }
        }
    }
}

/// The `grpc-status` code for UNAVAILABLE.
const GRPC_UNAVAILABLE: &str = "14";

/// The `grpc-status` code for RESOURCE_EXHAUSTED, a request body over [`MAX_BODY_BYTES`].
const GRPC_RESOURCE_EXHAUSTED: &str = "8";

/// True when the request declares a `Content-Length` over [`MAX_BODY_BYTES`].
fn content_length_over_cap(headers: &HeaderMap) -> bool {
    headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .is_some_and(|len| len > MAX_BODY_BYTES as u64)
}

/// A request body passed through as it streams, counting its data bytes: past
/// [`MAX_BODY_BYTES`] it sets `over_cap` and ends in an error, so the origin sees the
/// stream break and the caller answers 413 (HTTP) or RESOURCE_EXHAUSTED (gRPC).
struct CappedBody {
    inner: Body,
    seen: usize,
    over_cap: Arc<AtomicBool>,
}

impl CappedBody {
    fn new(inner: Body, over_cap: Arc<AtomicBool>) -> CappedBody {
        CappedBody {
            inner,
            seen: 0,
            over_cap,
        }
    }
}

impl http_body::Body for CappedBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.over_cap.load(Ordering::Relaxed) {
            return Poll::Ready(Some(Err(axum::Error::new("request body too large"))));
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                if let Some(data) = frame.data_ref() {
                    this.seen = this.seen.saturating_add(data.len());
                    if this.seen > MAX_BODY_BYTES {
                        this.over_cap.store(true, Ordering::Relaxed);
                        return Poll::Ready(Some(Err(axum::Error::new("request body too large"))));
                    }
                }
                Poll::Ready(Some(Ok(frame)))
            }
            other => other,
        }
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.inner.size_hint()
    }
}

/// A trailers-only gRPC answer with `grpc-status: 14`, how a gRPC client reads a call
/// that never reached its server.
fn grpc_unavailable(message: &'static str) -> Response {
    grpc_status_only(GRPC_UNAVAILABLE, message)
}

/// A trailers-only gRPC answer: HTTP 200 with `code` as `grpc-status` in the one HEADERS
/// frame that ends the stream.
fn grpc_status_only(code: &'static str, message: &'static str) -> Response {
    let mut resp = Response::new(Body::empty());
    let headers = resp.headers_mut();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/grpc"),
    );
    headers.insert("grpc-status", HeaderValue::from_static(code));
    headers.insert("grpc-message", HeaderValue::from_static(message));
    resp
}

/// The trailers frame that ends a relayed gRPC stream the origin stopped feeding:
/// UNAVAILABLE, or RESOURCE_EXHAUSTED when the request body went over the cap.
fn unavailable_trailers(message: &'static str, over_cap: &AtomicBool) -> Frame<Bytes> {
    let (code, message) = if over_cap.load(Ordering::Relaxed) {
        (GRPC_RESOURCE_EXHAUSTED, "request body too large")
    } else {
        (GRPC_UNAVAILABLE, message)
    };
    let mut trailers = HeaderMap::new();
    trailers.insert("grpc-status", HeaderValue::from_static(code));
    trailers.insert("grpc-message", HeaderValue::from_static(message));
    Frame::trailers(trailers)
}

/// The relayed body of a gRPC response: the origin's frames, data and trailers, passed
/// on one by one as they arrive. A gap longer than `idle` between two frames, or an
/// origin stream that breaks, ends the stream with an UNAVAILABLE trailers frame rather
/// than an error, so the client gets a gRPC status instead of a reset stream.
struct GrpcRelayBody {
    inner: hyper::body::Incoming,
    idle: Duration,
    deadline: Pin<Box<tokio::time::Sleep>>,
    /// For the warn line only.
    url: String,
    over_cap: Arc<AtomicBool>,
    done: bool,
}

impl GrpcRelayBody {
    fn new(inner: hyper::body::Incoming, idle: Duration, url: String, over_cap: Arc<AtomicBool>) -> GrpcRelayBody {
        GrpcRelayBody {
            inner,
            idle,
            deadline: Box::pin(tokio::time::sleep(idle)),
            url,
            over_cap,
            done: false,
        }
    }
}

impl http_body::Body for GrpcRelayBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        match Pin::new(&mut this.inner).poll_frame(cx) {
            Poll::Ready(Some(Ok(frame))) => {
                this.done = frame.is_trailers();
                let next = tokio::time::Instant::now() + this.idle;
                this.deadline.as_mut().reset(next);
                Poll::Ready(Some(Ok(frame)))
            }
            Poll::Ready(Some(Err(e))) => {
                tracing::warn!(url = %this.url, err = %e, "gateway grpc passthrough stream broke");
                this.done = true;
                Poll::Ready(Some(Ok(unavailable_trailers("upstream stream broke", &this.over_cap))))
            }
            Poll::Ready(None) => {
                this.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => match this.deadline.as_mut().poll(cx) {
                Poll::Ready(()) => {
                    tracing::warn!(
                        url = %this.url,
                        idle = ?this.idle,
                        "gateway grpc passthrough stream stalled"
                    );
                    this.done = true;
                    Poll::Ready(Some(Ok(unavailable_trailers("upstream stalled", &this.over_cap))))
                }
                Poll::Pending => Poll::Pending,
            },
        }
    }

    fn is_end_stream(&self) -> bool {
        self.done || self.inner.is_end_stream()
    }
}

/// Rebuilds the client-facing response from the upstream one: status + headers (minus
/// hop-by-hop) + the streamed body. Status/headers are `http` types shared by axum and
/// reqwest (both on `http` 1.x), so they copy directly.
fn relay_response(upstream: reqwest::Response) -> Response {
    let mut headers = upstream.headers().clone();
    strip_hop_by_hop(&mut headers);
    let mut builder = Response::builder().status(upstream.status());
    for (name, value) in &headers {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from_stream(upstream.bytes_stream()))
        .unwrap_or_else(|_| (StatusCode::BAD_GATEWAY, "bad upstream response").into_response())
}

/// Removes hop-by-hop headers from `headers` in place: first every header NAMED as a
/// token in a `Connection` header value (RFC 7230 §6.1 — a peer can mark any header
/// connection-scoped, e.g. `Connection: x-internal-auth`), then the fixed [`HOP_BY_HOP`]
/// set. `Connection` values are comma-separated token lists, may repeat across multiple
/// header lines (`get_all`), and are matched case-insensitively (header names are already
/// lowercased by `http`; the tokens are lowercased here). Applied on both the request and
/// response side so neither direction leaks a header the peer scoped to its own hop.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<String> = headers
        .get_all("connection")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|tok| tok.trim().to_ascii_lowercase())
        .filter(|tok| !tok.is_empty())
        .collect();
    for name in &named {
        headers.remove(name.as_str());
    }
    for h in HOP_BY_HOP {
        headers.remove(*h);
    }
}

/// Computes the `X-Forwarded-For` value to send upstream: the existing chain (every
/// incoming line in order, joined as one comma list — a proxy in front of us may append
/// its hop as a separate line) with the direct peer's IP appended. Returns `None` only
/// when there is neither an existing chain nor a known peer (e.g. a unit test with no
/// connection info) — then the header is left unset. An incoming line that is not visible
/// ASCII is an unparsable hop: the chain left of it is the client's own, so none of the
/// incoming chain is forwarded, only the peer.
fn build_xff(headers: &HeaderMap, peer: Option<SocketAddr>) -> Option<HeaderValue> {
    let lines: Option<Vec<&str>> = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|v| v.to_str().ok())
        .collect();
    let lines = lines.unwrap_or_default();
    let existing = (!lines.is_empty()).then(|| lines.join(", "));
    let peer_ip = peer.map(|p| p.ip().to_string());
    let chain = match (existing, peer_ip) {
        (Some(chain), Some(ip)) => format!("{chain}, {ip}"),
        (Some(chain), None) => chain,
        (None, Some(ip)) => ip,
        (None, None) => return None,
    };
    HeaderValue::from_str(&chain).ok()
}

/// Whether `prefix` serves `path`: the exact path or its subtree (`/admin`, `/admin/…`),
/// never a longer sibling word (`/administrator`).
fn prefix_matches(prefix: &str, path: &str) -> bool {
    path.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Whether a URL parser would resolve a segment of `path` away (`.`, `..`, percent-encoded or
/// between backslashes). reqwest parses the target URL, so `/admin/../metrics` matched by its
/// prefix would reach the origin as `/metrics`.
fn has_dot_segment(path: &str) -> bool {
    path.split(['/', '\\'])
        .any(|segment| matches!(segment.to_ascii_lowercase().replace("%2e", ".").as_str(), "." | ".."))
}

/// Prepends `http://` to a bare `host:port` origin; leaves a full URL (with scheme)
/// untouched. Trailing slashes are trimmed so `origin + path` never doubles up.
fn normalize_origin(addr: &str) -> String {
    let base = if addr.contains("://") {
        addr.to_string()
    } else {
        format!("http://{addr}")
    };
    base.trim_end_matches('/').to_string()
}

#[cfg(test)]
#[path = "proxy_path_tests.rs"]
mod path_tests;
#[cfg(test)]
#[path = "proxy_tests.rs"]
mod tests;
