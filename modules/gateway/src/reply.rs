//! The front-door response grammar: the `{status, err}` envelope, the request body
//! cap, and the response constructors every front plane answers with.

use axum::body::Body;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use opsapi::{Error, Status};

/// Caps the request body the gateway buffers before decoding an operation, so a
/// hostile client cannot make the front-handler allocate without bound. 1 MiB is
/// comfortably above any user operation's request (matches Go's `maxBodyBytes`,
/// and `edge::MAX_CLIENT_FRAME` mirrors it on the QUIC plane).
pub(crate) const MAX_BODY_BYTES: usize = 1 << 20;

/// A front-originated response envelope matching EXACTLY the shape the `#[rpc]`
/// macro generates (`tools/rpc-macro`'s `gen_response_struct`): the field is **`err`**
/// (not `error`), an empty `err` is omitted (`skip_serializing_if`), and [`Status`]
/// serializes as its bare variant name. Emitting the macro's own grammar means a
/// a client decodes ONE envelope shape whether the outcome came from the
/// provider or from the front. (Value-typed responses also carry a `#[serde(default)]`
/// `value` field, so its absence here still parses on the generated client.)
#[derive(serde::Serialize)]
struct FrontEnvelope<'a> {
    status: Status,
    #[serde(skip_serializing_if = "str::is_empty")]
    err: &'a str,
}

/// Serializes a front-originated domain outcome as the generated `{status, err}`
/// envelope (see [`FrontEnvelope`]).
pub(crate) fn front_envelope(status: Status, err: &str) -> Vec<u8> {
    serde_json::to_vec(&FrontEnvelope { status, err })
        .expect("front envelope serialization cannot fail")
}

/// Inserts the metrics route-pattern label into a response's extensions (a no-op when
/// `pattern` is `None`, e.g. an unmatched request with no proxy prefix, which stays
/// `"unmatched"`). Read back by `metrics::record`.
pub(crate) fn stamp_route_pattern(resp: &mut Response, pattern: Option<String>) {
    if let Some(p) = pattern {
        resp.extensions_mut().insert(httpmw::RoutePattern::new(p));
    }
}

/// A plain text error response at an explicit HTTP status.
pub(crate) fn error_response(status: StatusCode, msg: &str) -> Response {
    nosniff((status, msg.to_string()).into_response())
}

/// Every reply this module builds goes through here, so none can be content-sniffed.
fn nosniff(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    resp
}

/// Maps an operation [`Error`]'s domain [`Status`] onto its HTTP status and writes the
/// message (mirrors Go's `writeOpError`/`httpStatus`).
pub(crate) fn op_error_response(e: &Error) -> Response {
    let code =
        StatusCode::from_u16(e.status.http()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    error_response(code, &e.msg)
}

/// Writes a successful op response: the declared `success` code, plus the JSON body if
/// non-empty (a 204-style op returns an empty body).
pub(crate) fn success_response(success: u16, body: Option<Vec<u8>>) -> Response {
    nosniff(success_body(success, body))
}

fn success_body(success: u16, body: Option<Vec<u8>>) -> Response {
    let code = StatusCode::from_u16(success).unwrap_or(StatusCode::OK);
    match body {
        Some(b) if !b.is_empty() => {
            let mut resp = Response::new(Body::from(b));
            *resp.status_mut() = code;
            resp.headers_mut()
                .insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
            resp
        }
        _ => {
            let mut resp = Response::new(Body::empty());
            *resp.status_mut() = code;
            resp
        }
    }
}
