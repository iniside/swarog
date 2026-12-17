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
pub(crate) const FONTS_CSS: &str = include_str!("../../UILayout/design-system/fonts.css");
pub(crate) const INTER_REGULAR: &[u8] = include_bytes!("../../UILayout/design-system/fonts/Inter-Regular.woff2");
pub(crate) const INTER_MEDIUM: &[u8] = include_bytes!("../../UILayout/design-system/fonts/Inter-Medium.woff2");
pub(crate) const INTER_BOLD: &[u8] = include_bytes!("../../UILayout/design-system/fonts/Inter-Bold.woff2");
pub(crate) const BOOT_JS: &str = include_str!("../../UILayout/portal/assets/boot.js");

const CSS: &str = "text/css; charset=utf-8";
const WOFF2: &str = "font/woff2";
const JS: &str = "application/javascript; charset=utf-8";

/// The asset routes, under `/assets/`.
pub(crate) fn routes() -> Router<Arc<Portal>> {
    Router::new()
        .route(
            "/assets/tokens.css",
            get(|| async { ([(header::CONTENT_TYPE, CSS)], TOKENS_CSS).into_response() }),
        )
        .route(
            "/assets/fonts.css",
            get(|| async { ([(header::CONTENT_TYPE, CSS)], FONTS_CSS).into_response() }),
        )
        .route(
            "/assets/fonts/Inter-Regular.woff2",
            get(|| async { ([(header::CONTENT_TYPE, WOFF2)], INTER_REGULAR).into_response() }),
        )
        .route(
            "/assets/fonts/Inter-Medium.woff2",
            get(|| async { ([(header::CONTENT_TYPE, WOFF2)], INTER_MEDIUM).into_response() }),
        )
        .route(
            "/assets/fonts/Inter-Bold.woff2",
            get(|| async { ([(header::CONTENT_TYPE, WOFF2)], INTER_BOLD).into_response() }),
        )
        .route(
            "/assets/bundle.css",
            get(|| async { ([(header::CONTENT_TYPE, CSS)], BUNDLE_CSS).into_response() }),
        )
        .route(
            "/assets/boot.js",
            get(|| async { ([(header::CONTENT_TYPE, JS)], BOOT_JS).into_response() }),
        )
}
