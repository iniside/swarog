//! The served router's HTTP surface: the contributed middleware layers and the
//! whole-request timeout wrapped around it, plus the `/readyz` readiness handler and
//! the checks (and stall limits) it answers from.

use axum::http::StatusCode;
use lifecycle::Context;
use sqlx::PgPool;

/// Per-check budget for `/readyz` (the baseline DB ping AND each contributed
/// `httpmw::ReadyCheck`, individually) — no env knob, a readiness-probe budget is not a
/// tuning surface (config-as-code/anti-magic). LB probe timeouts are typically 5-10s, so
/// 2s per check keeps even DB-ping + a couple of checks comfortably under budget.
/// Deliberate trade-off: the bound on the DB ping INCLUDES pool-acquire wait, so a
/// pool-saturation spike now yields a fast 503 (instance pulled from rotation while busy)
/// instead of waiting out the contention — for a readiness probe, "busy to the point of a
/// 2s acquire wait" IS not-ready. Chosen, not accidental.
pub(crate) const READY_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// `/readyz` flags the durable plane when no worker completed a healthy pass for
/// this long — ~30 ticks of the workers' 1s poll floor plus slack for a slow
/// pass, so a transient error never flaps readiness.
pub(crate) const DELIVERY_STALL_MAX: std::time::Duration = std::time::Duration::from_secs(30);

pub(crate) fn retention_stall_message(stall_after: std::time::Duration) -> String {
    format!("asyncevents retention sweep has not succeeded in >{stall_after:?}")
}

/// Freezes readiness membership after every wiring-time contributor has run. The
/// cloned checks still execute their live closures on every request.
pub(crate) fn snapshot_readiness_checks(ctx: &Context) -> Vec<httpmw::ReadyCheck> {
    ctx.contributions(httpmw::READINESS_SLOT)
}

/// gRPC status UNAVAILABLE (14), the code a gRPC client retries on.
const GRPC_UNAVAILABLE: &str = "14";

/// The whole-request timeout [`crate::run`] wraps the served router in (`HTTP_REQUEST_TIMEOUT_MS`):
/// it bounds request-received to response-started. A request whose `content-type` starts
/// with `application/grpc` gets a trailers-only HTTP 200 with `grpc-status: 14`
/// (UNAVAILABLE) on elapse, because a gRPC client maps a bare HTTP error status to UNKNOWN.
/// Every other request gets an empty **408**: the request never produced an answer, it
/// did not reach a failed upstream, so it is not a 504.
pub(crate) async fn request_timeout(
    axum::extract::State(timeout): axum::extract::State<std::time::Duration>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse as _;
    let grpc = req
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/grpc"));
    match tokio::time::timeout(timeout, next.run(req)).await {
        Ok(resp) => resp,
        Err(_) if grpc => {
            let mut resp = axum::response::Response::new(axum::body::Body::empty());
            let headers = resp.headers_mut();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("application/grpc"),
            );
            headers.insert("grpc-status", axum::http::HeaderValue::from_static(GRPC_UNAVAILABLE));
            headers.insert(
                "grpc-message",
                axum::http::HeaderValue::from_static("request timed out"),
            );
            resp
        }
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

/// Applies every [`httpmw::HttpLayer`] contributed to [`httpmw::LAYER_SLOT`] onto `router`,
/// in CONTRIBUTION ORDER (first contributed = innermost, last = outermost), returning the
/// wrapped router. Called by [`crate::run`] AFTER the merged router is rate-limited, so a
/// contributed layer (the `metrics` recorder) wraps the limiter and records the `429`s it
/// issues. Each contribution is one-shot ([`httpmw::HttpLayer::apply`] consumes the
/// closure), so a re-drain cannot double-wrap. A process with no contributor (none list the
/// `metrics` module) gets the router back unchanged.
pub(crate) fn apply_http_layers(ctx: &Context, mut router: axum::Router) -> axum::Router {
    let layers = ctx.contributions::<httpmw::HttpLayer>(httpmw::LAYER_SLOT);
    for layer in &layers {
        router = layer.apply(router);
    }
    if !layers.is_empty() {
        tracing::info!(applied = layers.len(), "applied contributed HTTP layers");
    }
    router
}

/// Builds the `/readyz` response: the baseline DB ping (when a pool exists) plus every
/// contributed [`httpmw::ReadyCheck`]. All green → `200 ok`; any failure → `503` with a
/// JSON body mapping each FAILED check's name to `"failed"` or `"timed out"`; the error
/// text goes to the log only, never to the unauthenticated caller. Kept as a free
/// function so it is unit-testable without a live DB (pass `None` + failing checks). Each
/// check (the DB ping AND every contributed check) is individually bounded by `bound` —
/// the route closure passes [`READY_CHECK_TIMEOUT`]; tests pass a short bound so a hung
/// check fails fast instead of stalling the test suite for real wall-clock seconds.
const READY_FAILED: &str = "failed";
const READY_TIMED_OUT: &str = "timed out";

pub(crate) async fn readyz_response(
    pool: Option<&PgPool>,
    checks: Vec<httpmw::ReadyCheck>,
    bound: std::time::Duration,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let mut failures: std::collections::BTreeMap<String, &'static str> =
        std::collections::BTreeMap::new();
    if let Some(pool) = pool {
        match tokio::time::timeout(bound, sqlx::query("SELECT 1").execute(pool)).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                tracing::warn!(%err, "readyz db check failed");
                failures.insert("db".to_string(), READY_FAILED);
            }
            Err(_elapsed) => {
                tracing::warn!(?bound, "readyz db check timed out");
                failures.insert("db".to_string(), READY_TIMED_OUT);
            }
        }
    }
    for check in checks {
        let name = check.name().to_string();
        match tokio::time::timeout(bound, check.run()).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::warn!(check = %name, %err, "readyz check failed");
                failures.insert(name, READY_FAILED);
            }
            Err(_elapsed) => {
                tracing::warn!(check = %name, ?bound, "readyz check timed out");
                failures.insert(name, READY_TIMED_OUT);
            }
        }
    }
    if failures.is_empty() {
        (StatusCode::OK, "ok").into_response()
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, axum::Json(failures)).into_response()
    }
}
