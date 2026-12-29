use giftcardsapi::{Cards, HistoryPage, MovementKind, MyCards, MAX_PAGE_LIMIT};
use opsapi::{Identity, Status};

use crate::test_support::{balance, coded, mine, movement, on_own_database, owned, service, switch, ANN, BOB};

#[tokio::test]
async fn the_history_is_read_in_pages_and_adds_up_to_the_balance() {
    on_own_database(async |pool| {
        let id = owned(&pool, "a", ANN, 5_000).await;
        assert!(movement(&pool, &id, "1", -3_000, Some("an order")).await);
        assert!(movement(&pool, &id, "2", 1_000, Some("an order")).await);
        assert!(!movement(&pool, &id, "3", -3_001, None).await, "below zero");
        assert!(!movement(&pool, &id, "2", 1_000, None).await, "the key is there");
        assert_eq!(balance(&pool, &id).await, 3_000);
        assert_eq!(mine(&pool, ANN).await[0].balance, 3_000);

        let svc = service(&pool);
        let page = async |user: &str, card: &str, cursor: &str, limit| {
            svc.card_history(Identity::user(user), card.into(), cursor.into(), limit)
                .await
        };
        let first = page(ANN, &id, "", 2).await.unwrap();
        let rest = page(ANN, &id, &first.next_cursor, 2).await.unwrap();
        let lines: Vec<_> = first.items.iter().chain(&rest.items).collect();
        let shown: Vec<_> = lines
            .iter()
            .map(|m| (m.kind, m.amount, m.order_id.as_deref()))
            .collect();
        let order = Some("an order");
        let want = [
            (MovementKind::Paid, 1_000, order),
            (MovementKind::Paid, -3_000, order),
            (MovementKind::Loaded, 5_000, None),
        ];
        assert_eq!((shown.as_slice(), rest.next_cursor.as_str()), (&want[..], ""));
        assert_eq!(page(ANN, &id, "", MAX_PAGE_LIMIT + 1).await.unwrap().items.len(), 3);

        let nothing = HistoryPage::default();
        assert_eq!(page(BOB, &id, "", 0).await.unwrap(), nothing);
        assert_eq!(page(ANN, "no\0card", "", 0).await.unwrap(), nothing);
        assert_eq!(page(ANN, BOB, "", 0).await.unwrap(), nothing);
        for (cursor, limit) in [("", -1), ("a cursor", 0), ("0", 0), ("+1", 0)] {
            assert_eq!(page(ANN, &id, cursor, limit).await.unwrap_err().status, Status::Invalid);
        }

        switch(&pool, false).await;
        assert_eq!(page(ANN, &id, "", 0).await.unwrap(), nothing);
        assert_eq!(
            svc.my_cards(Identity::user(ANN)).await.unwrap(),
            MyCards { cards: None }
        );
    })
    .await;
}

#[tokio::test]
async fn a_person_sees_their_own_cards_the_newest_first() {
    on_own_database(async |pool| {
        coded(&pool, "nobody's", 100).await;
        let old = owned(&pool, "a", ANN, 100).await;
        let new = owned(&pool, "b", ANN, 200).await;
        owned(&pool, "c", BOB, 300).await;
        let ids: Vec<String> = mine(&pool, ANN).await.into_iter().map(|card| card.id).collect();
        assert_eq!(ids, [new, old]);
    })
    .await;
}
