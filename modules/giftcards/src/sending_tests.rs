use giftcardsapi::PurchaseState;

use crate::fake_pages::{shop, EVA};
use crate::issuing::tests::{code_in, mails};
use crate::test_support::{add, on_own_database, run, switch, ANN, BOB};

#[tokio::test]
async fn a_day_begins_its_sending_at_nine_in_warsaw_on_both_sides_of_a_change_of_the_clock() {
    on_own_database(async |pool| {
        let times: Vec<String> = sqlx::query_scalar(
            "SELECT to_char(giftcards.sending_time(d::date) AT TIME ZONE 'UTC', 'MM-DD HH24:MI') \
               FROM unnest(ARRAY['2027-03-27', '2027-03-28', '2027-10-30', '2027-10-31']) WITH ORDINALITY a (d, n) ORDER BY n",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(times, ["03-27 08:00", "03-28 07:00", "10-30 07:00", "10-31 08:00"]);

        let shop = shop(&pool).await;
        let id = shop.bought(ANN, 1, 200).await;
        let on_its_day: bool =
            sqlx::query_scalar("SELECT due_at = giftcards.sending_time(day) FROM giftcards.purchases WHERE id = $1")
                .bind(&id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(on_its_day);
    })
    .await;
}

#[tokio::test]
async fn a_card_is_mailed_once_and_not_before_its_day() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.bought(ANN, 1, 1).await;
        shop.svc.send_due(&shop.bus).await.unwrap();
        assert!(mails(&pool).await.is_empty());

        shop.due(&id).await;
        let (one, other) = tokio::join!(shop.svc.send_due(&shop.bus), shop.svc.send_due(&shop.bus));
        one.and(other).unwrap();
        shop.due(&id).await;
        shop.svc.send_due(&shop.bus).await.unwrap();
        let [mail] = mails(&pool).await.try_into().unwrap();
        assert_eq!(mail.to, EVA);
        assert!(mail.body.starts_with("Dzień dobry, Eva!\n\nMasz kartę podarunkową"), "{}", mail.body);
        let end = "nikomu go nie podawaj.\n\nWiadomość od kupującego:\n> All the best!\n> Ann\nKoniec wiadomości od kupującego.\n";
        assert!(mail.body.ends_with(end), "{}", mail.body);

        let sent = shop.one(ANN, &id).await.unwrap();
        assert_eq!((sent.state, sent.sent_at.is_some()), (PurchaseState::Sent, true));
        assert_eq!(add(&pool, BOB, code_in(&mail)).await.unwrap().card.balance, 5_000);
        assert_eq!(shop.one(ANN, &id).await.unwrap().state, PurchaseState::Added);
    })
    .await;
}

#[tokio::test]
async fn a_card_that_cannot_be_sent_waits_and_keeps_no_other_back() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let ids = [shop.bought(ANN, 1, 0).await, shop.bought(ANN, 2, 0).await];
        let due = async || {
            for id in &ids {
                shop.due(id).await;
            }
            shop.svc.send_due(&shop.bus).await.unwrap();
        };
        switch(&pool, false).await;
        due().await;
        assert!(mails(&pool).await.is_empty(), "its code would open nothing");
        switch(&pool, true).await;
        let block = "UPDATE giftcards.cards SET blocked_at = now() \
                      WHERE id = (SELECT card_id FROM giftcards.purchases WHERE id = $1)";
        run(&pool, block, &ids[0]).await;
        due().await;
        assert_eq!(mails(&pool).await.len(), 1);
        let first = shop.one(ANN, &ids[0]).await.unwrap();
        assert_eq!(first.state, PurchaseState::Waiting);

        run(
            &pool,
            "UPDATE giftcards.cards SET blocked_at = NULL WHERE $1 <> ''",
            &ids[0],
        )
        .await;
        due().await;
        assert_eq!(mails(&pool).await.len(), 2);
    })
    .await;
}
