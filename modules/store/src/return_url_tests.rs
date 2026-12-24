use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use opsapi::Status;
use storeapi::MAX_RETURN_URL_BYTES;
use testdb::test_pool;
use tower::ServiceExt;

use crate::order_tests::{fed_product, line, user, wired};
use crate::tests::{unique, DB_LOCK};
use crate::{FakeAction, FakeProvider, HostedPage, ReturnOrigins, Service};

const SHOP: &str = "http://shop.test:8080";

fn origins() -> ReturnOrigins {
    ReturnOrigins::parse(Some(" http://shop.test:8080/ , https://other.test")).unwrap()
}

fn status(r: Result<(), opsapi::Error>) -> Option<Status> {
    r.err().map(|e| e.status)
}

#[test]
fn the_allowlist_parses_bare_origins_only() {
    assert_eq!(ReturnOrigins::parse(None).unwrap(), ReturnOrigins::default());
    assert_eq!(ReturnOrigins::parse(Some(" , ")).unwrap(), ReturnOrigins::default());
    for bad in [
        "shop.test",
        "ftp://shop.test",
        "http://",
        "http://shop.test/kovan/",
        "http://shop.test?x",
        "http://user@shop.test",
        "http://shop.test,javascript:alert(1)",
    ] {
        let err = ReturnOrigins::parse(Some(bad)).unwrap_err().to_string();
        assert!(err.contains("STORE_RETURN_ORIGINS"), "{bad}: {err}");
    }
}

#[test]
fn a_return_url_passes_only_at_an_allowed_origin() {
    let o = origins();
    assert_eq!(status(o.check("http://shop.test:8080/kovan/#/orders")), None);
    assert_eq!(status(o.check("HTTP://Shop.Test:8080/kovan/")), None);
    assert_eq!(status(o.check("https://other.test")), None);
    for foreign in [
        "http://evil.test/kovan/",
        "http://shop.test/kovan/",
        "http://shop.test:8081/kovan/",
        "https://shop.test:8080/kovan/",
        "http://shop.test:8080.evil.test/",
        "http://shop.test:8080@evil.test/",
        "//evil.test/kovan/",
        "/kovan/#/orders",
        "javascript:alert(1)",
        "",
    ] {
        assert_eq!(status(o.check(foreign)), Some(Status::Invalid), "{foreign}");
    }
    for dirty in [
        "http://shop.test:8080/a b",
        "http://shop.test:8080/\"><script>",
        "http://shop.test:8080\\@evil.test/",
    ] {
        assert_eq!(status(o.check(dirty)), Some(Status::Invalid), "{dirty}");
    }
    assert_eq!(
        status(ReturnOrigins::default().check("http://shop.test:8080/")),
        Some(Status::Invalid),
        "an unset allowlist refuses every return url"
    );
}

#[test]
fn a_return_url_over_the_cap_is_refused() {
    let base = format!("{SHOP}/");
    let at_cap = format!("{base}{}", "a".repeat(MAX_RETURN_URL_BYTES - base.len()));
    assert_eq!(status(origins().check(&at_cap)), None);
    assert_eq!(status(origins().check(&format!("{at_cap}a"))), Some(Status::Invalid));
}

fn fake(svc: &Service, pool: &sqlx::PgPool) -> Arc<FakeProvider> {
    let f = Arc::new(FakeProvider::new(pool.clone(), b"test-secret", ""));
    svc.add_provider(f.clone()).unwrap();
    f
}

fn session_id(redirect_url: &str) -> String {
    redirect_url.rsplit('/').next().unwrap().to_owned()
}

async fn sessions(pool: &sqlx::PgPool, order_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM store.payment_sessions WHERE order_id = $1")
        .bind(order_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_fake_page_sends_the_buyer_back_to_an_allowed_return_url() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    w.svc.set_return_origins(origins());
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("r"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let back = format!("{SHOP}/kovan/#/orders?a=1&b=2");
    let s = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), Some(back.clone()), None)
        .await
        .unwrap();
    let session = session_id(&s.redirect_url);
    let HostedPage::Page(page) = f.hosted_page(&session, FakeAction::Show).await.unwrap() else {
        panic!("an open session renders its page");
    };
    assert!(
        page.contains("<a href=\"http://shop.test:8080/kovan/#/orders?a=1&amp;b=2\">Cancel</a>"),
        "{page}"
    );
    let app = crate::webhooks::router(w.svc.clone(), Some(f.clone()));
    let paid = app
        .clone()
        .oneshot(
            Request::post(format!("/store/pay/fake/{session}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(paid.status(), StatusCode::SEE_OTHER);
    assert_eq!(paid.headers()["location"], back.as_str());
    assert_eq!(
        f.hosted_page(&session, FakeAction::Pay).await.unwrap(),
        HostedPage::Return(back),
        "a paid session sends the buyer back again"
    );
}

#[tokio::test]
async fn a_refused_return_url_opens_no_checkout() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    w.svc.set_return_origins(origins());
    fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("r"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let too_long = format!("{SHOP}/{}", "a".repeat(MAX_RETURN_URL_BYTES));
    for url in ["http://evil.test/kovan/#/orders".to_owned(), too_long] {
        let err = w
            .svc
            .begin_payment(who.clone(), o.id.clone(), "fake".into(), Some(url.clone()), None)
            .await
            .unwrap_err();
        assert_eq!(err.status, Status::Invalid);
        assert!(!err.msg.contains(&url), "the url is not echoed: {}", err.msg);
    }
    assert_eq!(sessions(&pool, &o.id).await, 0);
}

#[tokio::test]
async fn an_omitted_return_url_still_pays_and_shows_the_paid_page() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let f = fake(&w.svc, &pool);
    let (p, _) = fed_product(&w.svc, &pool, &unique("r"), 5).await;
    let who = user();
    let o = w
        .svc
        .start_checkout(who.clone(), vec![line(&p, 1)], unique("k-"))
        .await
        .unwrap();
    let s = w
        .svc
        .begin_payment(who, o.id.clone(), "fake".into(), None, None)
        .await
        .unwrap();
    let session = session_id(&s.redirect_url);
    let HostedPage::Page(page) = f.hosted_page(&session, FakeAction::Show).await.unwrap() else {
        panic!("an open session renders its page");
    };
    assert!(!page.contains("Cancel"), "{page}");
    let HostedPage::Page(paid) = f.hosted_page(&session, FakeAction::Pay).await.unwrap() else {
        panic!("without a return url the paid page renders");
    };
    assert!(paid.contains("Paid."), "{paid}");
}
