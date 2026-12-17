//! Response rendering: screens, toasts, the error page and htmx redirects.

use std::collections::HashMap;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::engine::manifests::Snapshot;
use crate::render::{self, ActionResultView, Crumb, MissingView};
use crate::see_other;

use super::views::shell;
use super::{Ctx, Portal};

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

pub(super) fn html(status: StatusCode, rendered: Result<String, minijinja::Error>) -> Response {
    match rendered {
        Ok(body) => (status, [(header::CONTENT_TYPE, "text/html; charset=utf-8")], body).into_response(),
        Err(e) => {
            tracing::error!(err = %e, "admin render failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "render failed").into_response()
        }
    }
}

pub(super) fn screen<V: Serialize>(p: &Portal, name: &str, view: &V) -> Response {
    screen_with(p, StatusCode::OK, name, view)
}

pub(super) fn screen_with<V: Serialize>(p: &Portal, status: StatusCode, name: &str, view: &V) -> Response {
    html(status, render::screen_page(&p.st.env, name, view))
}

/// A toast always lands in `#modal-root`, whatever the request targeted, so it never
/// replaces a panel form.
pub(super) fn toast_as(p: &Portal, status: StatusCode, text: String, tone: &'static str) -> Response {
    let view = ActionResultView {
        modal: None,
        toast: Some(text),
        tone,
    };
    let mut resp = html(status, render::fragment(&p.st.env, "modal.html", "result", &view));
    resp.headers_mut()
        .insert("hx-retarget", HeaderValue::from_static("#modal-root"));
    resp.headers_mut()
        .insert("hx-reswap", HeaderValue::from_static("innerHTML"));
    resp
}

pub(super) fn toast(p: &Portal, status: StatusCode, text: String) -> Response {
    toast_as(p, status, text, "err")
}

pub(super) fn not_found(p: &Portal, what: &str) -> Response {
    toast(p, StatusCode::NOT_FOUND, format!("{what}: not found"))
}

pub(super) fn is_htmx(headers: &HeaderMap) -> bool {
    headers.get("hx-request").is_some_and(|v| v.as_bytes() == b"true")
}

pub(super) struct Missing {
    pub(super) status: StatusCode,
    pub(super) what: String,
    pub(super) title: &'static str,
    pub(super) detail: String,
}

/// A failed full-page GET: the shell around the error state, or the toast when htmx asked.
pub(super) async fn missing_page(
    p: &Portal,
    ctx: &Ctx,
    snapshot: &Snapshot,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    miss: Missing,
) -> Response {
    if is_htmx(headers) {
        return match miss.status {
            StatusCode::NOT_FOUND => not_found(p, &miss.what),
            status => toast(p, status, miss.detail),
        };
    }
    let crumbs = vec![Crumb {
        label: miss.title.to_string(),
        href: None,
    }];
    let view = MissingView {
        shell: shell(p, ctx, snapshot, query, None, crumbs).await,
        title: miss.title.to_string(),
        detail: miss.detail,
    };
    screen_with(p, miss.status, "missing", &view)
}

/// A redirect an htmx request follows itself (`HX-Redirect`), else a 303.
pub(super) fn redirect(headers: &HeaderMap, target: &str) -> Response {
    if headers.contains_key("hx-request") {
        let value = HeaderValue::from_str(target).unwrap_or_else(|_| HeaderValue::from_static("/admin"));
        (StatusCode::OK, [("hx-redirect", value)]).into_response()
    } else {
        see_other(target)
    }
}
