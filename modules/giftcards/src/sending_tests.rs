use giftcardsapi::{
    NewPurchase, Purchase, PurchaseState, Sales as _, CARD_ADDED, CARD_STOPPED, NOT_SENT_YET, NO_SENDS_LEFT,
    NO_SUCH_CODE, OTHER_PURCHASE, SENT_MEANWHILE,
};
use opsapi::{Error, Identity};

use crate::fake_pages::{for_eva, shop, Shop, EVA};
use crate::issuing::tests::{code_in, mails};
use crate::test_support::{add, on_own_database, run, switch, word, ANN, BOB};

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
        shop.svc.send_due().await.unwrap();
        assert!(mails(&pool).await.is_empty());

        shop.due(&id).await;
        let (one, other) = tokio::join!(shop.svc.send_due(), shop.svc.send_due());
        one.and(other).unwrap();
        shop.due(&id).await;
        shop.svc.send_due().await.unwrap();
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
            shop.svc.send_due().await.unwrap();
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

async fn again(shop: &Shop, user: &str, id: &str, email: &str, left: i32) -> Result<Option<Purchase>, Error> {
    let sent = shop
        .svc
        .send_again(Identity::user(user), id.into(), email.into(), left)
        .await;
    sent.map(|found| found.purchase)
}

#[tokio::test]
async fn a_card_sent_again_has_a_new_code_and_the_old_one_opens_nothing() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let waiting = shop.bought(ANN, 1, 3).await;
        assert_eq!(word(again(&shop, ANN, &waiting, EVA, 3).await), NOT_SENT_YET);
        let id = shop.sent(ANN, 2).await;
        assert_eq!(shop.one(ANN, &id).await.unwrap().sends_left, Some(3));
        assert_eq!(again(&shop, BOB, &id, EVA, 3).await.unwrap(), None);

        let right = "ewa@mail.example";
        let (one, other) = tokio::join!(again(&shop, ANN, &id, right, 3), again(&shop, ANN, &id, right, 3));
        let (one, other) = (one.unwrap().unwrap(), other.unwrap().unwrap());
        assert_eq!(one, other, "the second is a repeat");
        assert_eq!((one.recipient_email.as_str(), one.sends_left), (right, Some(2)));
        assert_eq!(word(again(&shop, ANN, &id, EVA, 3).await), SENT_MEANWHILE);
        // A late repeat of the purchase names the first address.
        let bought = for_eva(&pool, 0).await;
        assert_eq!(shop.buy(ANN, 2, &bought).await.unwrap().id, id);
        let other = NewPurchase {
            amount: 10_000,
            ..bought
        };
        assert_eq!(word(shop.buy(ANN, 2, &other).await), OTHER_PURCHASE);
        let sent = mails(&pool).await;
        assert_eq!(sent.iter().map(|m| m.to.as_str()).collect::<Vec<_>>(), [EVA, right]);
        assert_eq!(word(add(&pool, BOB, code_in(&sent[0])).await), NO_SUCH_CODE);

        for left in [2, 1] {
            again(&shop, ANN, &id, right, left).await.unwrap();
        }
        assert_eq!(word(again(&shop, ANN, &id, right, 0).await), NO_SENDS_LEFT);
        let sent = mails(&pool).await;
        assert_eq!(sent.len(), 4);
        add(&pool, BOB, code_in(&sent[3])).await.unwrap();
        assert_eq!(shop.one(ANN, &id).await.unwrap().sends_left, None);
    })
    .await;
}

#[tokio::test]
async fn a_card_sent_again_beside_its_adding_ends_one_way() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        for n in 1..7 {
            let id = shop.sent(ANN, n).await;
            let before = mails(&pool).await;
            let code = code_in(before.last().unwrap());
            let (added, sent) = tokio::join!(add(&pool, BOB, code), again(&shop, ANN, &id, EVA, 3));
            let mailed = mails(&pool).await.len() - before.len();
            match added {
                Ok(_) => assert_eq!((word(sent).as_str(), mailed), (CARD_ADDED, 0)),
                Err(_) => assert_eq!((sent.unwrap().unwrap().state, mailed), (PurchaseState::Sent, 1)),
            }
        }
        let id = shop.sent(ANN, 7).await;
        let block = "UPDATE giftcards.cards SET blocked_at = now() \
                      WHERE id = (SELECT card_id FROM giftcards.purchases WHERE id = $1)";
        run(&pool, block, &id).await;
        assert_eq!(shop.one(ANN, &id).await.unwrap().sends_left, None);
        assert_eq!(word(again(&shop, ANN, &id, EVA, 3).await), CARD_STOPPED);
    })
    .await;
}
