//! The portal's embedded web assets: the design-system CSS and the theme script of the
//! portal mockups, compiled into the binary and served ungated (a static file leaks nothing).

use std::sync::Arc;

use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;

use crate::Portal;

pub(crate) const TOKENS_CSS: &str = include_str!("../../UILayout/design-system/tokens.css");
pub(crate) const BUNDLE_CSS: &str = include_str!("../../UILayout/design-system/components/bundle.css");
pub(crate) const BOOT_JS: &str = include_str!("../../UILayout/portal/assets/boot.js");

const CSS: &str = "text/css; charset=utf-8";
const JS: &str = "application/javascript; charset=utf-8";

/// The asset routes, under `/assets/`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route("/assets/tokens.css", get(|| async { ([(header::CONTENT_TYPE, CSS)], TOKENS_CSS).into_response() }))
        .route("/assets/bundle.css", get(|| async { ([(header::CONTENT_TYPE, CSS)], BUNDLE_CSS).into_response() }))
        .route("/assets/boot.js", get(|| async { ([(header::CONTENT_TYPE, JS)], BOOT_JS).into_response() }))
}
