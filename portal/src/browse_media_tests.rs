//! The media route and the file page that shows from it: which files are served inline and under which headers, the
//! image limit, who may read, the images' own places, and what the page draws.

use std::time::Duration;

use axum::http::{header, HeaderMap, HeaderName, Method, StatusCode};
use lore_wire::lore::thin_client::v1::revision_tree_response::Payload;
use lore_wire::lore::thin_client::v1::{Revision, RevisionTreeResponse};
use tonic::codegen::Bytes;

use super::super::branch_tests::unescaped;
use super::super::tests::{
    anonymous_portal, anonymous_tuned, lore, node_of, page, pinnable, portal, repository, stored, tuned, PUBLIC_ONLY,
    REPO, SHARED,
};
use super::super::transfer_tests::{ask, body_of, dial, holding, listed, served, text_of, HOLE, PRIVATE};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::{FakeIssuer, USER_ID};
use crate::lore::fake_lore::FakeLore;
use crate::media::tests::SAMPLES;
use crate::media::{Kind, MAX_IMAGE};
use crate::pages_history::hex;
use crate::transfers::{Limits, Reader, Slots};
use crate::visitor::Visitor;

const POLICY: &str = "default-src 'none'; sandbox";
const CORP: HeaderName = HeaderName::from_static("cross-origin-resource-policy");
const PNG: &[u8] = SAMPLES[0].2;
const MP4: &[u8] = SAMPLES[7].2;
const SVG: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>";

/// The file node `file` with the size `claimed` in its tree.
fn claiming(mut file: RevisionTreeResponse, claimed: u64) -> RevisionTreeResponse {
    if let Some(Payload::Node(node)) = &mut file.payload {
        node.size = claimed;
    }
    file
}

/// The id of `main`'s tip in `fake`, which its `RevisionInfo` then knows, as a page's media links ask for it.
fn tip(fake: &FakeLore) -> String {
    let tip = Revision {
        signature: Bytes::from_static(&[1; 32]),
        number: 1,
        ..Default::default()
    };
    fake.state.lock().unwrap().revisions.insert(vec![1; 32], tip);
    hex(&[1; 32])
}

/// A file node at `path` of `size` bytes: `first` and `path`, then a hole. A list's hash does not cover its size, so
/// the path keeps two files apart.
fn padded(fake: &FakeLore, path: &str, first: &[u8], size: u64) -> RevisionTreeResponse {
    let first = &[first, path.as_bytes()].concat()[..];
    stored(fake, "leaf", first);
    let leaf = *blake3::hash(first).as_bytes();
    let rest = size - first.len() as u64;
    claiming(listed(fake, path, &[(leaf, first.len() as u64), (HOLE, rest)]), size)
}

fn assert_inline(headers: &HeaderMap, what: &str) {
    assert_eq!(
        text_of(headers, header::CONTENT_SECURITY_POLICY),
        Some(POLICY),
        "{what}"
    );
    assert_eq!(headers.get_all(header::CONTENT_SECURITY_POLICY).iter().count(), 1);
    assert_eq!(text_of(headers, CORP), Some("same-origin"), "{what}");
    assert_eq!(text_of(headers, header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
    assert_eq!(text_of(headers, header::REFERRER_POLICY), Some("same-origin"));
    assert_eq!(headers.get(header::CONTENT_DISPOSITION), None);
}

/// The headers of any other answer of the portal: its own policy, which runs its script.
fn assert_not_inline(headers: &HeaderMap, what: &str) {
    let policy = text_of(headers, header::CONTENT_SECURITY_POLICY).unwrap();
    assert!(policy.contains("script-src 'self';"), "{what}: {policy}");
    assert_eq!(headers.get(CORP), None, "{what}");
    assert_eq!(text_of(headers, header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
}

#[tokio::test]
async fn each_format_is_served_with_its_type_under_the_policy_of_its_own() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let (app, session) = portal(&issuer, &fake).await;
    let types = [
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "audio/wav",
        "audio/mpeg",
        "audio/ogg",
        "video/mp4",
        "video/webm",
        "model/gltf-binary",
    ];
    for ((_, extensions, content), kind) in SAMPLES.iter().zip(types) {
        let name = format!("a.{}", extensions[0].to_uppercase());
        holding(&fake, vec![stored(&fake, &name, content)]);
        let path = format!("/r/{REPO}/media/{name}");
        let whole = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        assert_eq!(whole.status(), StatusCode::OK, "{name}");
        assert_eq!(text_of(whole.headers(), header::CONTENT_TYPE), Some(kind));
        assert_inline(whole.headers(), &name);
        let tag = whole.headers()[header::ETAG].to_str().unwrap().to_string();
        assert_eq!(body_of(whole).await, *content);
        // A browser takes the headers of each of these over the stored ones.
        for (method, condition, status) in [
            (Method::HEAD, ("accept", "*/*"), StatusCode::OK),
            (Method::GET, ("if-none-match", tag.as_str()), StatusCode::NOT_MODIFIED),
            (Method::GET, ("range", "bytes=4-6"), StatusCode::PARTIAL_CONTENT),
            (Method::GET, ("range", "bytes=900-"), StatusCode::RANGE_NOT_SATISFIABLE),
        ] {
            let answer = ask(&app, method, &path, Some(&session), &[condition]).await;
            assert_eq!(answer.status(), status, "{name} {condition:?}");
            assert_inline(answer.headers(), &format!("{name} {condition:?}"));
        }
        for route in ["raw", "download"] {
            let path = format!("/r/{REPO}/{route}/{name}");
            let other = ask(&app, Method::GET, &path, Some(&session), &[]).await;
            assert_eq!(other.status(), StatusCode::OK);
            assert_ne!(text_of(other.headers(), header::CONTENT_TYPE), Some(kind), "{route}");
            assert_not_inline(other.headers(), route);
        }
    }
}

#[tokio::test]
async fn a_name_or_first_bytes_of_anything_else_are_415() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let (app, session) = portal(&issuer, &fake).await;
    let html = b"<!doctype html><script>alert(1)</script>";
    // The start decides for a range and for a condition too.
    let conditions = [
        &[][..],
        &[("range", "bytes=4-")],
        &[("range", "bytes=900-")],
        &[("if-none-match", "*")],
    ];
    let files = [
        ("a.png", SVG),
        ("a.jpg", html),
        ("a.gif", b"text"),
        ("a.webp", b"%PDF-1.7"),
        ("a.mp4", PNG),
        ("a.mp3", b"\xff\xfe<\0h\0t\0m\0l\0>\0"),
        ("a.png", MP4),
    ];
    for (name, content) in files {
        holding(&fake, vec![stored(&fake, name, content)]);
        let path = format!("/r/{REPO}/media/{name}");
        for condition in conditions {
            let refused = ask(&app, Method::GET, &path, Some(&session), condition).await;
            assert_eq!(
                refused.status(),
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "{name} {condition:?}"
            );
            assert_not_inline(refused.headers(), name);
            let kind = text_of(refused.headers(), header::CONTENT_TYPE);
            assert_eq!(kind, Some("text/plain; charset=utf-8"));
            assert_eq!(refused.headers().get(header::ETAG), None);
            let body = body_of(refused).await;
            assert!(!body.windows(6).any(|part| content.starts_with(part)), "{name}");
        }
    }
    holding(&fake, vec![node_of("a.png", HOLE, 0)]);
    let empty = ask(
        &app,
        Method::GET,
        &format!("/r/{REPO}/media/a.png"),
        Some(&session),
        &[],
    )
    .await;
    assert_eq!(empty.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let asked = fake.seen().len();
    for name in ["a.svg", "a.html", "a.pdf", "a", ".png", "a.png.svg"] {
        let path = format!("/r/{REPO}/media/{name}");
        let refused = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        assert_eq!(refused.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE, "{name}");
        assert_not_inline(refused.headers(), name);
    }
    assert_eq!(fake.seen().len(), asked, "the name alone refuses");
    let gone = ask(
        &app,
        Method::GET,
        &format!("/r/{REPO}/media/gone.png"),
        Some(&session),
        &[],
    )
    .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);
    assert_not_inline(gone.headers(), "a state page keeps its styles");
}

#[tokio::test]
async fn a_video_past_the_image_limit_is_sought_by_ranges() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let size = 3 * MAX_IMAGE;
    holding(&fake, vec![padded(&fake, "a.mp4", MP4, size)]);
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/media/a.mp4");
    for (range, start, length) in [("bytes=0-3", 0, 4), ("bytes=70000000-70000099", 70_000_000, 100)] {
        let part = ask(&app, Method::GET, &path, Some(&session), &[("range", range)]).await;
        assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(text_of(part.headers(), header::CONTENT_TYPE), Some("video/mp4"));
        let shown = format!("bytes {start}-{}/{size}", start + length - 1);
        assert_eq!(text_of(part.headers(), header::CONTENT_RANGE), Some(shown.as_str()));
        assert_inline(part.headers(), range);
        let wanted = if start == 0 { MP4[..4].to_vec() } else { vec![0; length] };
        assert_eq!(body_of(part).await, wanted);
    }
}

#[tokio::test]
async fn an_image_past_32_mib_is_415_whatever_its_tree_claims() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let files = vec![
        padded(&fake, "most.png", PNG, MAX_IMAGE),
        padded(&fake, "more.png", PNG, MAX_IMAGE + 1),
        claiming(padded(&fake, "small.png", PNG, MAX_IMAGE + 1), 10),
    ];
    holding(&fake, files);
    let (app, session) = portal(&issuer, &fake).await;
    let status = async |name: &str| {
        let path = format!("/r/{REPO}/media/{name}");
        ask(&app, Method::HEAD, &path, Some(&session), &[]).await.status()
    };
    assert_eq!(status("most.png").await, StatusCode::OK);
    let opened = fake.state.lock().unwrap().gets.len();
    assert_eq!(status("more.png").await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert_eq!(fake.state.lock().unwrap().gets.len(), opened, "it is not opened");
    assert_eq!(status("small.png").await, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    for name in ["more.png", "small.png"] {
        let (status, body) = page(&app, &format!("/r/{REPO}/blob/{name}"), &session).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("PNG image · larger than 32 MiB, not shown"), "{body}");
        assert!(body.contains("No preview") && !body.contains("<img"), "{body}");
        assert!(
            unescaped(&body).contains(&format!("/r/{REPO}/download/{name}")),
            "{body}"
        );
    }
}

/// `a.png` in the signed-in user's own list (`SHARED`) and the public one (`SHARED`, `PUBLIC_ONLY`).
fn shared() -> FakeLore {
    let fake = lore(Vec::new());
    holding(&fake, vec![stored(&fake, "a.png", PNG)]);
    let mut state = fake.state.lock().unwrap();
    state.repositories = vec![repository(SHARED, "shared-game")];
    state.public = vec![
        repository(SHARED, "shared-game"),
        repository(PUBLIC_ONLY, "public-demo"),
    ];
    drop(state);
    fake
}

#[tokio::test]
async fn a_visitor_sees_a_public_image_and_learns_nothing_of_a_private_one() {
    let issuer = FakeIssuer::start().await;
    let fake = shared();
    let (app, _, _, _) = anonymous_portal(&issuer, &fake, true).await;
    let public = ask(&app, Method::GET, &format!("/r/{SHARED}/media/a.png"), None, &[]).await;
    assert_eq!(public.status(), StatusCode::OK);
    assert_inline(public.headers(), "a visitor's");
    assert_eq!(body_of(public).await, PNG);
    for query in [String::new(), format!("?rev={}", hex(&[1; 32]))] {
        for (name, status) in [
            ("a.png", StatusCode::NOT_FOUND),
            ("a.svg", StatusCode::UNSUPPORTED_MEDIA_TYPE),
        ] {
            let mut answers = Vec::new();
            for id in [PRIVATE, "00000000000000000000000000000001"] {
                let path = format!("/r/{id}/media/{name}{query}");
                let answer = ask(&app, Method::GET, &path, None, &[("if-none-match", "*")]).await;
                assert_eq!(answer.status(), status, "{path}");
                let body = String::from_utf8(body_of(answer).await).unwrap().replace(id, "ID");
                answers.push(body.split("req:").next().unwrap().to_string());
            }
            assert_eq!(answers[0], answers[1]);
        }
    }
    let (closed, _, _, _) = anonymous_portal(&issuer, &fake, false).await;
    for name in ["a.png", "a.svg"] {
        let path = format!("/r/{SHARED}/media/{name}");
        let answer = ask(&closed, Method::GET, &path, None, &[]).await;
        assert_eq!(answer.status(), StatusCode::SEE_OTHER, "to the sign-in page");
    }
}

#[tokio::test]
async fn a_hostile_name_stays_a_name_on_the_page_and_in_the_address() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let name = "a\" onerror=\"x?rev=0#<script>&.png";
    holding(&fake, vec![stored(&fake, name, PNG)]);
    tip(&fake);
    let (app, session) = portal(&issuer, &fake).await;
    let encoded = "a%22%20onerror%3D%22x%3Frev%3D0%23%3Cscript%3E%26.png";
    let (status, body) = page(&app, &format!("/r/{REPO}/blob/{encoded}"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let tag = body.split("<img ").nth(1).expect("an image").split('>').next().unwrap();
    assert!(!tag.contains("onerror=\"") && !body.contains("<script>&"), "{tag}");
    let src = tag.split('"').nth(1).unwrap().replace("&#x2f;", "/");
    assert!(!src.contains(['<', ' ', '#']), "{src}");
    let image = ask(&app, Method::GET, &src, Some(&session), &[]).await;
    assert_eq!(image.status(), StatusCode::OK, "{src}");
    assert_eq!(body_of(image).await, PNG);
    for broken in ["a%0D%0ASet-Cookie:%20x=1.png", "a/%2e%2e/a.png", "%2e%2e/a.png"] {
        let path = format!("/r/{REPO}/media/{broken}");
        let answer = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{broken}");
        assert_eq!(answer.headers().get(header::SET_COOKIE), None);
    }
}

#[tokio::test]
async fn the_page_draws_an_image_or_a_player_at_the_revision_it_shows() {
    let issuer = FakeIssuer::start().await;
    let fake = pinnable();
    let (app, session) = portal(&issuer, &fake).await;
    let (old, tip) = (hex(b"old"), hex(&[1; 32]));
    let labels = ["PNG", "JPEG", "GIF", "WebP", "WAV", "MP3", "Ogg", "MP4", "WebM", "GLB"];
    for ((format, extensions, content), label) in SAMPLES.iter().zip(labels) {
        let name = format!("a.{}", extensions[0]);
        let file = stored(&fake, &name, content);
        fake.state.lock().unwrap().levels.insert(String::new(), vec![file]);
        for (query, revision, alt) in [
            (String::new(), &tip, format!("{name} on main")),
            (format!("?rev={old}"), &old, format!("{name} at rev:5")),
        ] {
            let (status, body) = page(&app, &format!("/r/{REPO}/blob/{name}{query}"), &session).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let body = unescaped(&body);
            let src = format!("/r/{REPO}/media/{name}?rev={revision}");
            let (drawn, kind) = match format.kind() {
                Kind::Image => (format!(r#"<img src="{src}" alt="{alt}""#), "image"),
                Kind::Audio => (format!(r#"<audio controls preload="metadata" src="{src}""#), "audio"),
                Kind::Video => (format!(r#"<video controls preload="metadata" src="{src}""#), "video"),
                Kind::Model => (format!(r#"data-glb-viewer data-src="{src}""#), "3D model"),
            };
            assert!(body.contains(&drawn), "{drawn}: {body}");
            assert!(
                body.contains(&format!(r#"<div class="muted small">{label} {kind}</div>"#)),
                "{body}"
            );
            // A model's box says "No preview" until its script draws; no other kind has the box or the script.
            let model = format.kind() == Kind::Model;
            assert_eq!(body.contains("No preview"), model, "{body}");
            assert_eq!(body.contains(r#"<script type="module""#), model, "{body}");
            // A model's view takes the page's width; the other kinds keep their two columns.
            assert_eq!(body.contains(r#"<div class="asset model">"#), model, "{body}");
            assert_eq!(body.contains(r#"<div class="grid g-21">"#), !model, "{body}");
            assert_eq!(body.contains("<video"), format.kind() == Kind::Video, "{body}");
            assert!(!body.contains(" autoplay"), "{body}");
            assert!(body.contains(&format!("/r/{REPO}/download/{name}")), "{body}");
            assert_eq!(
                body.contains("Not locked"),
                query.is_empty(),
                "the lock box is as before"
            );
        }
    }
    let branch = "?branch=feat%2Fx";
    let (_, body) = page(&app, &format!("/r/{REPO}/blob/a.glb{branch}"), &session).await;
    let src = format!("/media/a.glb?rev={}&branch=feat%2Fx\"", hex(b"feature-tip"));
    assert!(unescaped(&body).contains(&src), "{body}");
}

#[tokio::test]
async fn a_file_that_is_not_what_its_name_says_keeps_the_no_preview_box() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let files = vec![
        stored(&fake, "a.png", SVG),
        stored(&fake, "a.ogg", b"text"),
        stored(&fake, "a.mp4", PNG),
        stored(&fake, "a.svg", SVG),
    ];
    holding(&fake, files);
    let (app, session) = portal(&issuer, &fake).await;
    for (name, kind) in [("a.png", "PNG image"), ("a.ogg", "Ogg audio"), ("a.mp4", "MP4 video")] {
        let (status, body) = page(&app, &format!("/r/{REPO}/blob/{name}"), &session).await;
        assert_eq!(status, StatusCode::OK);
        let line = format!("{kind} · the content is not what the name says, so it is not shown");
        assert!(body.contains(&line) && body.contains("No preview"), "{body}");
        assert!(!unescaped(&body).contains("/media/"), "{body}");
        assert!(
            unescaped(&body).contains(&format!("/r/{REPO}/download/{name}")),
            "{body}"
        );
    }
    let (_, body) = page(&app, &format!("/r/{REPO}/blob/a.svg"), &session).await;
    assert!(body.contains("&lt;svg") && !body.contains("No preview"), "{body}");
}

#[tokio::test]
async fn images_and_the_other_transfers_have_places_of_their_own() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    holding(&fake, vec![stored(&fake, "a.png", PNG), stored(&fake, "a.mp4", MP4)]);
    let own = |limits| {
        Slots::new(Limits {
            wait: Duration::ZERO,
            ..limits
        })
    };
    let (images, transfers) = (own(Limits::IMAGES), own(Limits::TRANSFERS));
    let (app, session, _) = tuned(&issuer, &fake, &FakeGateway::over(&fake), |portal| {
        portal.images = images.clone();
        portal.transfers = transfers.clone();
    })
    .await;
    let status = async |path: &str| {
        let path = format!("/r/{REPO}/{path}");
        ask(&app, Method::GET, &path, Some(&session), &[]).await.status()
    };
    let (busy, ok) = (StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK);
    for (slots, count, image, others) in [(&transfers, 8, ok, busy), (&images, 48, busy, ok)] {
        let mut held = Vec::new();
        for _ in 0..count {
            held.push(slots.acquire(Reader::User(USER_ID.to_string())).await.unwrap());
        }
        assert_eq!(status("media/a.png").await, image);
        for path in ["media/a.mp4", "raw/a.png", "download/a.png"] {
            assert_eq!(status(path).await, others, "{path}");
        }
    }
}

const GLB: &[u8] = SAMPLES[9].2;

#[tokio::test]
async fn a_model_is_served_by_ranges_past_the_image_limit_as_the_viewer_asks() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let size = 3 * MAX_IMAGE;
    holding(&fake, vec![padded(&fake, "a.glb", GLB, size)]);
    let (app, session) = portal(&issuer, &fake).await;
    let path = format!("/r/{REPO}/media/a.glb");
    let head = ask(
        &app,
        Method::HEAD,
        &path,
        Some(&session),
        &[("accept-encoding", "gzip")],
    )
    .await;
    assert_eq!(head.status(), StatusCode::OK);
    assert_eq!(text_of(head.headers(), header::CONTENT_TYPE), Some("model/gltf-binary"));
    assert_eq!(
        text_of(head.headers(), header::CONTENT_LENGTH),
        Some(size.to_string().as_str())
    );
    assert_eq!(head.headers().get(header::CONTENT_ENCODING), None);
    assert_inline(head.headers(), "a model's head");
    let tag = head.headers()[header::ETAG].clone();
    assert!(body_of(head).await.is_empty());
    let headers = [("range", "bytes=0-11"), ("accept-encoding", "gzip")];
    let part = ask(&app, Method::GET, &path, Some(&session), &headers).await;
    assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
    let shown = format!("bytes 0-11/{size}");
    assert_eq!(text_of(part.headers(), header::CONTENT_RANGE), Some(shown.as_str()));
    assert_eq!(part.headers()[header::ETAG], tag);
    assert_eq!(part.headers().get(header::CONTENT_ENCODING), None);
    assert_eq!(body_of(part).await, GLB[..12]);
}

#[tokio::test]
async fn only_the_page_of_a_real_model_has_the_viewer() {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let files = vec![
        stored(&fake, "real.glb", GLB),
        stored(&fake, "picture.glb", PNG),
        stored(&fake, "empty.glb", b""),
        stored(&fake, "model.png", GLB),
        stored(&fake, "scene.gltf", b"{\"asset\":{\"version\":\"2.0\"}}"),
        stored(&fake, "a.png", PNG),
    ];
    holding(&fake, files);
    tip(&fake);
    let (app, session) = portal(&issuer, &fake).await;
    let script = format!(
        r#"<script type="module" src="{}"></script>"#,
        crate::assets::viewer_path()
    );
    let rev = hex(&[1; 32]);

    let (status, body) = page(&app, &format!("/r/{REPO}/blob/real.glb"), &session).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = unescaped(&body);
    let expected = format!(
        r#"<div class="asset-prev" data-glb-viewer data-src="/r/{REPO}/media/real.glb?rev={rev}" data-download="/r/{REPO}/download/real.glb" data-name="real.glb">"#
    );
    assert!(body.contains(&expected), "{expected}: {body}");
    assert_eq!(body.matches(&script).count(), 1, "{body}");
    // Without script the box stands as it is.
    assert!(body.contains("No preview. The 3D preview needs JavaScript."), "{body}");
    let download = format!(r#"<a class="btn sm" href="/r/{REPO}/download/real.glb" style="margin-left: auto">"#);
    assert!(body.contains(&download) && body.contains("GLB 3D model"), "{body}");
    assert!(
        !body.contains("<video") && !body.contains("<audio") && !body.contains("<img "),
        "{body}"
    );

    // The page policy is the one of every other page.
    let policy = async |name: &str| {
        let path = format!("/r/{REPO}/blob/{name}");
        let answer = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        answer.headers()[header::CONTENT_SECURITY_POLICY].clone()
    };
    assert_eq!(policy("real.glb").await, policy("a.png").await);

    for name in ["picture.glb", "empty.glb", "model.png", "scene.gltf", "a.png"] {
        let (status, body) = page(&app, &format!("/r/{REPO}/blob/{name}"), &session).await;
        assert_eq!(status, StatusCode::OK, "{name}: {body}");
        assert!(
            !body.contains("data-glb-viewer") && !body.contains(r#"<script type="module""#),
            "{name}: {body}"
        );
        if name.ends_with(".gltf") {
            assert!(body.contains("asset") && !body.contains("No preview"), "{name}: {body}");
        }
    }
    for name in ["picture.glb", "empty.glb", "model.png", "scene.gltf"] {
        let path = format!("/r/{REPO}/media/{name}");
        let answer = ask(&app, Method::GET, &path, Some(&session), &[]).await;
        assert_eq!(answer.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE, "{name}");
    }
    let (_, body) = page(&app, &format!("/r/{REPO}/blob/picture.glb"), &session).await;
    assert!(
        body.contains("GLB 3D model · the content is not what the name says"),
        "{body}"
    );
}

#[tokio::test]
async fn a_model_is_read_only_by_who_may_read_the_repository() {
    let issuer = FakeIssuer::start().await;
    let fake = shared();
    holding(&fake, vec![stored(&fake, "a.glb", GLB)]);
    let (app, session) = portal(&issuer, &fake).await;
    let private = format!("/r/{PRIVATE}/media/a.glb");
    let answer = ask(&app, Method::GET, &private, Some(&session), &[]).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND, "no access");

    let (visitor, _, _, _) = anonymous_portal(&issuer, &fake, true).await;
    let public = ask(&visitor, Method::GET, &format!("/r/{SHARED}/media/a.glb"), None, &[]).await;
    assert_eq!(public.status(), StatusCode::OK);
    assert_eq!(body_of(public).await, GLB);
    let answer = ask(&visitor, Method::GET, &private, None, &[]).await;
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
    let page = ask(&visitor, Method::GET, &format!("/r/{SHARED}/blob/a.glb"), None, &[]).await;
    assert_eq!(page.status(), StatusCode::OK);
    let body = unescaped(&String::from_utf8(body_of(page).await).unwrap());
    assert!(
        body.contains("data-glb-viewer") && body.contains(crate::assets::viewer_path()),
        "{body}"
    );
}

/// Over real connections, with the portal's own limits.
#[tokio::test]
async fn a_page_of_40_images_on_a_slow_client_loses_none() {
    let issuer = FakeIssuer::start().await;
    let fake = shared();
    let size = 4 << 20;
    holding(&fake, vec![padded(&fake, "a.png", PNG, size)]);
    let (app, portal, session, _) = anonymous_tuned(&issuer, &fake, true, |_| {}).await;
    let addr = served(app).await;
    for (session, reader) in [
        (session.as_str(), Reader::User(USER_ID.to_string())),
        ("", Reader::of(None, Visitor([192, 0, 2, 1].into()))),
    ] {
        let path = format!("/r/{SHARED}/media/a.png?rev={}", tip(&fake));
        let images = (0..40).map(|_| {
            let (path, session) = (path.clone(), session.to_string());
            tokio::spawn(async move {
                let (stream, head, read) = dial(addr, &path, &session).await;
                tokio::time::sleep(Duration::from_millis(500)).await;
                (head, stream, read)
            })
        });
        let images: Vec<_> = images.collect();
        for image in images {
            let (head, stream, read) = image.await.unwrap();
            assert!(head.contains("200 ok"), "{reader:?}: {head}");
            // The connection is kept open, so the rest is counted, not read to its end.
            assert_eq!(read as u64 + rest_of(stream, size - read as u64).await, size);
        }
    }
    assert_eq!(portal.transfers.load(), (0, 0));
}

async fn rest_of(stream: tokio::net::TcpStream, length: u64) -> u64 {
    use tokio::io::AsyncReadExt as _;
    tokio::io::copy(&mut stream.take(length), &mut tokio::io::sink())
        .await
        .unwrap()
}
