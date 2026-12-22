//! Star and Watch on the repository head, over the fake issuer, loreserver and gateway: each button sends the wanted
//! state and changes state and count, a form without the session's CSRF token is refused before any call, a `back`
//! elsewhere goes to the repository's page, a signed-in non-member of a public repository stars it with their own token,
//! a visitor gets sign-in links, and a failed `marks` read draws the counts alone on a page not marked partial.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use lore_wire::lore::model::v1::Branch;
use tonic::codegen::Bytes;
use tower::ServiceExt as _;

use crate::browse_pages::tests::{
    anonymous_page, anonymous_portal, lore, page, repository, signed_in_over, PUBLIC_ONLY, REPO,
};
use crate::fake_gateway::{Call, FakeGateway};
use crate::fake_issuer::FakeIssuer;
use crate::lore::fake_lore::FakeLore;
use crate::lore::SCAN_BOUND;
use crate::session::SESSION_COOKIE;

const PARTIAL: &str = "Some of this page could not be read";

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    csrf: String,
    gateway: FakeGateway,
}

/// The portal signed in over the fake loreserver's repository `REPO`, with 12 stars and 4 watchers, none the user's.
async fn fixture() -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let gateway = FakeGateway::over(&fake);
    let (app, cookie, session) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    count(&gateway, REPO);
    Fixture {
        _issuer: issuer,
        app,
        cookie,
        csrf: session.csrf.clone(),
        gateway,
    }
}

fn count(gateway: &FakeGateway, id: &str) {
    let fields = serde_json::json!({ "stars": 12, "watchers": 4 });
    let fields = fields.as_object().unwrap().clone();
    gateway.state.lock().unwrap().details.insert(id.to_string(), fields);
}

/// The status and `Location` of a POST of `form` to `path` with `cookie`.
async fn post(app: &Router, cookie: &str, path: &str, form: &str) -> (StatusCode, String) {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={cookie}"));
    let response = app
        .clone()
        .oneshot(request.body(Body::from(form.to_string())).unwrap())
        .await
        .unwrap();
    let location = response
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_string())
        .unwrap_or_default();
    (response.status(), location)
}

fn encoded(pairs: &[(&str, &str)]) -> String {
    let mut form = url::form_urlencoded::Serializer::new(String::new());
    form.extend_pairs(pairs);
    form.finish()
}

/// The star and watch writes the gateway took.
fn writes(gateway: &FakeGateway) -> Vec<Call> {
    gateway
        .calls()
        .into_iter()
        .filter(|c| c.path.ends_with("/star") || c.path.ends_with("/watch"))
        .collect()
}

/// The head's form of `action` asking for `field` = `wanted`, up to its button's text and count.
fn head(body: &str, action: &str, field: &str, wanted: bool) -> String {
    let start = body
        .find(&format!(r#"action="/r/{REPO}/{action}""#))
        .unwrap_or_else(|| panic!("no {action} form: {body}"));
    let form = &body[start..start + body[start..].find("</form>").unwrap()];
    assert!(
        form.contains(&format!(r#"name="{field}" value="{wanted}""#)),
        "{action} asks for {wanted}: {form}"
    );
    form.to_string()
}

impl Fixture {
    async fn root(&self) -> String {
        let (status, body) = page(&self.app, &format!("/r/{REPO}"), &self.cookie).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.replace("&#x2f;", "/")
    }
}

#[tokio::test]
async fn each_button_sends_the_wanted_state_and_the_page_it_returns_to_shows_it() {
    let f = fixture().await;
    let body = f.root().await;
    assert!(head(&body, "star", "starred", true).contains(r#"Star <span class="dim">12</span>"#));
    assert!(head(&body, "watch", "watching", true).contains(r#"Watch <span class="dim">4</span>"#));
    assert!(body.contains(&format!(r#"name="csrf" value="{}""#, f.csrf)), "{body}");
    let back = format!("/r/{REPO}");
    assert!(body.contains(&format!(r#"name="back" value="{back}""#)), "{body}");

    for (action, field) in [("star", "starred"), ("watch", "watching")] {
        let form = encoded(&[("csrf", &f.csrf), ("back", &back), (field, "true")]);
        // The second post is a double click: it asks for the same state and changes nothing.
        for _ in 0..2 {
            let (status, location) = post(&f.app, &f.cookie, &format!("/r/{REPO}/{action}"), &form).await;
            assert_eq!((status, location.as_str()), (StatusCode::SEE_OTHER, back.as_str()));
        }
        assert_eq!(
            writes(&f.gateway).last().unwrap().body,
            serde_json::json!({ field: true })
        );
    }
    let body = f.root().await;
    assert!(head(&body, "star", "starred", false).contains(r#"Unstar <span class="dim">13</span>"#));
    assert!(head(&body, "watch", "watching", false).contains(r#"Unwatch <span class="dim">5</span>"#));

    for (action, field) in [("star", "starred"), ("watch", "watching")] {
        let form = encoded(&[("csrf", &f.csrf), ("back", &back), (field, "false")]);
        let (status, _) = post(&f.app, &f.cookie, &format!("/r/{REPO}/{action}"), &form).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
    }
    let body = f.root().await;
    assert!(head(&body, "star", "starred", true).contains(r#"Star <span class="dim">12</span>"#));
    assert!(head(&body, "watch", "watching", true).contains(r#"Watch <span class="dim">4</span>"#));
}

#[tokio::test]
async fn a_form_without_the_sessions_csrf_token_is_refused_before_any_call() {
    let f = fixture().await;
    for (action, field) in [("star", "starred"), ("watch", "watching")] {
        let path = format!("/r/{REPO}/{action}");
        for form in [
            encoded(&[("csrf", "forged"), (field, "true")]),
            encoded(&[(field, "true")]),
        ] {
            let (status, _) = post(&f.app, &f.cookie, &path, &form).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {form}");
        }
    }
    assert!(writes(&f.gateway).is_empty());
}

#[tokio::test]
async fn a_back_elsewhere_goes_to_the_repository_page() {
    let f = fixture().await;
    let base = format!("/r/{REPO}");
    for (action, field) in [("star", "starred"), ("watch", "watching")] {
        for back in ["https://elsewhere.example/", "//elsewhere.example", "/locks", ""] {
            let form = encoded(&[("csrf", &f.csrf), ("back", back), (field, "true")]);
            let (status, location) = post(&f.app, &f.cookie, &format!("{base}/{action}"), &form).await;
            assert_eq!(
                (status, location.as_str()),
                (StatusCode::SEE_OTHER, base.as_str()),
                "{back:?}"
            );
        }
        let branch = format!("{base}?branch=release");
        let form = encoded(&[("csrf", &f.csrf), ("back", &branch), (field, "true")]);
        let (_, location) = post(&f.app, &f.cookie, &format!("{base}/{action}"), &form).await;
        assert_eq!(location, branch);
    }
}

#[tokio::test]
async fn a_form_sent_with_an_ended_session_signs_in_to_a_page_and_sends_nothing() {
    let f = fixture().await;
    let base = format!("/r/{REPO}");
    let branch = format!("{base}?branch=release&tab=files");
    let foreign = format!("/r/{PUBLIC_ONLY}");
    let big = format!("{base}?{}", "x".repeat(64 * 1024));
    let backs = [
        (Some(base.as_str()), base.as_str()),
        (Some(branch.as_str()), branch.as_str()),
        (Some("/?show=pins"), "/?show=pins"),
        (None, base.as_str()),
        (Some(""), base.as_str()),
        (Some("https://elsewhere.example/"), base.as_str()),
        (Some("//elsewhere.example/"), base.as_str()),
        (Some("/\\elsewhere.example/"), base.as_str()),
        (Some("/\t/elsewhere.example/"), base.as_str()),
        (Some("javascript:alert(1)"), base.as_str()),
        (Some("/logout"), base.as_str()),
        (Some(foreign.as_str()), base.as_str()),
        (Some(big.as_str()), base.as_str()),
    ];
    for action in ["star", "watch", "pin", "unpin"] {
        let path = format!("{base}/{action}");
        for (back, page) in backs {
            let mut form = vec![("csrf", f.csrf.as_str()), ("starred", "true"), ("watching", "true")];
            form.extend(back.map(|back| ("back", back)));
            let (status, location) = post(&f.app, "ended", &path, &encoded(&form)).await;
            let next = encoded(&[("next", page)]);
            assert_eq!(
                (status, location),
                (StatusCode::SEE_OTHER, format!("/login?{next}")),
                "{path}: {:?}",
                back.map(|back| &back[..back.len().min(80)])
            );
        }
    }
    let calls = f.gateway.calls();
    assert!(
        !calls.iter().any(|c| ["/star", "/watch", "/pin", "/unpin"]
            .iter()
            .any(|w| c.path.ends_with(w))),
        "{calls:?}"
    );
    let (status, _) = page(&f.app, &base, &f.cookie).await;
    assert_eq!(status, StatusCode::OK, "the page the sign-in returns to answers a GET");
}

#[tokio::test]
async fn a_failed_marks_read_draws_the_counts_alone_on_a_page_not_marked_partial() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().marks_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let body = f.root().await;
    assert!(
        body.contains(r#"<span class="badge plain">12 stars</span>"#)
            && body.contains(r#"<span class="badge plain">4 watching</span>"#),
        "{body}"
    );
    assert!(!body.contains("/star\"") && !body.contains("/watch\""), "{body}");
    assert!(!body.contains("Sign in to star"), "{body}");
    assert!(!body.contains(PARTIAL), "{body}");
}

#[tokio::test]
async fn a_refused_star_is_not_found() {
    let f = fixture().await;
    let other = "fedcba9876543210fedcba9876543210";
    let form = encoded(&[("csrf", &f.csrf), ("starred", "true")]);
    let (status, _) = post(&f.app, &f.cookie, &format!("/r/{other}/star"), &form).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// The portal over a public repository the signed-in user is no member of, nothing pushed to it.
async fn public_only() -> (Router, String, FakeGateway, FakeIssuer) {
    let fake = FakeLore::default();
    {
        let mut state = fake.state.lock().unwrap();
        state.public = vec![repository(PUBLIC_ONLY, "demo")];
        state.branches = vec![Branch {
            id: Bytes::from_static(b"main-id"),
            name: "main".to_string(),
            ..Default::default()
        }];
    }
    let issuer = FakeIssuer::start().await;
    let (app, _, cookie, gateway) = anonymous_portal(&issuer, &fake, true).await;
    count(&gateway, PUBLIC_ONLY);
    (app, cookie, gateway, issuer)
}

#[tokio::test]
async fn a_signed_in_non_member_of_a_public_repository_stars_it_with_their_own_token() {
    let (app, cookie, gateway, _issuer) = public_only().await;
    let path = format!("/r/{PUBLIC_ONLY}");
    let (status, body) = anonymous_page(&app, &path, Some(&cookie)).await;
    let body = body.replace("&#x2f;", "/");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains(&format!(r#"action="{path}/watch""#)), "{body}");
    assert!(!body.contains(&format!(r#"action="{path}/pin""#)), "{body}");
    let token = body.split(r#"name="csrf" value=""#).nth(1).unwrap();
    let csrf = token.split('"').next().unwrap();

    let form = encoded(&[("csrf", csrf), ("back", &path), ("starred", "true")]);
    let (status, location) = post(&app, &cookie, &format!("{path}/star"), &form).await;
    assert_eq!((status, location), (StatusCode::SEE_OTHER, path.clone()));
    let (_, body) = anonymous_page(&app, &path, Some(&cookie)).await;
    assert!(body.contains(r#"Unstar <span class="dim">13</span>"#), "{body}");

    // Both the read and the write carry the session's token, never none as the anonymous client's public reads do.
    let calls = gateway.calls();
    let marks: Vec<_> = calls
        .iter()
        .filter(|c| c.path.ends_with("/marks") || c.path.ends_with("/star"))
        .collect();
    assert_eq!(marks.len(), 3, "{marks:?}");
    assert!(marks.iter().all(|c| c.bearer.is_some()), "{marks:?}");
}

#[tokio::test]
async fn a_visitor_gets_the_counts_as_links_to_sign_in() {
    let (app, _, gateway, _issuer) = public_only().await;
    let path = format!("/r/{PUBLIC_ONLY}");
    let (status, body) = anonymous_page(&app, &path, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let body = body.replace("&#x2f;", "/");
    for (title, text) in [
        (
            "Sign in to star this repository",
            r#"Star <span class="dim">12</span></a>"#,
        ),
        (
            "Sign in to watch this repository",
            r#"Watch <span class="dim">4</span></a>"#,
        ),
    ] {
        let start = body
            .find(&format!(r#"title="{title}""#))
            .unwrap_or_else(|| panic!("{title}: {body}"));
        let link = &body[body[..start].rfind("<a ").unwrap()..];
        let link = &link[..link.find("</a>").unwrap() + 4];
        assert!(
            link.contains(&format!(r#"href="/login?next=%2Fr%2F{PUBLIC_ONLY}""#)),
            "{link}"
        );
        assert!(link.ends_with(text), "{link}");
    }
    assert!(!body.contains("/star\"") && !body.contains("/watch\""), "{body}");
    assert!(!gateway.calls().iter().any(|c| c.path.ends_with("/marks")));
}
