use controlplane::{InvokeCall, InvokeOutcome, Provider as _};
use opsapi::Error;
use sqlx::PgPool;

use super::*;
use crate::admin::{FIELD_EMAIL, FIELD_LANGUAGE, FIELD_TO, ISSUE, TO_MAIL};
use crate::test_support::{add, admin_of, on_own_database, submit, switch, wrong, zloty, ANN};

const SHOP: &str = "https://shop.example/kovan";
const ADDRESS: &str = "eva@mail.example";

fn mail_to(form: &str, address: &str, language: &str) -> InvokeCall {
    let input = [
        (FIELD_TO, TO_MAIL.to_owned()),
        (FIELD_EMAIL, address.to_owned()),
        (FIELD_LANGUAGE, language.to_owned()),
        zloty("50"),
    ];
    submit(ISSUE, None, 0, form, &input)
}

async fn mails(pool: &PgPool) -> Vec<SendRequested> {
    let sent: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' ORDER BY producer_xid, tie_breaker",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    sent.into_iter().map(|m| serde_json::from_value(m).unwrap()).collect()
}

async fn cards(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM giftcards.cards")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn code_in(mail: &SendRequested) -> &str {
    let mut lines = mail.body.lines();
    lines.find(|l| l.starts_with("Kod karty") || l.starts_with("The code of"));
    lines.next().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_for_an_address_has_its_code_in_the_mail_alone() {
    on_own_database(async |pool| {
        let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
        plane.migrate().await.unwrap();
        let accounts = || Err(Error::unavailable("not asked"));
        let a = admin_of(&pool, accounts(), Some(SHOP));
        let refused = async |a: &crate::admin::GiftcardsAdmin, address: &str| {
            wrong(a.invoke(mail_to("f1", address, "Polish")).await.unwrap()).0
        };
        assert_eq!(refused(&a, "eva").await, FIELD_EMAIL);
        assert_eq!(refused(&admin_of(&pool, accounts(), None), ADDRESS).await, FIELD_TO);
        assert_eq!(refused(&a, ADDRESS).await, FIELD_TO, "nobody sends mails");
        sqlx::query(
            "INSERT INTO asyncevents.subscriptions \
               (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
                spec_hash, start_kind, updated_at) \
             VALUES ('mail', 'mail.send_requested', 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
        )
        .execute(&pool)
        .await
        .unwrap();
        switch(&pool, false).await;
        assert_eq!(refused(&a, ADDRESS).await, FIELD_TO, "switched off");
        switch(&pool, true).await;
        assert_eq!((cards(&pool).await, mails(&pool).await.len()), (0, 0));

        let made = a.invoke(mail_to("f1", " Eva@mail.example ", "Polish")).await.unwrap();
        let InvokeOutcome::Ok {
            message, reveal: None, ..
        } = &made
        else {
            panic!("the code is in the mail only");
        };
        let sent = mails(&pool).await;
        let code = code_in(&sent[0]).to_owned();
        assert!(!message.contains(&code) && !message.contains(ADDRESS), "{message}");
        assert_eq!((sent[0].to.as_str(), sent[0].kind.as_str()), (ADDRESS, "gift-card"));
        assert!(sent[0].subject.contains("50,00 PLN") && !sent[0].subject.contains(&code));
        assert!(sent[0].body.contains("https://shop.example/kovan/#/account/gift-cards"));

        let again = a.invoke(mail_to("f1", ADDRESS, "Polish")).await.unwrap();
        assert!(matches!(again, InvokeOutcome::NoOp { .. }), "{again:?}");
        assert_eq!((cards(&pool).await, mails(&pool).await.len()), (1, 1));
        assert_eq!(add(&pool, ANN, &code).await.unwrap().card.balance, 5_000);

        a.invoke(mail_to("f2", ADDRESS, "English")).await.unwrap();
        let sent = mails(&pool).await;
        assert!(sent[1]
            .body
            .starts_with("You have a gift card for shop.example worth 50.00 PLN."));
        assert_ne!(sent[0].idempotency_key, sent[1].idempotency_key);
    })
    .await;
}
