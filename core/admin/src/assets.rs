//! The admin portal's embedded web assets — the design-system CSS, the portal CSS,
//! the admin JS and vendored htmx — and the ungated handler that serves them.

use axum::http::header;
use axum::response::{IntoResponse, Response};

pub(crate) const TOKENS_CSS: &str = include_str!("../../../UILayout/design-system/tokens.css");
pub(crate) const BUNDLE_CSS: &str = include_str!("../../../UILayout/design-system/components/bundle.css");
pub(crate) const FONTS_CSS: &str = include_str!("../../../UILayout/design-system/fonts.css");
pub(crate) const INTER_REGULAR: &[u8] = include_bytes!("../../../UILayout/design-system/fonts/Inter-Regular.woff2");
pub(crate) const INTER_MEDIUM: &[u8] = include_bytes!("../../../UILayout/design-system/fonts/Inter-Medium.woff2");
pub(crate) const INTER_BOLD: &[u8] = include_bytes!("../../../UILayout/design-system/fonts/Inter-Bold.woff2");
pub(crate) const PORTAL_CSS: &str = include_str!("portal.css");
pub(crate) const ADMIN_JS: &str = include_str!("admin.js");
/// Vendored, pinned htmx 2.0.4.
pub(crate) const HTMX_JS: &str = include_str!("htmx.min.js");

// ---------------------------------------------------------------------------
// Handlers: static assets
// ---------------------------------------------------------------------------

pub(crate) const CSS: &str = "text/css; charset=utf-8";
pub(crate) const JS: &str = "application/javascript; charset=utf-8";
pub(crate) const WOFF2: &str = "font/woff2";

/// An embedded asset, ungated: a static file leaks nothing, and the CSP requires scripts
/// to be same-origin files.
pub(crate) async fn asset(content_type: &'static str, body: &'static str) -> Response {
    ([(header::CONTENT_TYPE, content_type)], body).into_response()
}

pub(crate) async fn font(body: &'static [u8]) -> Response {
    ([(header::CONTENT_TYPE, WOFF2)], body).into_response()
}
