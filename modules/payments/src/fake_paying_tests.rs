use testdb::test_pool;

use super::*;
use crate::border::{ChargeState, PaymentProvider};
use crate::fake_page::tests::{Browser, RETURN_URL};
use crate::test_support::unique;

async fn sent(browser: &Browser, language: &str) -> (PayPageRequest, OpenedPage) {
    let expires_at: i64 = sqlx::query_scalar("SELECT extract(epoch FROM now() + interval '1 hour')::bigint")
        .fetch_one(&browser.pool)
        .await
        .unwrap();
    let request = PayPageRequest {
        page_id: unique(&browser.pool).await,
        amount: 5005,
        currency: "PLN".into(),
        title: "Card <b>".into(),
        email: "ann@example.test".into(),
        language: language.into(),
        return_url: RETURN_URL.into(),
        expires_at,
    };
    let page = browser.provider.open_page(&request).await.unwrap();
    assert_eq!(browser.provider.open_page(&request).await.unwrap(), page);
    (request, page)
}

#[tokio::test]
async fn the_page_to_pay_on_pretends_in_both_languages_and_stays_open_until_it_is_paid() {
    let Some(pool) = test_pool().await else { return };
    let browser = Browser::new(pool).await;
    let back = (StatusCode::SEE_OTHER, Some(RETURN_URL.to_owned()));
    for (language, says, choice) in [
        ("pl", ["tylko udaje", "Zapłać", "Bank odrzucił"], PAY),
        (
            "en",
            ["only pretends", "Pay, undecided", "The bank declined"],
            PAY_LATER,
        ),
    ] {
        let (request, page) = sent(&browser, language).await;
        let state = async || browser.provider.page_state(&page.page_ref).await.unwrap();
        let (status, body) = browser.show(&page.url).await;
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains(says[0]) && body.contains(says[1]), "{body}");
        assert!(body.contains("Card &lt;b&gt;") && body.contains("50.05 PLN"), "{body}");
        assert!(!body.contains(says[2]) && !body.contains("<input"), "{body}");
        let else_ = browser.press(&page.url, "choice=else".into()).await;
        assert_eq!(else_.0, StatusCode::BAD_REQUEST);
        assert_eq!(browser.press(&page.url, "choice=give_up".into()).await, back);
        let declined = browser.pressed(&page.url, "choice=decline").await;
        assert!(declined.contains(says[2]) && declined.contains("<button"), "{declined}");
        assert_eq!(state().await, PayPageState::Open);

        for _ in 0..2 {
            assert_eq!(browser.press(&page.url, format!("choice={choice}")).await, back);
        }
        let (_, body) = browser.show(&page.url).await;
        assert!(!body.contains("<button") && body.contains("href"), "{body}");
        let payments = "SELECT ref FROM payments.fake_payments WHERE charge_id = $1";
        let payments: Vec<String> = sqlx::query_scalar(payments)
            .bind(&request.page_id)
            .fetch_all(&browser.pool)
            .await
            .unwrap();
        assert_eq!(payments.len(), 1, "it is paid once");
        if choice == PAY_LATER {
            assert_eq!(state().await, PayPageState::Open);
            assert_eq!(
                browser.provider.close_page(&page.page_ref).await.unwrap(),
                PayPageState::Open
            );
            browser.provider.age_payment(&payments[0]).await;
        }
        let PayPageState::Paid(held) = state().await else {
            panic!("{choice} did not pay")
        };
        assert_eq!((held.amount, held.state), (5005, ChargeState::Succeeded));
        assert_eq!(
            (held.payment_ref, held.charge_id),
            (payments[0].clone(), Some(request.page_id))
        );
    }
    let nobody = format!("/payments/pretended/ppag_{}", unique(&browser.pool).await);
    assert_eq!(browser.show(&nobody).await.0, StatusCode::NOT_FOUND);
    assert_eq!(
        browser.press(&nobody, "choice=pay".into()).await,
        (StatusCode::NOT_FOUND, None)
    );
}
