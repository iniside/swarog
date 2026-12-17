//! The visitor's IP, resolved once per request ([`scope`]) and sent on as the one `X-Forwarded-For` hop of
//! every gateway and issuer call made while the request is served ([`forward`]).

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::middleware::Next;
use axum::response::Response;

use crate::limiter::client_ip;
use crate::Portal;

tokio::task_local! {
    static VISITOR: IpAddr;
}

/// The client behind a request, as [`client_ip`] resolves it with `PORTAL_TRUSTED_PROXIES`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Visitor(pub(crate) IpAddr);

/// Serves `request` with its visitor in its extensions and in scope for [`forward`].
pub(crate) async fn scope(
    State(portal): State<Arc<Portal>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let visitor = client_ip(peer.ip(), request.headers(), &portal.config.trusted_proxies);
    request.extensions_mut().insert(Visitor(visitor));
    VISITOR.scope(visitor, next.run(request)).await
}

/// `request` with the visitor in scope as its `X-Forwarded-For`; outside a request, `request` as it is.
pub(crate) fn forward(request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    match VISITOR.try_with(|visitor| *visitor) {
        Ok(visitor) => request.header("x-forwarded-for", visitor.to_string()),
        Err(_) => request,
    }
}
