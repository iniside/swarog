//! The Pin / Unpin forms end to end over the fake issuer, the fake loreserver and the fake gateway: the repository
//! root page's head form by the caller's pins, a pin and an unpin that go back to their page, a form without the
//! session's CSRF token refused before any call, a `back` elsewhere replaced by the repository's page, a failed pins
//! read that leaves the head without a form, and a refused pin answered with Not found.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use tower::ServiceExt as _;

use crate::browse_pages::tests::{lore, page, signed_in_over, REPO};
use crate::fake_gateway::FakeGateway;
use crate::fake_issuer::FakeIssuer;
use crate::lore::SCAN_BOUND;
use crate::session::SESSION_COOKIE;

struct Fixture {
    _issuer: FakeIssuer,
    app: Router,
    cookie: String,
    csrf: String,
    gateway: FakeGateway,
}

/// The portal signed in over the fake loreserver's repository `REPO` (`game`), pinned by no one.
async fn fixture() -> Fixture {
    let issuer = FakeIssuer::start().await;
    let fake = lore(Vec::new());
    let gateway = FakeGateway::over(&fake);
    let (app, cookie, session) = signed_in_over(&issuer, &fake, &gateway, SCAN_BOUND).await;
    Fixture {
        _issuer: issuer,
        app,
        cookie,
        csrf: session.csrf.clone(),
        gateway,
    }
}

impl Fixture {
    /// The status and `Location` of a POST of `form` to `path`.
    async fn post(&self, path: &str, form: &str) -> (StatusCode, String) {
        let request = Request::post(path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header(header::COOKIE, format!("{SESSION_COOKIE}={}", self.cookie));
        let response = self
            .app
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

    /// A pin form from the page `back` with `csrf`.
    fn form(csrf: &str, back: &str) -> String {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("csrf", csrf).append_pair("back", back);
        form.finish()
    }

    /// The repository's root page.
    async fn root(&self) -> String {
        let (status, body) = page(&self.app, &format!("/r/{REPO}"), &self.cookie).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        body.replace("&#x2f;", "/")
    }

    /// The pin and unpin calls the gateway took.
    fn pin_calls(&self) -> usize {
        self.gateway
            .calls()
            .into_iter()
            .filter(|c| c.path.ends_with("/pin") || c.path.ends_with("/unpin"))
            .count()
    }
}

#[tokio::test]
async fn pin_goes_back_to_the_repository_page_whose_head_then_shows_unpin() {
    let f = fixture().await;
    let body = f.root().await;
    let pin = format!(r#"<form method="post" action="/r/{REPO}/pin" style="display: contents">"#);
    assert!(
        body.contains(&pin) && body.contains(r#"<button class="btn" type="submit">Pin</button></form>"#),
        "{body}"
    );
    assert!(body.contains(&format!(r#"name="csrf" value="{}""#, f.csrf)), "{body}");

    let (status, location) = f
        .post(
            &format!("/r/{REPO}/pin"),
            &Fixture::form(&f.csrf, &format!("/r/{REPO}")),
        )
        .await;
    assert_eq!(
        (status, location.as_str()),
        (StatusCode::SEE_OTHER, format!("/r/{REPO}").as_str())
    );
    assert_eq!(f.gateway.state.lock().unwrap().pins, vec![REPO.to_string()]);
    let body = f.root().await;
    let unpin = format!(r#"<form method="post" action="/r/{REPO}/unpin" style="display: contents">"#);
    assert!(
        body.contains(&unpin) && body.contains(r#"<button class="btn" type="submit">Unpin</button></form>"#),
        "{body}"
    );

    let (status, location) = f.post(&format!("/r/{REPO}/unpin"), &Fixture::form(&f.csrf, "/")).await;
    assert_eq!((status, location.as_str()), (StatusCode::SEE_OTHER, "/"));
    assert!(f.gateway.state.lock().unwrap().pins.is_empty());
}

#[tokio::test]
async fn a_form_without_the_sessions_csrf_token_is_refused_before_any_call() {
    let f = fixture().await;
    for path in [format!("/r/{REPO}/pin"), format!("/r/{REPO}/unpin")] {
        let (status, _) = f.post(&path, &Fixture::form("forged", "/")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        let (status, _) = f.post(&path, "back=%2F").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
    }
    assert_eq!(f.pin_calls(), 0);
}

#[tokio::test]
async fn a_back_elsewhere_goes_to_the_repository_page() {
    let f = fixture().await;
    for back in ["https://elsewhere.example/", "//elsewhere.example", "/locks", ""] {
        let (status, location) = f.post(&format!("/r/{REPO}/pin"), &Fixture::form(&f.csrf, back)).await;
        assert_eq!(
            (status, location.as_str()),
            (StatusCode::SEE_OTHER, format!("/r/{REPO}").as_str()),
            "{back:?}"
        );
    }
    let (_, location) = f
        .post(&format!("/r/{REPO}/pin"), &Fixture::form(&f.csrf, "/?activity=agents"))
        .await;
    assert_eq!(location, "/?activity=agents");
}

#[tokio::test]
async fn a_failed_pins_read_leaves_the_head_without_a_form_and_a_refused_pin_is_not_found() {
    let f = fixture().await;
    f.gateway.state.lock().unwrap().pinned_status = Some((StatusCode::SERVICE_UNAVAILABLE, "down".to_string()));
    let body = f.root().await;
    assert!(!body.contains("/pin\"") && !body.contains("/unpin\""), "{body}");

    let other = "fedcba9876543210fedcba9876543210";
    let (status, _) = f.post(&format!("/r/{other}/pin"), &Fixture::form(&f.csrf, "/")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
