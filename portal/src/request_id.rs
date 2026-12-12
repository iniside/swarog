//! The portal's own id of each request: [`tag`] draws it, runs the request inside a tracing span that carries it,
//! so the access log line and every line logged while the request is served name it, answers it in
//! `x-request-id` and keeps it in a task-local an error page reads ([`current`]). An incoming `x-request-id` is
//! dropped, never used: the id is always the portal's own.

use axum::extract::Request;
use axum::http::{HeaderName, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use rand::RngCore as _;
use tracing::Instrument as _;

use crate::auth::routes::safe_return_to;

/// The response header that carries the id.
pub(crate) const REQUEST_ID: HeaderName = HeaderName::from_static("x-request-id");

/// The request a task serves: its id and the page a Retry link reloads.
#[derive(Clone, Debug)]
pub(crate) struct RequestTag {
    /// 12 hex digits; pages show it as `req:<id>`.
    pub(crate) id: String,
    /// The path and query of the request, a local path (`/` when it is not one).
    pub(crate) retry: String,
}

tokio::task_local! {
    static REQUEST: RequestTag;
}

/// A fresh id: 6 random bytes as 12 hex digits.
fn fresh_id() -> String {
    let mut bytes = [0u8; 6];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The request this task serves; none outside [`tag`] (a unit test rendering a page directly).
pub(crate) fn current() -> Option<RequestTag> {
    REQUEST.try_with(Clone::clone).ok()
}

/// Gives the request a fresh id: the span around it, the task-local and the response's `x-request-id`.
pub(crate) async fn tag(mut request: Request, next: Next) -> Response {
    request.headers_mut().remove(REQUEST_ID);
    let id = fresh_id();
    let retry = safe_return_to(request.uri().path_and_query().map(|p| p.as_str()));
    let span = tracing::info_span!("request", id = %format!("req:{id}"));
    let tag = RequestTag { id: id.clone(), retry };
    let mut response = REQUEST.scope(tag, next.run(request).instrument(span)).await;
    response.headers_mut().insert(REQUEST_ID, HeaderValue::from_str(&id).expect("hex digits are header-safe"));
    response
}
