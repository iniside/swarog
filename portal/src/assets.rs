//! The portal's embedded web assets: the design-system CSS and the theme script of the
//! portal mockups, compiled into the binary and served ungated (a static file leaks nothing).

use std::io::Write as _;
use std::sync::{Arc, LazyLock};

use axum::http::{header, HeaderMap, HeaderValue};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use flate2::write::GzEncoder;
use flate2::Compression;
use sha2::{Digest, Sha256};

use crate::Portal;

pub(crate) const TOKENS_CSS: &str = include_str!("../../UILayout/design-system/tokens.css");
pub(crate) const BUNDLE_CSS: &str = include_str!("../../UILayout/design-system/components/bundle.css");
pub(crate) const FONTS_CSS: &str = include_str!("../../UILayout/design-system/fonts.css");
pub(crate) const INTER_REGULAR: &[u8] = include_bytes!("../../UILayout/design-system/fonts/Inter-Regular.woff2");
pub(crate) const INTER_MEDIUM: &[u8] = include_bytes!("../../UILayout/design-system/fonts/Inter-Medium.woff2");
pub(crate) const INTER_BOLD: &[u8] = include_bytes!("../../UILayout/design-system/fonts/Inter-Bold.woff2");
pub(crate) const BOOT_JS: &str = include_str!("../../UILayout/portal/assets/boot.js");

/// The model viewer built in `portal/viewer`; `viewer_tests` holds it to its sources.
const VIEWER_JS: &[u8] = include_bytes!("../viewer/built/viewer.js");
/// The licence of the code in the viewer, which its first line names.
const VIEWER_LICENCE: &str = include_str!("../viewer/built/viewer.LICENSE.txt");
/// For an address that holds the hash of its bytes: what it answers never changes.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// The viewer's address, from the hash of the bytes it serves, and its gzip form.
static VIEWER: LazyLock<(String, Vec<u8>)> = LazyLock::new(|| {
    let hash = format!("{:x}", Sha256::digest(VIEWER_JS));
    let mut gzip = GzEncoder::new(Vec::new(), Compression::best());
    gzip.write_all(VIEWER_JS).expect("a Vec takes every write");
    let gzip = gzip.finish().expect("a Vec takes every write");
    (format!("/assets/viewer.{}.js", &hash[..16]), gzip)
});

/// The address of the viewer script this build serves.
pub(crate) fn viewer_path() -> &'static str {
    &VIEWER.0
}

async fn viewer(request: HeaderMap) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(JS));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE));
    headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if accepts_gzip(&request) {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        return (headers, VIEWER.1.as_slice()).into_response();
    }
    (headers, VIEWER_JS).into_response()
}

/// Whether `Accept-Encoding` names gzip, or `*` when it does not name gzip, with a weight other than zero.
fn accepts_gzip(request: &HeaderMap) -> bool {
    let (mut gzip, mut any) = (None, None);
    let values = request.get_all(header::ACCEPT_ENCODING);
    for item in values
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|v| v.split(','))
    {
        let mut parts = item.split(';').map(str::trim);
        let coding = parts.next().unwrap_or_default();
        let weight = parts.find_map(|part| part.strip_prefix("q=").or_else(|| part.strip_prefix("Q=")));
        let taken = weight.is_none_or(|q| q.parse::<f32>().is_ok_and(|q| q > 0.0));
        if coding.eq_ignore_ascii_case("gzip") {
            gzip = Some(taken);
        } else if coding == "*" {
            any = Some(taken);
        }
    }
    gzip.or(any).unwrap_or(false)
}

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
        .route(viewer_path(), get(viewer))
        .route(
            "/assets/viewer.LICENSE.txt",
            get(|| async {
                let headers = [
                    (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ];
                (headers, VIEWER_LICENCE).into_response()
            }),
        )
}

#[cfg(test)]
#[path = "assets_tests.rs"]
mod tests;
