//! The viewer script's route: its address follows its bytes, and it is compressed for who takes that.

use std::io::Read as _;

use axum::body::{to_bytes, Body};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use tower::ServiceExt as _;

use super::*;

async fn ask(method: Method, path: &str, accept: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let config = crate::tests::load(&crate::tests::complete()).expect("complete config");
    let portal = Portal::new(config, crate::Timeouts::DEFAULT).expect("portal");
    let mut request = Request::builder().method(method).uri(path);
    if let Some(accept) = accept {
        request = request.header(header::ACCEPT_ENCODING, accept);
    }
    let app = routes().with_state(Arc::new(portal));
    let response = app.oneshot(request.body(Body::empty()).unwrap()).await.unwrap();
    let (parts, body) = response.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap().to_vec();
    (parts.status, parts.headers, body)
}

#[tokio::test]
async fn the_viewer_is_kept_for_a_year_under_the_hash_of_its_bytes() {
    let hash = format!("{:x}", Sha256::digest(VIEWER_JS));
    assert_eq!(viewer_path(), format!("/assets/viewer.{}.js", &hash[..16]));
    let (status, headers, body) = ask(Method::GET, viewer_path(), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, VIEWER_JS);
    assert_eq!(headers[header::CONTENT_TYPE], JS);
    assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
    assert_eq!(headers[header::VARY], "accept-encoding");
    assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(headers.get(header::CONTENT_ENCODING), None);
    // The address of another build answers nothing, so no cache keeps this one under it.
    for other in ["/assets/viewer.0000000000000000.js", "/assets/viewer.js"] {
        assert_eq!(ask(Method::GET, other, None).await.0, StatusCode::NOT_FOUND, "{other}");
    }
}

#[tokio::test]
async fn gzip_goes_to_who_takes_it_and_holds_the_same_file() {
    for accept in ["gzip", "br, gzip;q=0.5", "GZIP", "deflate, *"] {
        let (_, headers, body) = ask(Method::GET, viewer_path(), Some(accept)).await;
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip", "{accept}");
        assert_eq!(headers[header::VARY], "accept-encoding");
        assert!(body.len() < VIEWER_JS.len() / 2, "{}", body.len());
        let mut plain = Vec::new();
        GzDecoder::new(body.as_slice()).read_to_end(&mut plain).unwrap();
        assert_eq!(plain, VIEWER_JS, "{accept}");
    }
    for accept in ["br", "gzip;q=0", "gzip;Q=0", "gzip;q=0, *", "*;q=0", "identity", ""] {
        let (_, headers, body) = ask(Method::GET, viewer_path(), Some(accept)).await;
        assert_eq!(headers.get(header::CONTENT_ENCODING), None, "{accept}");
        assert_eq!(body, VIEWER_JS, "{accept}");
    }
}

#[tokio::test]
async fn the_licence_the_built_file_names_is_served_beside_it() {
    let first = VIEWER_JS.split(|byte| *byte == b'\n').next().unwrap();
    assert!(String::from_utf8_lossy(first).contains("licence viewer.LICENSE.txt"));
    let (status, headers, body) = ask(Method::GET, "/assets/viewer.LICENSE.txt", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "text/plain; charset=utf-8");
    assert!(String::from_utf8(body).unwrap().contains("three.js authors"));
}
