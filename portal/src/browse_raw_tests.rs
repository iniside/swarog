//! The Raw and Download routes: a file's content as text, never as a page, or saved under its name, read at the
//! branch or the revision the file page reads; a file in a form the portal cannot read, a folder, and an unknown
//! revision answer no content.

use axum::body::to_bytes;
use axum::http::{header, StatusCode};
use axum::response::Response;
use lore_wire::lore::model::v1::Fragment;
use lore_wire::lore::thin_client::v1::revision_tree_request::Query as TreeAt;

use super::branch_tests::unescaped;
use super::tests::{get, lore, node, node_of, page, pinnable, portal, sig, stored, REPO};
use crate::fake_issuer::FakeIssuer;
use crate::lore::content::CONTENT_CAP;
use crate::lore::fake_lore::{list, put, FakeLore};
use crate::pages_history::hex;

const PAGE: &[u8] = b"<html><script>alert(1)</script></html>\n";

/// `lore` whose root holds `index.html`, the text [`PAGE`].
fn html_file() -> FakeLore {
    let fake = lore(Vec::new());
    let page = stored(&fake, "index.html", PAGE);
    fake.state.lock().unwrap().tree = vec![page];
    fake
}

fn header_of<'a>(response: &'a Response, name: header::HeaderName) -> Option<&'a str> {
    response.headers().get(name).map(|value| value.to_str().unwrap())
}

async fn body_of(response: Response) -> Vec<u8> {
    to_bytes(response.into_body(), 1 << 22).await.unwrap().to_vec()
}

#[tokio::test]
async fn raw_serves_text_as_plain_text_never_as_a_page_and_download_as_an_attachment() {
    let issuer = FakeIssuer::start().await;
    let (app, session) = portal(&issuer, &html_file()).await;
    let r = format!("/r/{REPO}");

    let raw = get(&app, &format!("{r}/raw/index.html"), &session).await;
    assert_eq!(raw.status(), StatusCode::OK);
    assert_eq!(header_of(&raw, header::CONTENT_TYPE), Some("text/plain; charset=utf-8"));
    assert_eq!(header_of(&raw, header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
    assert_eq!(header_of(&raw, header::CONTENT_DISPOSITION), None);
    assert!(header_of(&raw, header::CONTENT_SECURITY_POLICY).is_some_and(|csp| csp.contains("script-src 'self'")));
    assert_eq!(body_of(raw).await, PAGE);

    let saved = get(&app, &format!("{r}/download/index.html"), &session).await;
    assert_eq!(saved.status(), StatusCode::OK);
    assert_eq!(
        header_of(&saved, header::CONTENT_TYPE),
        Some("application/octet-stream")
    );
    assert_eq!(header_of(&saved, header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
    let disposition = r#"attachment; filename="index.html"; filename*=UTF-8''index.html"#;
    assert_eq!(header_of(&saved, header::CONTENT_DISPOSITION), Some(disposition));
    assert_eq!(body_of(saved).await, PAGE);

    // The text page's Code/Raw switch and Download lead there.
    let (status, body) = page(&app, &format!("{r}/blob/index.html"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    let seg = format!(
        r#"<div class="seg"><a class="on" href="{r}/blob/index.html" aria-current="page">Code</a><a href="{r}/raw/index.html">Raw</a></div>"#
    );
    assert!(body.contains(&seg), "{body}");
    assert!(
        body.contains(&format!(
            r#"<a class="btn sm" href="{r}/download/index.html">Download</a>"#
        )),
        "{body}"
    );
    assert!(body.contains("HTML · 1 line"), "{body}");
}

#[tokio::test]
async fn binary_content_is_served_as_octet_stream_at_the_pinned_revision_and_the_asset_page_links_it() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    let on = format!("?rev={}&branch=feat%2Fx", hex(b"old"));

    for route in ["raw", "download"] {
        let response = get(&app, &format!("{r}/{route}/hero.psd{on}"), &session).await;
        assert_eq!(response.status(), StatusCode::OK, "{route}");
        assert_eq!(
            header_of(&response, header::CONTENT_TYPE),
            Some("application/octet-stream"),
            "{route}"
        );
        assert_eq!(
            header_of(&response, header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff"),
            "{route}"
        );
        assert_eq!(body_of(response).await, [0xff, 0xfe, 0x00], "{route}");
    }
    let trees = fake
        .state
        .lock()
        .unwrap()
        .trees
        .iter()
        .map(|tree| tree.query.clone())
        .collect::<Vec<_>>();
    assert!(
        !trees.is_empty() && trees.iter().all(|q| *q == Some(TreeAt::Signature(sig("old")))),
        "{trees:?}"
    );

    let (status, body) = page(&app, &format!("{r}/blob/hero.psd{on}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    assert!(
        body.contains(&format!(
            r#"<a class="btn sm" href="{r}/download/hero.psd{on}">Download</a>"#
        )),
        "{body}"
    );
    assert!(
        body.contains("Photoshop image · binary, not diffable as text"),
        "{body}"
    );
}

#[tokio::test]
async fn an_unknown_revision_a_folder_and_a_missing_file_serve_nothing() {
    let issuer = FakeIssuer::start().await;
    let (app, session) = portal(&issuer, &pinnable()).await;
    let r = format!("/r/{REPO}");
    let unknown = format!("?rev={}", hex(b"gone"));
    for path in [
        format!("{r}/raw/hero.psd{unknown}"),
        format!("{r}/download/hero.psd{unknown}"),
        format!("{r}/raw/hero.psd?rev=zz"),
        format!("{r}/raw/docs"),
        format!("{r}/download/gone.bin"),
        format!("{r}/raw/a/%2e%2e/hero.psd"),
    ] {
        let response = get(&app, &path, &session).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(header_of(&response, header::CONTENT_DISPOSITION), None, "{path}");
        assert_eq!(
            header_of(&response, header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_file_past_the_text_cap_is_served_and_its_page_links_download() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let content = vec![3; CONTENT_CAP as usize + 1];
    // Eight leaves of one fragment, and one of the byte left.
    let leaf = &content[..CONTENT_CAP as usize / 8];
    stored(&fake, "leaf", leaf);
    stored(&fake, "last", &[3]);
    let mut references = (0..8)
        .map(|i| (*blake3::hash(leaf).as_bytes(), i * leaf.len() as u64))
        .collect::<Vec<_>>();
    references.push((*blake3::hash(&[3]).as_bytes(), CONTENT_CAP));
    let payload = list(&references);
    let root = *blake3::hash(&payload).as_bytes();
    put(&fake, root, lorefragment::FRAGMENTED, payload, CONTENT_CAP + 1);
    fake.state.lock().unwrap().tree = vec![node_of("Frost.umap", root, 0)];
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    for route in ["raw", "download"] {
        let response = get(&app, &format!("{r}/{route}/Frost.umap"), &session).await;
        assert_eq!(response.status(), StatusCode::OK, "{route}");
        assert!(body_of(response).await == content, "{route}");
    }
    let (status, body) = page(&app, &format!("{r}/blob/Frost.umap"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    assert!(
        body.contains("Unreal level · larger than 1 MiB, not shown as text"),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            r#"<a class="btn sm" href="{r}/download/Frost.umap">Download</a>"#
        )),
        "{body}"
    );
}

/// The flag of a blob stored with Oodle, a codec the portal cannot decode (`crate::lore::content`).
const OODLE: u32 = lorefragment::OODLE2;

#[tokio::test]
async fn a_file_with_a_codec_the_portal_cannot_decode_is_not_served_and_its_page_draws_download_disabled() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(vec![node("Frost.umap", 0)]);
    let blob = Fragment {
        flags: OODLE,
        size_payload: 5,
        size_content: 10,
    };
    fake.state
        .lock()
        .unwrap()
        .blobs
        .insert(vec![7; 32], (blob, b"oodle".to_vec()));
    let (app, session) = portal(&issuer, &fake).await;
    let r = format!("/r/{REPO}");
    for route in ["raw", "download"] {
        let response = get(&app, &format!("{r}/{route}/Frost.umap"), &session).await;
        assert_eq!(
            header_of(&response, header::X_CONTENT_TYPE_OPTIONS),
            Some("nosniff"),
            "{route}"
        );
        assert_eq!(header_of(&response, header::CONTENT_DISPOSITION), None, "{route}");
        let (status, body) = page(&app, &format!("{r}/{route}/Frost.umap"), &session).await;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{route}: {body}");
        assert!(body.contains("The portal cannot serve this file"), "{route}: {body}");
    }
    let (status, body) = page(&app, &format!("{r}/blob/Frost.umap"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    assert!(
        body.contains("Unreal level · not stored in a form the portal can preview (Oodle, or obliterated)"),
        "{body}"
    );
    assert!(
        body.contains(r#"<button class="btn sm" type="button" disabled"#) && !body.contains("/download/"),
        "{body}"
    );
}
