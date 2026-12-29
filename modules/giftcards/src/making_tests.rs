use giftcardsapi::CardState;

use super::{make_card, Making, NewCard, Origin};
use crate::purge::purge_user;
use crate::test_support::{add, balance, coded, issued, make, mine, on_own_database, owned, ANN, BOB};

#[tokio::test]
async fn the_same_key_makes_one_card_also_when_asked_from_two_sides_at_once() {
    on_own_database(async |pool| {
        let (id, _) = coded(&pool, "a", 5_000).await;
        let again = Making::Repeated { card_id: id.clone() };
        assert_eq!(make(&pool, &issued("a", None, 5_000)).await, again);
        assert_eq!(balance(&pool, &id).await, 5_000);

        let card = issued("b", Some(ANN), 700);
        let mut first = pool.begin().await.unwrap();
        let made = make_card(&mut first, &card).await.unwrap();
        let Making::Made { card_id, code: None } = made else {
            panic!("{made:?}");
        };
        let (second, ()) = tokio::join!(make(&pool, &card), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            first.commit().await.unwrap();
        });
        assert_eq!(
            second,
            Making::Repeated {
                card_id: card_id.clone()
            }
        );
        let mine = mine(&pool, ANN).await;
        assert_eq!(mine.len(), 1);
        let card = &mine[0];
        assert_eq!((card.id.as_str(), card.state), (card_id.as_str(), CardState::Active));
        assert_eq!((card.value, card.balance, card.held), (700, 700, 0));
    })
    .await;
}

/// Two sides at once with no lock of an account between them.
#[tokio::test]
async fn the_same_key_at_once_without_an_account_makes_one_code() {
    on_own_database(async |pool| {
        let card = issued("a", None, 700);
        let mut first = pool.begin().await.unwrap();
        let Making::Made { card_id, code: Some(_) } = make_card(&mut first, &card).await.unwrap() else {
            panic!("the first is made");
        };
        let (second, ()) = tokio::join!(make(&pool, &card), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            first.commit().await.unwrap();
        });
        assert_eq!(second, Making::Repeated { card_id });
    })
    .await;
}

#[tokio::test]
async fn a_key_of_another_card_is_told_apart_and_a_card_somebody_added_since_is_the_same() {
    on_own_database(async |pool| {
        let (id, code) = coded(&pool, "a", 5_000).await;
        owned(&pool, "b", ANN, 5_000).await;
        let waits = issued("a", None, 5_000);
        let anns = issued("b", Some(ANN), 5_000);
        for other in [
            NewCard { value: 5_001, ..waits },
            NewCard {
                currency: "EUR",
                ..waits
            },
            NewCard {
                origin: Origin::Sold,
                ..waits
            },
            NewCard {
                user_id: Some(ANN),
                ..waits
            },
            NewCard {
                user_id: Some(BOB),
                ..anns
            },
            NewCard { user_id: None, ..anns },
        ] {
            assert_eq!(make(&pool, &other).await, Making::KeyTaken, "{other:?}");
        }
        assert!(add(&pool, BOB, &code).await.unwrap().added);
        assert_eq!(make(&pool, &waits).await, Making::Repeated { card_id: id });
    })
    .await;
}

#[tokio::test]
async fn a_deleted_account_gets_no_card_and_a_card_of_nothing_is_not_made() {
    on_own_database(async |pool| {
        let mut deletion = pool.begin().await.unwrap();
        purge_user(&mut deletion, ANN).await.unwrap();
        deletion.commit().await.unwrap();
        assert_eq!(make(&pool, &issued("a", Some(ANN), 700)).await, Making::Deleted);
        let mut conn = pool.acquire().await.unwrap();
        for value in [0, -1] {
            assert!(
                make_card(&mut conn, &issued("b", None, value)).await.is_err(),
                "{value}"
            );
        }
        let cards: i64 = sqlx::query_scalar("SELECT count(*) FROM giftcards.cards")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(cards, 0);
    })
    .await;
}
