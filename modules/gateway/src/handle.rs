//! The per-request HTTP front handler: match, admit, decode, dispatch, encode.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use opsapi::{OpBinding, Operation, PathArgs};

use crate::keys::KeyCheck;
use crate::{
    admission_denial_response, api_key_header, bearer, error_response, op_error_response,
    stamp_route_pattern, success_response, FrontDoor, RouteTable, MAX_BODY_BYTES,
};

pub(crate) async fn handle(
    front: Arc<FrontDoor>,
    peer: Option<SocketAddr>,
    req: Request,
) -> Response {
    let (parts, body) = req.into_parts();
    let method = parts.method.as_str();
    let path = parts.uri.path();

    // Capture ONE table snapshot for the whole request — match AND dispatch run against the
    // same `Arc`, so a describe re-fetch swapping the table mid-request can never dispatch an
    // op matched in t1 against t2's pools/peers (no TOCTOU). `table()` returns an owned `Arc`,
    // so no `.clone()` is needed.
    let table = front.table();

    // (1) Match. A non-operation route is offered to the HTTP passthrough (Go's
    // reverse proxy: `/admin`, `/accounts/epic`, `/accounts/oidc` are HTML/browser flows
    // served by another process) — the body is still unconsumed, so the proxy streams it. When
    // no prefix is configured the passthrough returns 404, exactly as before. A proxied
    // request is labelled with its prefix pattern (e.g. `/admin/*`) so `metrics` records
    // it under one bounded series rather than the fixed `"unmatched"`.
    let (op, binding, path_args) = match table.find(method, path) {
        Some((route, args)) => (route.op.clone(), route.binding.clone(), args),
        None => {
            let proxy_pattern = front.proxy.pattern_for(path);
            let mut resp = front.proxy.forward(parts, body, peer).await;
            stamp_route_pattern(&mut resp, proxy_pattern);
            return resp;
        }
    };

    // Every response past a successful match — success, auth failure, decode/dispatch
    // error alike — is stamped with the op's route PATTERN (`op.path`, e.g. `/characters`
    // or `/characters/{id}`), which `metrics::record` reads in place of the absent
    // `MatchedPath` (the front door dispatches from an axum fallback).
    let pattern = op.path.clone();
    let mut resp =
        dispatch_matched_op(&front, &table, op, binding, path_args, parts.headers, body).await;
    stamp_route_pattern(&mut resp, Some(pattern));
    resp
}

/// Steps (2)–(6) for a matched operation: key check → auth-once → decode → dispatch →
/// encode. Split out of [`handle`] so the caller can stamp the route-pattern label on
/// EVERY outcome (including an early key/auth/decode failure) at one place.
async fn dispatch_matched_op(
    front: &FrontDoor,
    table: &RouteTable,
    op: Operation,
    binding: OpBinding,
    path_args: PathArgs,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // (2)+(3) Credential admission: the api-key check (post-match, pre-auth —
    // Decision 5's exact three-way, `AuthReq::None` included) THEN, for an AuthPlayer
    // op, the auth-once bearer verify — the WHOLE thing bounded by the process's
    // admission budget via [`FrontDoor::admit`], so a hung apikeys/accounts backend
    // surfaces as the existing 503 class instead of pinning the handler. The denial →
    // HTTP mapping is byte-identical to the pre-admit split paths.
    let identity = match front
        .admit(
            api_key_header(&headers).as_deref(),
            bearer(&headers).as_deref(),
            op.auth,
            KeyCheck::Policy(&op.method),
        )
        .await
    {
        Ok(id) => id,
        Err(denial) => return admission_denial_response(&denial),
    };

    // (4) Decode: bounded body + matched wildcards → the wire request both backends consume.
    let body_bytes = match axum::body::to_bytes(body, MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => return error_response(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };
    let body_opt: Option<&[u8]> = if body_bytes.is_empty() {
        None
    } else {
        Some(body_bytes.as_ref())
    };
    let wire_req = match (binding.decode)(body_opt, &path_args) {
        Ok(r) => r,
        Err(e) => return op_error_response(&e),
    };

    // (5) Dispatch on the topology-correct backend (Local in-process, else the Remote
    // peer over its self-healing round-robin pool — the pool recovers a dead instance
    // internally, so it is never evicted on a call error).
    let wire_resp = match table.dispatch(&op, identity, wire_req).await {
        Ok(r) => r,
        Err(e) => return op_error_response(&e),
    };

    // (6) Reduce the wire response to the external HTTP body + status.
    match (binding.encode)(&wire_resp) {
        // A non-OK domain outcome surfaces as an encode-Err carrying its Status.
        Err(e) => op_error_response(&e),
        // Ok → the op's declared success code with the domain-only body (may be empty).
        Ok((body, _status)) => success_response(op.success, body),
    }
}
