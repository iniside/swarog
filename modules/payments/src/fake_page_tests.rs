use axum::body::Body;
use axum::http::Request;
use testdb::test_pool;
use tower::ServiceExt;

use super::*;
use crate::border::{PaymentProvider, SavingPage, SavingRequest, SavingState};
use crate::pretended::Pretended;
use crate::test_support::{migrated, unique};

pub(crate) const RETURN_URL: &str = "https://shop.test/account/#/payment?a=1&b=2";

pub(crate) struct Browser {
    pub(crate) pool: PgPool,
    pub(crate) provider: Pretended,
}

impl Browser {
    pub(crate) async fn new(pool: PgPool) -> Browser {
        migrated(&pool).await;
        let provider = Pretended::new(pool.clone(), "sixteen-letters!");
        Browser { pool, provider }
    }

    async fn sent(&self, language: &str) -> SavingPage {
        let request = SavingRequest {
            saving_id: unique(&self.pool).await,
            customer_ref: None,
            email: "ann@example.test".into(),
            return_url: RETURN_URL.into(),
            language: language.into(),
        };
        self.provider.start_saving(&request).await.unwrap()
    }

    async fn ask(&self, request: Request<Body>) -> (StatusCode, Option<String>, String) {
        let answer = router(self.pool.clone()).oneshot(request).await.unwrap();
        let status = answer.status();
        if status != StatusCode::BAD_REQUEST {
            assert_eq!(answer.headers()[header::REFERRER_POLICY], "no-referrer");
            assert_eq!(answer.headers()[header::CACHE_CONTROL], "no-store");
        }
        let location = answer.headers().get(header::LOCATION);
        let location = location.map(|l| l.to_str().unwrap().to_owned());
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await.unwrap();
        (status, location, String::from_utf8(body.to_vec()).unwrap())
    }

    pub(crate) async fn show(&self, url: &str) -> (StatusCode, String) {
        let (status, _, body) = self.ask(Request::get(url).body(Body::empty()).unwrap()).await;
        (status, body)
    }

    /// What the page shows after a button that does not lead away.
    pub(crate) async fn pressed(&self, url: &str, body: &'static str) -> String {
        let request = Request::post(url).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        self.ask(request.body(Body::from(body)).unwrap()).await.2
    }

    pub(crate) async fn press(&self, url: &str, body: String) -> (StatusCode, Option<String>) {
        let request = Request::post(url).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        let (status, location, _) = self.ask(request.body(Body::from(body)).unwrap()).await;
        (status, location)
    }
}

#[tokio::test]
async fn the_page_says_in_both_languages_that_it_pretends_and_takes_no_card_number() {
    let Some(pool) = test_pool().await else { return };
    let browser = Browser::new(pool).await;
    for (language, says) in [
        ("pl", ["<html lang=\"pl\">", "tylko udaje", "Zawsze płaci"]),
        ("en", ["<html lang=\"en\">", "only pretends", "Always pays"]),
    ] {
        let (status, body) = browser.show(&browser.sent(language).await.url).await;
        assert_eq!(status, StatusCode::OK);
        assert!(says.iter().all(|s| body.contains(s)), "{body}");
        assert!(!body.contains("<input"), "{body}");
        for card in Card::ALL {
            assert!(body.contains(&format!("value=\"{}\"", card.word())), "{card:?}");
        }
    }
    let nobody = format!("psav_{}", unique(&browser.pool).await);
    for saving in [nobody.as_str(), "psav_unknown", "x", "%00", "psav_%00"] {
        let url = format!("/payments/pretended/{saving}");
        let (status, body) = browser.show(&url).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{saving}");
        assert!(body.contains("only pretends") && body.contains("tylko udaje"), "{body}");
        let pressed = browser.press(&url, "choice=good".into()).await;
        assert_eq!(pressed, (StatusCode::NOT_FOUND, None), "{saving}");
    }
}

#[tokio::test]
async fn every_button_ends_the_saving_and_leads_only_to_the_return_address() {
    let Some(pool) = test_pool().await else { return };
    let browser = Browser::new(pool).await;
    let back = (StatusCode::SEE_OTHER, Some(RETURN_URL.to_owned()));
    let choices = Card::ALL.iter().map(|card| card.word()).chain([DECLINE, GIVE_UP]);
    for choice in choices {
        let page = browser.sent("en").await;
        assert_eq!(
            browser.press(&page.url, "choice=else".into()).await.0,
            StatusCode::BAD_REQUEST
        );
        let pressed = format!("choice={choice}&return_url=https%3A%2F%2Fevil.test");
        assert_eq!(browser.press(&page.url, pressed).await, back, "{choice}");
        let state = browser.provider.saving_state(&page.saving_ref).await.unwrap();
        match state {
            SavingState::Saved(method) => {
                let card = Card::ALL.into_iter().find(|card| card.word() == choice).unwrap();
                assert_eq!(method.last_four, card.last_four());
            }
            SavingState::Declined => assert_eq!(choice, DECLINE),
            SavingState::Ended => assert_eq!(choice, GIVE_UP),
            SavingState::Open => panic!("{choice} left it open"),
        }
        assert_eq!(
            browser.press(&page.url, "choice=good".into()).await,
            back,
            "pressed again"
        );
        let (status, body) = browser.show(&page.url).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body.contains("href=\"https://shop.test/account/#/payment?a=1&amp;b=2\""),
            "{body}"
        );
        assert!(!body.contains("<button"), "{body}");
    }

    let page = browser.sent("pl").await;
    browser.provider.remove_customer(&page.customer_ref).await.unwrap();
    let (status, body) = browser.show(&page.url).await;
    assert!(
        status == StatusCode::OK && body.contains("zamknięta") && !body.contains("href"),
        "{body}"
    );
    assert_eq!(
        browser.press(&page.url, "choice=good".into()).await,
        (StatusCode::OK, None)
    );
}
