use std::sync::atomic::Ordering;

use giftcardsapi::{Sales as _, GUEST_ACCOUNT};
use opsapi::Identity;

use super::*;
use crate::fake_pages::{buyer, charge, day, for_eva, shop, Shop, EVA};
use crate::issuing::tests::{code_in, mails};
use crate::test_support::{add, balance, contact, on_own_database, service_of, switch, word, ANN, BOB};

async fn count(pool: &PgPool, what: &'static str) -> i64 {
    sqlx::query_scalar(what).fetch_one(pool).await.unwrap()
}

const CARDS: &str = "SELECT count(*) FROM giftcards.cards";
const PURCHASES: &str = "SELECT count(*) FROM giftcards.purchases";

async fn listed(shop: &Shop, cursor: &str, limit: i64) -> PurchasesPage {
    let asked = shop.svc.my_purchases(Identity::user(ANN), cursor.into(), limit).await;
    asked.unwrap()
}

#[tokio::test]
async fn a_purchase_without_an_answer_goes_on_under_its_key() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let asked = for_eva(&pool, 3).await;
        shop.pages.loses_answers.store(true, Ordering::SeqCst);
        let lost = shop.buy(ANN, 1, &asked).await.unwrap_err();
        assert_eq!(lost.status, Status::Unavailable);
        shop.pages.loses_answers.store(false, Ordering::SeqCst);

        // What the operator changed meanwhile does not matter to it.
        switch(&pool, false).await;
        let (one, other) = tokio::join!(shop.buy(ANN, 1, &asked), shop.buy(ANN, 1, &asked));
        let (one, other) = (one.unwrap(), other.unwrap());
        assert_eq!(one, other);
        assert_eq!(shop.pages.keys(), std::slice::from_ref(&one.id));
        assert_eq!((one.state, one.recipient_email.as_str()), (PurchaseState::Unpaid, EVA));
        assert!(one.url.is_some());
        switch(&pool, true).await;

        let changed = NewPurchase {
            recipient_name: "Ewa".into(),
            ..asked.clone()
        };
        assert_eq!(word(shop.buy(ANN, 1, &changed).await), OTHER_PURCHASE);
        assert_ne!(shop.buy(BOB, 1, &changed).await.unwrap().id, one.id);
        assert_eq!(shop.one(BOB, &one.id).await, None);
        assert_eq!(count(&pool, PURCHASES).await, 2);
        shop.buy(ANN, 2, &asked).await.unwrap();
        let page = listed(&shop, "", 1).await;
        let rest = listed(&shop, &page.next_cursor, 1).await;
        assert_eq!(
            (rest.items[0].id.as_str(), rest.next_cursor.as_str()),
            (one.id.as_str(), "")
        );
    })
    .await;
}

#[tokio::test]
async fn what_is_not_sold_or_cannot_be_sent_is_refused_and_leaves_nothing() {
    on_own_database(async |pool| {
        let mut shop = shop(&pool).await;
        let good = for_eva(&pool, 0).await;
        let mut bad = vec![];
        for amount in [999, 2_001, 5_001, 0, -5_000] {
            bad.push((AMOUNT_NOT_SOLD, NewPurchase { amount, ..good.clone() }));
        }
        let currency = "EUR".to_owned();
        bad.push((
            AMOUNT_NOT_SOLD,
            NewPurchase {
                currency,
                ..good.clone()
            },
        ));
        for day in [
            day(&pool, -1).await,
            day(&pool, 366).await,
            "2027-02-30".into(),
            "tomorrow".into(),
        ] {
            bad.push((DAY_REFUSED, NewPurchase { day, ..good.clone() }));
        }
        for recipient_email in ["eva", "eva@mail.example, bob@mail.example"] {
            let recipient_email = recipient_email.to_owned();
            bad.push((
                RECIPIENT_REFUSED,
                NewPurchase {
                    recipient_email,
                    ..good.clone()
                },
            ));
        }
        let recipient_name = "evil.example".to_owned();
        bad.push((
            RECIPIENT_NAME_REFUSED,
            NewPurchase {
                recipient_name,
                ..good.clone()
            },
        ));
        for message in ["ż".repeat(MAX_MESSAGE_CHARS + 1), "see evil.com".into()] {
            bad.push((
                MESSAGE_REFUSED,
                NewPurchase {
                    message,
                    ..good.clone()
                },
            ));
        }
        for (want, purchase) in bad {
            assert_eq!(word(shop.buy(ANN, 1, &purchase).await), want, "{purchase:?}");
        }
        for (want, answer) in [(EMAIL_NOT_VERIFIED, buyer(false)), (GUEST_ACCOUNT, contact(Some(true)))] {
            shop.svc.contacts = service_of(&pool, Ok(answer)).contacts;
            assert_eq!(word(shop.buy(ANN, 1, &good).await), want);
        }
        shop.svc.contacts = service_of(&pool, Ok(buyer(true))).contacts;
        switch(&pool, false).await;
        assert_eq!(word(shop.buy(ANN, 1, &good).await), NOT_SOLD);
        switch(&pool, true).await;
        let address = shop.svc.shop.take();
        assert_eq!(shop.svc.selling().await.unwrap(), Selling::default());
        shop.svc.shop = address;
        assert_eq!((count(&pool, PURCHASES).await, shop.pages.keys().len()), (0, 0));

        for n in 0..MAX_PURCHASES_PER_HOUR as u8 {
            shop.buy(
                ANN,
                n,
                &NewPurchase {
                    amount: 2_000,
                    ..good.clone()
                },
            )
            .await
            .unwrap();
        }
        assert_eq!(word(shop.buy(ANN, 99, &good).await), TOO_MANY_PURCHASES);
    })
    .await;
}

#[tokio::test]
async fn a_purchase_payments_refuses_leaves_nothing_unless_its_page_may_be_open() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let asked = for_eva(&pool, 0).await;
        let refuse = |answer| *shop.pages.refuses.lock().unwrap() = answer;
        let no_provider = || Err(Error::unavailable(format!("{NO_PROVIDER}: nothing can be paid")));
        let answers = [
            (NOT_SOLD, no_provider()),
            (NOT_SOLD, Ok(PageAnswer::NotOffered)),
            ("return_url", Err(Error::invalid("return_url: not listed"))),
        ];
        // Together more than an hour allows.
        for n in 0..4 {
            for (want, answer) in &answers {
                refuse(Some(answer.clone()));
                let (one, other) = tokio::join!(shop.buy(ANN, n, &asked), shop.buy(ANN, n, &asked));
                assert_eq!((word(one).as_str(), word(other).as_str()), (*want, *want));
                assert_eq!(count(&pool, PURCHASES).await, 0);
            }
        }
        refuse(None);
        let other = NewPurchase {
            amount: 10_000,
            ..asked.clone()
        };
        let open = shop.buy(ANN, 1, &other).await.unwrap();
        assert_eq!(listed(&shop, "", 0).await.items.len(), 1);

        shop.pages.loses_answers.store(true, Ordering::SeqCst);
        assert_eq!(shop.buy(ANN, 2, &asked).await.unwrap_err().status, Status::Unavailable);
        shop.pages.loses_answers.store(false, Ordering::SeqCst);
        for (_, answer) in answers {
            refuse(Some(answer));
            shop.buy(ANN, 1, &other).await.unwrap_err();
            shop.buy(ANN, 2, &asked).await.unwrap_err();
        }
        assert_eq!(count(&pool, PURCHASES).await, 2, "somebody can pay on their pages");
        assert_eq!(shop.one(ANN, &open.id).await.unwrap().state, PurchaseState::Unpaid);
    })
    .await;
}

#[tokio::test]
async fn a_payment_told_twice_makes_one_card_without_a_code() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.buy(ANN, 1, &for_eva(&pool, 3).await).await.unwrap().id;
        let told = charge(&id);
        for not_ours in [
            ChargeChanged {
                caller: "store".into(),
                ..told.clone()
            },
            ChargeChanged {
                change: ChargeChange::Declined,
                ..told.clone()
            },
            ChargeChanged {
                amount: 4_999,
                ..told.clone()
            },
            ChargeChanged {
                key: "another".into(),
                ..told.clone()
            },
        ] {
            shop.told(&not_ours).await;
        }
        assert_eq!(count(&pool, CARDS).await, 0);
        shop.pages.becomes(&id, PageState::Paid);
        let coming = shop.one(ANN, &id).await.unwrap();
        assert_eq!((coming.state, coming.url), (PurchaseState::Waiting, None));

        tokio::join!(shop.paid(&id), shop.paid(&id));
        shop.paid(&id).await;
        type Card = (String, String, Option<Vec<u8>>, Option<String>);
        let cards: Vec<Card> = sqlx::query_as("SELECT id, origin, code_digest, user_id FROM giftcards.cards")
            .fetch_all(&pool)
            .await
            .unwrap();
        let [(card, origin, None, None)] = cards.as_slice() else {
            panic!("one card that nobody has or can open: {cards:?}");
        };
        assert_eq!((origin.as_str(), balance(&pool, card).await), ("sold", 5_000));
        assert_eq!(shop.one(ANN, &id).await.unwrap().state, PurchaseState::Waiting);
        assert_eq!(shop.buy(ANN, 1, &for_eva(&pool, 3).await).await.unwrap().url, None);
    })
    .await;
}

#[tokio::test]
async fn a_purchase_paid_after_its_page_was_closed_still_gets_its_card() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let asked = for_eva(&pool, 0).await;
        let mut ids = vec![];
        for (n, end) in [PageState::Closed, PageState::Expired, PageState::Open]
            .into_iter()
            .enumerate()
        {
            let id = shop.buy(ANN, n as u8, &asked).await.unwrap().id;
            shop.pages.becomes(&id, end);
            shop.due(&id).await;
            ids.push(id);
        }
        shop.pages.loses_answers.store(true, Ordering::SeqCst);
        assert!(shop.svc.look_at_unpaid().await.is_err());
        assert_eq!(listed(&shop, "", 0).await.items.len(), 3, "no answer is no end");
        shop.pages.loses_answers.store(false, Ordering::SeqCst);
        for id in &ids {
            shop.due(id).await;
        }
        shop.svc.look_at_unpaid().await.unwrap();
        let left = listed(&shop, "", 0).await.items;
        assert_eq!((left.len(), &left[0].id), (1, &ids[2]));
        assert_eq!(shop.buy(ANN, 0, &asked).await.unwrap().state, PurchaseState::NotPaid);

        shop.paid(&ids[0]).await;
        assert_eq!(shop.one(ANN, &ids[0]).await.unwrap().state, PurchaseState::Waiting);
        shop.due(&ids[0]).await;
        shop.svc.send_due(&shop.bus).await.unwrap();
        assert_eq!(mails(&pool).await.len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_deleted_buyer_leaves_no_recipient_and_a_sent_card_works_on() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let sent = shop.bought(ANN, 1, 0).await;
        shop.due(&sent).await;
        shop.svc.send_due(&shop.bus).await.unwrap();
        let waiting = shop.bought(ANN, 2, 3).await;
        let unpaid = shop.buy(ANN, 3, &for_eva(&pool, 0).await).await.unwrap().id;
        let bobs = shop.bought(BOB, 1, 3).await;

        for _ in 0..2 {
            shop.deleted(ANN).await;
        }
        shop.paid(&unpaid).await;
        for id in [&waiting, &unpaid] {
            shop.due(id).await;
        }
        shop.svc.send_due(&shop.bus).await.unwrap();
        let after = mails(&pool).await;
        assert_eq!(after.len(), 1);
        type Kept = (String, bool);
        let kept: Vec<Kept> = sqlx::query_as(
            "SELECT state, num_nonnulls(user_id, recipient_email, recipient_name, message) = 0 \
               FROM giftcards.purchases ORDER BY n",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let want = [("sent", true), ("stranded", true), ("stranded", true), ("paid", false)];
        assert_eq!(kept, want.map(|(state, gone)| (state.to_owned(), gone)));
        assert_eq!(count(&pool, CARDS).await, 4);
        assert_eq!(shop.one(BOB, &bobs).await.unwrap().state, PurchaseState::Waiting);
        assert_eq!(add(&pool, BOB, code_in(&after[0])).await.unwrap().card.balance, 5_000);
        assert_eq!(word(shop.buy(ANN, 4, &for_eva(&pool, 0).await).await), GUEST_ACCOUNT);
    })
    .await;
}
