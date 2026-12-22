//! A signed-in session against the in-process fake issuer: the refresh before the access token
//! expires, a refused refresh, the sign-out and its CSRF check, and the per-repository exchange
//! cache with its not-found mapping.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::Response;
use axum::Router;

use super::exchange::{repo_token, RepoError};
use super::refresh::{keep_fresh, Fresh};
use super::tests::{app, authorize, callback, get, location, send, set_cookie, signed_in, start};
use super::AuthError;
use crate::fake_issuer::{FakeIssuer, Faults, REPO_DENIED, REPO_UNKNOWN};
use crate::session::{Exchanged, Session, MAX_EXCHANGED, REFRESH_MARGIN, SESSION_COOKIE, SESSION_IDLE};
use crate::Portal;

const REPO: &str = "0123456789abcdef0123456789abcdef";

/// Signs in through `app`: the session cookie value.
async fn sign_in(app: &Router) -> String {
    let (cookie, url) = start(app, "/").await;
    let (code, state) = authorize(&url).await;
    let response = callback(app, &cookie, &code, &state).await;
    assert_eq!(response.status(), StatusCode::OK, "the finishing sign-in page");
    set_cookie(&response, SESSION_COOKIE).expect("session cookie")
}

fn session(portal: &Portal, id: &str) -> Arc<Session> {
    portal.sessions.get(id, Instant::now()).expect("a live session")
}

async fn logout(app: &Router, id: &str, csrf: Option<&str>) -> Response {
    let form = csrf.map(|csrf| format!("csrf={csrf}")).unwrap_or_default();
    let request = Request::post("/logout")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={id}"))
        .body(Body::from(form))
        .unwrap();
    send(app, request).await
}

#[tokio::test]
async fn a_login_is_refreshed_once_its_access_token_nears_expiry() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    signed_in(get(&app, "/", Some(&id)).await).await;
    assert_eq!(issuer.refreshes(), 0, "a login far from expiry is not refreshed");

    let (before, expires) = {
        let login = session.login.lock().await;
        (login.access_token.clone(), login.expires)
    };
    let due = expires - REFRESH_MARGIN;
    assert!(matches!(keep_fresh(&portal, &id, &session, || due).await, Fresh::Ready));
    assert_eq!(issuer.refreshes(), 1);
    let login = session.login.lock().await;
    assert_ne!(login.access_token, before);
    assert!(login.expires > expires, "the refresh moved the access token's expiry");
    drop(login);
    assert!(
        portal.sessions.get(&id, expires + Duration::from_secs(1)).is_some(),
        "the session outlives the old token"
    );
    let past_the_sign_in_idle = Instant::now() + SESSION_IDLE + Duration::from_secs(1);
    assert!(
        portal.sessions.get(&id, past_the_sign_in_idle).is_some(),
        "the refresh moved the session's deadline"
    );
}

#[tokio::test]
async fn a_request_refreshes_a_login_that_expires_within_the_margin_and_the_session_outlives_it() {
    let issuer = FakeIssuer::start().await;
    issuer.set_faults(Faults {
        expires_in: Some(30),
        ..Faults::default()
    });
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let first = session(&portal, &id).login.lock().await.access_token.clone();

    signed_in(get(&app, "/", Some(&id)).await).await;
    assert_eq!(issuer.refreshes(), 1);
    assert_ne!(session(&portal, &id).login.lock().await.access_token, first);
    let past_the_token = Instant::now() + Duration::from_secs(31);
    assert!(
        portal.sessions.get(&id, past_the_token).is_some(),
        "the session is not the access token's lifetime"
    );
}

#[tokio::test]
async fn a_refused_refresh_ends_the_session() {
    let issuer = FakeIssuer::start().await;
    issuer.set_faults(Faults {
        expires_in: Some(30),
        ..Faults::default()
    });
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    issuer.set_faults(Faults {
        refuse_refresh: true,
        ..Faults::default()
    });

    let response = get(&app, "/?tab=files", Some(&id)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/login?next=%2F%3Ftab%3Dfiles");
    assert_eq!(
        set_cookie(&response, SESSION_COOKIE).as_deref(),
        Some(""),
        "the session cookie is cleared"
    );
    assert_eq!(issuer.refreshes(), 1);
    assert_eq!(portal.sessions.len(), 0);
}

/// `POST path` of `form` with the session cookie `id`.
async fn post(app: &Router, path: &str, id: &str, form: &str) -> Response {
    let request = Request::post(path)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::COOKIE, format!("{SESSION_COOKIE}={id}"))
        .body(Body::from(form.to_string()))
        .unwrap();
    send(app, request).await
}

#[tokio::test]
async fn a_form_whose_refresh_is_refused_or_unanswered_returns_to_a_page_not_to_its_own_address() {
    for (path, form, next) in [
        (
            format!("/r/{REPO}/pin"),
            "back=%2F%3Fshow%3Dpins",
            "%2F%3Fshow%3Dpins".to_string(),
        ),
        (format!("/r/{REPO}/details"), "description=x", format!("%2Fr%2F{REPO}")),
        ("/r/nope/star".to_string(), "back=%2Fr%2Fnope", "%2F".to_string()),
        ("/agents/create".to_string(), "display_name=x", "%2F".to_string()),
    ] {
        for ends in [true, false] {
            let issuer = FakeIssuer::start().await;
            issuer.set_faults(Faults {
                expires_in: Some(0),
                ..Faults::default()
            });
            let (app, _portal) = app(&issuer);
            let id = sign_in(&app).await;
            issuer.set_faults(Faults {
                refuse_refresh: ends,
                token_status: (!ends).then_some((StatusCode::SERVICE_UNAVAILABLE, None)),
                ..Faults::default()
            });
            let response = post(&app, &path, &id, form).await;
            if ends {
                assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
                assert_eq!(location(&response), format!("/login?next={next}"), "{path}");
                assert_eq!(set_cookie(&response, SESSION_COOKIE).as_deref(), Some(""), "{path}");
            } else {
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE, "{path}");
                let page = super::tests::body(response).await;
                assert!(page.contains(&format!(r#"login?next={next}""#)), "{path}: {page}");
            }
        }
    }
}

#[tokio::test]
async fn sign_out_revokes_the_refresh_token_and_drops_the_session() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    let refresh_token = session
        .login
        .lock()
        .await
        .refresh_token
        .clone()
        .expect("a refresh token");

    let response = logout(&app, &id, Some(&session.csrf)).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&response), "/login");
    assert_eq!(set_cookie(&response, SESSION_COOKIE).as_deref(), Some(""));
    assert_eq!(issuer.revoked(), vec![refresh_token]);
    assert_eq!(portal.sessions.len(), 0);
    assert_eq!(get(&app, "/", Some(&id)).await.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_sign_out_without_the_csrf_token_is_refused_and_changes_nothing() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let csrf = session(&portal, &id).csrf.clone();
    let page = get(&app, "/", Some(&id)).await;
    let html = super::tests::body(page).await;
    assert!(
        html.contains(&format!(r#"name="csrf" value="{csrf}""#)),
        "the sign-out form carries the token"
    );

    for forged in [None, Some("forged"), Some("")] {
        let response = logout(&app, &id, forged).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{forged:?}");
        assert_eq!(set_cookie(&response, SESSION_COOKIE), None, "{forged:?}");
    }
    assert!(issuer.revoked().is_empty());
    signed_in(get(&app, "/", Some(&id)).await).await;
}

#[tokio::test]
async fn the_exchange_cache_answers_without_the_issuer_and_expires_with_the_access_token() {
    let issuer = FakeIssuer::start().await;
    issuer.set_faults(Faults {
        exchange_expires_in: Some(3600),
        ..Faults::default()
    });
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    let now = Instant::now();
    let access_expires = session.login.lock().await.expires;

    let token = repo_token(&portal, &session, REPO, now)
        .await
        .expect("a repository token");
    assert_eq!(issuer.exchanges(), 1);
    let cached = repo_token(&portal, &session, REPO, access_expires - Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(cached, token);
    assert_eq!(issuer.exchanges(), 1, "the cache answered without the issuer");

    let renewed = repo_token(&portal, &session, REPO, access_expires).await.unwrap();
    assert_eq!(
        issuer.exchanges(),
        2,
        "the cached token expired with the access token, not at its own expiry"
    );
    assert_ne!(renewed, token);
}

#[test]
fn exchange_errors_map_to_not_found_retry_or_failure() {
    let map = |error: AuthError| RepoError::from(error);
    assert!(matches!(
        map(AuthError::Refused("access_denied".into())),
        RepoError::NotFound
    ));
    assert!(matches!(
        map(AuthError::Refused("invalid_target".into())),
        RepoError::NotFound
    ));
    assert!(matches!(
        map(AuthError::Timeout),
        RepoError::Unavailable(AuthError::Timeout)
    ));
    assert!(matches!(
        map(AuthError::Unreachable("x".into())),
        RepoError::Unavailable(AuthError::Unreachable(_))
    ));
    assert!(matches!(
        map(AuthError::Refused("invalid_grant".into())),
        RepoError::Failed(AuthError::Refused(_))
    ));
    assert!(matches!(
        map(AuthError::Invalid("x".into())),
        RepoError::Failed(AuthError::Invalid(_))
    ));
}

#[tokio::test]
async fn a_denied_or_unknown_repository_is_not_found_and_not_cached() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    for repository in [REPO_DENIED, REPO_UNKNOWN, REPO_DENIED] {
        let answer = repo_token(&portal, &session, repository, Instant::now()).await;
        assert!(matches!(answer, Err(RepoError::NotFound)), "{repository}: {answer:?}");
    }
    assert_eq!(issuer.exchanges(), 3);
}

#[tokio::test]
async fn the_issuer_admits_the_repository_resource_url_and_refuses_a_bare_id() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let access_token = session(&portal, &id).login.lock().await.access_token.clone();

    match portal.issuer.exchange(&portal.config, &access_token, REPO).await {
        Err(AuthError::Refused(code)) => assert_eq!(code, "invalid_target"),
        Err(other) => panic!("a bare id: {other:?}"),
        Ok(_) => panic!("a bare id was admitted"),
    }
    let resource = portal.config.repo_resource(REPO);
    assert_eq!(resource, format!("https://swarog.example/lore/repo/{REPO}"));
    portal
        .issuer
        .exchange(&portal.config, &access_token, &resource)
        .await
        .expect("the resource URL is admitted");
}

#[tokio::test]
async fn two_requests_due_together_refresh_once_and_the_session_survives() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    let expires = session.login.lock().await.expires;
    let due = expires - REFRESH_MARGIN;

    // The fake rotates the refresh token and refuses a spent one, so a second refresh with the
    // old token would end the session.
    let (first, second) = tokio::join!(
        keep_fresh(&portal, &id, &session, || due),
        keep_fresh(&portal, &id, &session, || due)
    );
    assert!(matches!(first, Fresh::Ready));
    assert!(matches!(second, Fresh::Ready));
    assert_eq!(issuer.refreshes(), 1, "the waiter found the login already refreshed");
    assert_eq!(portal.sessions.len(), 1);
    assert!(session.login.lock().await.expires > expires);
}

#[tokio::test]
async fn an_issuer_outage_keeps_the_session_and_answers_the_retry_page_once_the_token_expires() {
    // A 429 is an outage whatever its body, and so are `temporarily_unavailable` and `slow_down`
    // whatever the status (owner decision Q7).
    let outages = [
        ("503", StatusCode::SERVICE_UNAVAILABLE, None),
        ("429 with no OAuth body", StatusCode::TOO_MANY_REQUESTS, None),
        (
            "429 invalid_grant",
            StatusCode::TOO_MANY_REQUESTS,
            Some("invalid_grant"),
        ),
        ("429 slow_down", StatusCode::TOO_MANY_REQUESTS, Some("slow_down")),
        (
            "400 temporarily_unavailable",
            StatusCode::BAD_REQUEST,
            Some("temporarily_unavailable"),
        ),
        ("400 slow_down", StatusCode::BAD_REQUEST, Some("slow_down")),
    ];
    for (name, status, error) in outages {
        let outage = Faults {
            token_status: Some((status, error)),
            ..Faults::default()
        };
        let issuer = FakeIssuer::start().await;
        let (app, portal) = app(&issuer);
        let id = sign_in(&app).await;
        let session = session(&portal, &id);
        let expires = session.login.lock().await.expires;
        issuer.set_faults(outage);

        let live = keep_fresh(&portal, &id, &session, || expires - REFRESH_MARGIN).await;
        assert!(matches!(live, Fresh::Ready), "{name}: a live token carries the request");
        assert_eq!(portal.sessions.len(), 1, "{name}");
        let expired = keep_fresh(&portal, &id, &session, || expires).await;
        assert!(
            matches!(expired, Fresh::Unavailable(AuthError::Unreachable(_))),
            "{name}: the retry page"
        );
        assert_eq!(issuer.refreshes(), 0, "{name}: the fault answered before the grant");
        assert!(portal.sessions.get(&id, expires).is_some(), "{name}: the session stays");
    }
}

#[tokio::test]
async fn a_repository_token_that_expires_before_the_login_is_cached_only_until_its_own_expiry() {
    let issuer = FakeIssuer::start().await;
    issuer.set_faults(Faults {
        exchange_expires_in: Some(60),
        ..Faults::default()
    });
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    let now = Instant::now();
    assert!(session.login.lock().await.expires > now + Duration::from_secs(60));

    let token = repo_token(&portal, &session, REPO, now).await.unwrap();
    let cached = repo_token(&portal, &session, REPO, now + Duration::from_secs(59))
        .await
        .unwrap();
    assert_eq!(cached, token);
    assert_eq!(issuer.exchanges(), 1);
    let renewed = repo_token(&portal, &session, REPO, now + Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(issuer.exchanges(), 2, "the cached token expired at its own expiry");
    assert_ne!(renewed, token);
}

#[tokio::test]
async fn a_full_exchange_cache_drops_expired_tokens_first_then_everything() {
    let issuer = FakeIssuer::start().await;
    let (app, portal) = app(&issuer);
    let id = sign_in(&app).await;
    let session = session(&portal, &id);
    let now = Instant::now();
    let entry = |expires| Exchanged {
        token: "cached".into(),
        expires,
    };
    {
        let mut exchanged = session.exchanged.lock().unwrap();
        exchanged.insert("expired".into(), entry(now));
        for n in 1..MAX_EXCHANGED {
            exchanged.insert(format!("live-{n}"), entry(now + Duration::from_secs(60)));
        }
    }

    repo_token(&portal, &session, "f1", now).await.unwrap();
    {
        let exchanged = session.exchanged.lock().unwrap();
        assert_eq!(exchanged.len(), MAX_EXCHANGED);
        assert!(!exchanged.contains_key("expired"), "the expired token went first");
        assert!(exchanged.contains_key("live-1") && exchanged.contains_key("f1"));
    }
    repo_token(&portal, &session, "f2", now).await.unwrap();
    let exchanged = session.exchanged.lock().unwrap();
    let left: Vec<&String> = exchanged.keys().collect();
    assert_eq!(left, vec!["f2"], "with every token live the cache starts over");
}

#[tokio::test]
async fn any_other_oauth_error_on_a_refresh_ends_the_session() {
    let refusals = [
        (StatusCode::BAD_REQUEST, "invalid_grant"),
        (StatusCode::UNAUTHORIZED, "invalid_client"),
        (StatusCode::BAD_REQUEST, "access_denied"),
    ];
    for (status, error) in refusals {
        let issuer = FakeIssuer::start().await;
        let (app, portal) = app(&issuer);
        let id = sign_in(&app).await;
        let session = session(&portal, &id);
        let expires = session.login.lock().await.expires;
        issuer.set_faults(Faults {
            token_status: Some((status, Some(error))),
            ..Faults::default()
        });

        let fresh = keep_fresh(&portal, &id, &session, || expires - REFRESH_MARGIN).await;
        assert!(matches!(fresh, Fresh::Ended), "{status} {error}");
        assert_eq!(portal.sessions.len(), 0, "{status} {error}");
    }
}
