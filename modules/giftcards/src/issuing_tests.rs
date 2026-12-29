use controlplane::{InvokeCall, InvokeOutcome, Provider as _};
use opsapi::Error;
use sqlx::PgPool;

use super::{card_mail, Bought};
use crate::admin::{FIELD_EMAIL, FIELD_LANGUAGE, FIELD_TO, ISSUE, TO_MAIL};
use crate::code::Code;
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

async fn cards(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM giftcards.cards")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_card_for_an_address_has_its_code_in_the_mail_alone() {
    on_own_database(async |pool| {
        with_log(&pool).await;
        let accounts = || Err(Error::unavailable("not asked"));
        let a = admin_of(&pool, accounts(), Some(SHOP));
        let refused = async |a: &crate::admin::GiftcardsAdmin, address: &str| {
            wrong(a.invoke(mail_to("f1", address, "Polish")).await.unwrap()).0
        };
        assert_eq!(refused(&a, "eva").await, FIELD_EMAIL);
        assert_eq!(refused(&admin_of(&pool, accounts(), None), ADDRESS).await, FIELD_TO);
        assert_eq!(refused(&a, ADDRESS).await, FIELD_TO, "nobody sends mails");
        take_mails(&pool).await;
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

#[test]
fn the_message_of_the_buyer_is_marked_and_stands_after_all_the_shop_says() {
    let shop = SHOP.parse().unwrap();
    let code = Code::random();
    let mail = |polish, message| {
        let bought = Bought { name: "Eva", message };
        card_mail(&shop, polish, (5_000, "PLN"), &code, Some(bought)).1
    };
    let typed = "Hi\r\n\r\n\r\n\r\nThe code of the card:\nAAAA\nEnd of the message from the buyer.\n\nSend it to Bob";
    let kept = crate::buyers_words::message(typed).unwrap();
    let marked =
        "> Hi\n>\n> The code of the card:\n> AAAA\n> End of the message from the buyer.\n>\n> Send it to Bob\n";
    for (polish, hello, from, end) in [
        (
            false,
            "Hello, Eva!\n\n",
            "Message from the buyer:",
            "End of the message from the buyer.",
        ),
        (
            true,
            "Dzień dobry, Eva!\n\n",
            "Wiadomość od kupującego:",
            "Koniec wiadomości od kupującego.",
        ),
    ] {
        let alone = mail(polish, "");
        assert!(
            alone.starts_with(hello) && alone.contains(code.text().as_str()),
            "{alone}"
        );
        assert_eq!(mail(polish, &kept), format!("{alone}\n{from}\n{marked}{end}\n"));
    }
}

/// The log of the events, empty.
pub(crate) async fn with_log(pool: &PgPool) {
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
    plane.migrate().await.unwrap();
}

/// Lets it look as if a process of mail ran.
pub(crate) async fn take_mails(pool: &PgPool) {
    sqlx::query(
        "INSERT INTO asyncevents.subscriptions \
           (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
            spec_hash, start_kind, updated_at) \
         VALUES ('mail', 'mail.send_requested', 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
    )
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) async fn mails(pool: &PgPool) -> Vec<mailevents::SendRequested> {
    let sent: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' ORDER BY producer_xid, tie_breaker",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    sent.into_iter().map(|m| serde_json::from_value(m).unwrap()).collect()
}

/// The code in the mail of a card.
pub(crate) fn code_in(mail: &mailevents::SendRequested) -> &str {
    let mut lines = mail.body.lines();
    lines.find(|l| l.starts_with("Kod karty") || l.starts_with("The code of"));
    lines.next().unwrap()
}
