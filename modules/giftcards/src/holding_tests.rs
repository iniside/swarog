use giftcardsapi::{
    Cards, GiveBackAnswer as Back, HoldAnswer, Holds, MovementKind, NewHold, ReleaseAnswer, SpendAnswer,
};
use opsapi::{Identity, Status};
use sqlx::PgPool;

use crate::purge::close_cards;
use crate::test_support::{add, balance, coded, mine, on_own_database, owned, run, service, switch, ANN, BOB};

/// A hold of Ann's card for the order `key`, that must leave nothing.
fn asked(key: &str, card: &str, at_most: i64) -> NewHold {
    NewHold {
        key: key.into(),
        card_id: card.into(),
        user_id: ANN.into(),
        order_id: Some(format!("order-{key}")),
        currency: "PLN".into(),
        at_most,
        least_left: 0,
    }
}

/// Without the number of the card, which every hold that stands has.
async fn hold(pool: &PgPool, new: &NewHold) -> HoldAnswer {
    match service(pool).hold(new.clone()).await.unwrap() {
        HoldAnswer::Held { amount, number } => {
            let of_card: String = sqlx::query_scalar("SELECT number FROM giftcards.cards WHERE id = $1")
                .bind(&new.card_id)
                .fetch_one(pool)
                .await
                .unwrap();
            assert_eq!(number, Some(of_card));
            held(amount)
        }
        other => other,
    }
}

fn held(amount: i64) -> HoldAnswer {
    HoldAnswer::Held { amount, number: None }
}

async fn release(pool: &PgPool, key: &str) -> ReleaseAnswer {
    service(pool).release(key.into()).await.unwrap()
}

async fn spend(pool: &PgPool, key: &str) -> SpendAnswer {
    service(pool).spend(key.into()).await.unwrap()
}

async fn give_back(pool: &PgPool, key: &str, return_key: &str, amount: i64) -> Back {
    service(pool)
        .give_back(key.into(), return_key.into(), amount)
        .await
        .unwrap()
}

/// Closes Ann's cards, as her deletion does.
async fn delete_ann(pool: &PgPool) {
    let mut deletion = pool.begin().await.unwrap();
    close_cards(&mut deletion, ANN).await.unwrap();
    deletion.commit().await.unwrap();
}

const BLOCK: &str = "UPDATE giftcards.cards SET blocked_at = now() WHERE id = $1";

#[tokio::test]
async fn two_orders_at_once_hold_no_more_than_the_card_has_and_one_order_twice_holds_once() {
    on_own_database(async |pool| {
        for turn in 0..10 {
            let card = owned(&pool, &format!("card/{turn}"), ANN, 5_000).await;
            let (a, b) = (format!("a{turn}"), format!("b{turn}"));
            let (a, b) = (asked(&a, &card, 4_000), asked(&b, &card, 4_000));
            let (first, again, second) = tokio::join!(hold(&pool, &a), hold(&pool, &a), hold(&pool, &b));
            assert_eq!(first, again);
            let mut amounts = [first, second].map(|answer| match answer {
                HoldAnswer::Held { amount, .. } => amount,
                other => panic!("{other:?}"),
            });
            amounts.sort();
            assert_eq!(amounts, [1_000, 4_000]);
            assert_eq!(balance(&pool, &card).await, 0);
            let shown = mine(&pool, ANN).await;
            let shown = shown.iter().find(|one| one.id == card).unwrap();
            assert_eq!((shown.balance, shown.held), (0, 5_000));
        }
    })
    .await;
}

#[tokio::test]
async fn a_hold_takes_the_whole_or_leaves_the_least_that_must_be_paid() {
    on_own_database(async |pool| {
        for (turn, on_card, at_most, least_left, want) in [
            (1, 5_000, 3_000, 200, Some(3_000)),
            (2, 5_000, 5_000, 200, Some(5_000)),
            (3, 5_000, 5_001, 200, Some(4_801)),
            (4, 5_000, 5_200, 200, Some(5_000)),
            (5, 5_000, 9_000, 200, Some(5_000)),
            (6, 100, 150, 200, None),
            (7, 100, 200, 200, None),
        ] {
            let card = owned(&pool, &format!("card/{turn}"), ANN, on_card).await;
            let new = NewHold {
                least_left,
                ..asked(&turn.to_string(), &card, at_most)
            };
            let want = want.map_or(HoldAnswer::Nothing, held);
            assert_eq!(hold(&pool, &new).await, want, "{turn}");
            assert_eq!(hold(&pool, &new).await, want, "{turn} again");
            let held = if let HoldAnswer::Held { amount, .. } = want {
                amount
            } else {
                0
            };
            assert_eq!(balance(&pool, &card).await, on_card - held, "{turn}");
        }
    })
    .await;
}

#[tokio::test]
async fn each_end_of_a_hold_is_final_and_repeatable() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        let (paid, unpaid) = (asked("paid", &card, 1_000), asked("unpaid", &card, 2_000));
        for new in [&paid, &unpaid] {
            assert_eq!(hold(&pool, new).await, held(new.at_most));
        }
        for _ in 0..2 {
            assert_eq!(spend(&pool, "paid").await, SpendAnswer::Spent { amount: 1_000 });
            assert_eq!(release(&pool, "paid").await, ReleaseAnswer::Spent { amount: 1_000 });
            assert_eq!(hold(&pool, &paid).await, HoldAnswer::Spent { amount: 1_000 });
            assert_eq!(release(&pool, "unpaid").await, ReleaseAnswer::Released);
            assert_eq!(spend(&pool, "unpaid").await, SpendAnswer::Released);
            assert_eq!(give_back(&pool, "unpaid", "r", 1).await, Back::Released);
            assert_eq!(hold(&pool, &unpaid).await, HoldAnswer::Released);
            assert_eq!(balance(&pool, &card).await, 4_000);
        }
        assert_eq!(mine(&pool, ANN).await[0].held, 0);

        let history = service(&pool)
            .card_history(Identity::user(ANN), card, String::new(), 0)
            .await
            .unwrap();
        let lines: Vec<_> = history
            .items
            .iter()
            .map(|m| (m.kind, m.amount, m.order_id.as_deref()))
            .collect();
        let want = [
            (MovementKind::Released, 2_000, Some("order-unpaid")),
            (MovementKind::Paid, -2_000, Some("order-unpaid")),
            (MovementKind::Paid, -1_000, Some("order-paid")),
            (MovementKind::Loaded, 5_000, None),
        ];
        assert_eq!(lines, want);
    })
    .await;
}

/// Released and spent from two sides at once: one of them holds, and both are told which.
#[tokio::test]
async fn a_release_beside_a_spending_ends_the_hold_one_way() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        for turn in 0..10 {
            let key = turn.to_string();
            let before = balance(&pool, &card).await;
            assert_eq!(hold(&pool, &asked(&key, &card, 100)).await, held(100));
            let (released, spent) = tokio::join!(release(&pool, &key), spend(&pool, &key));
            let after = match (released, spent) {
                (ReleaseAnswer::Released, SpendAnswer::Released) => before,
                (ReleaseAnswer::Spent { amount: 100 }, SpendAnswer::Spent { amount: 100 }) => before - 100,
                other => panic!("{other:?}"),
            };
            assert_eq!(balance(&pool, &card).await, after);
        }
    })
    .await;
}

#[tokio::test]
async fn a_release_before_its_hold_arrives_keeps_the_hold_out() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        for _ in 0..2 {
            assert_eq!(release(&pool, "early").await, ReleaseAnswer::Released);
            assert_eq!(hold(&pool, &asked("early", &card, 1_000)).await, HoldAnswer::Released);
        }
        assert_eq!(spend(&pool, "never").await, SpendAnswer::NoSuchHold);
        assert_eq!(give_back(&pool, "never", "r", 1).await, Back::NoSuchHold);
        let late = hold(&pool, &asked("never", &card, 1_000)).await;
        assert_eq!(late, held(1_000), "asking kept nothing");
        assert_eq!(balance(&pool, &card).await, 4_000);
    })
    .await;
}

#[tokio::test]
async fn a_refusal_has_its_word_and_stays_under_its_key() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        let blocked = owned(&pool, "blocked", ANN, 5_000).await;
        run(&pool, BLOCK, &blocked).await;
        let bobs = owned(&pool, "bobs", BOB, 5_000).await;
        let (nobodys, _) = coded(&pool, "nobodys", 5_000).await;
        let euro = NewHold {
            currency: "EUR".into(),
            ..asked("euro", &card, 1)
        };
        let off = asked("off", &card, 1);
        switch(&pool, false).await;
        assert_eq!(hold(&pool, &off).await, HoldAnswer::SwitchedOff);
        switch(&pool, true).await;
        for (new, want) in [
            (off, HoldAnswer::SwitchedOff),
            (euro, HoldAnswer::OtherCurrency),
            (asked("blocked", &blocked, 1), HoldAnswer::CardBlocked),
            (asked("bobs", &bobs, 1), HoldAnswer::NoSuchCard),
            (asked("nobodys", &nobodys, 1), HoldAnswer::NoSuchCard),
            (asked("unknown", ANN, 1), HoldAnswer::NoSuchCard),
            (asked("no-card", "no\0card", 1), HoldAnswer::NoSuchCard),
        ] {
            assert_eq!(hold(&pool, &new).await, want, "{new:?}");
            assert_eq!(hold(&pool, &new).await, want, "{new:?} again");
        }
        run(
            &pool,
            "UPDATE giftcards.cards SET blocked_at = NULL WHERE id = $1",
            &blocked,
        )
        .await;
        let again = hold(&pool, &asked("blocked", &blocked, 1)).await;
        assert_eq!(again, HoldAnswer::CardBlocked, "a late copy of a refused call");
        assert_eq!(spend(&pool, "blocked").await, SpendAnswer::Released);
        for card in [&card, &blocked, &bobs, &nobodys] {
            assert_eq!(balance(&pool, card).await, 5_000);
        }
    })
    .await;
}

#[tokio::test]
async fn a_key_with_other_contents_is_told_and_a_broken_value_is_invalid() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        let other_card = owned(&pool, "other", ANN, 5_000).await;
        let new = asked("a", &card, 1_000);
        assert_eq!(hold(&pool, &new).await, held(1_000));
        let with = |change: fn(&mut NewHold)| {
            let mut other = new.clone();
            change(&mut other);
            other
        };
        for other in [
            NewHold {
                card_id: other_card.clone(),
                ..new.clone()
            },
            with(|h| h.user_id = BOB.into()),
            with(|h| h.order_id = None),
            with(|h| h.currency = "EUR".into()),
            with(|h| h.at_most += 1),
            with(|h| h.least_left += 1),
        ] {
            assert_eq!(hold(&pool, &other).await, HoldAnswer::OtherContents, "{other:?}");
        }
        assert_eq!(balance(&pool, &card).await + balance(&pool, &other_card).await, 9_000);

        for broken in [
            with(|h| h.key = String::new()),
            with(|h| h.key = "a key".into()),
            with(|h| h.order_id = Some(String::new())),
            with(|h| h.user_id = "a\0b".into()),
            with(|h| h.currency = "pln".into()),
            with(|h| h.at_most = 0),
            with(|h| h.least_left = -1),
        ] {
            let refused = service(&pool).hold(broken.clone()).await.unwrap_err();
            assert_eq!(refused.status, Status::Invalid, "{broken:?}");
        }
        for (return_key, amount) in [("r", 0), ("", 1), ("a key", 1)] {
            let refused = service(&pool).give_back("a".into(), return_key.into(), amount).await;
            assert_eq!(refused.unwrap_err().status, Status::Invalid, "{return_key:?} {amount}");
        }
        assert_eq!(
            release(&pool, "a").await,
            ReleaseAnswer::Released,
            "nothing broken spent it"
        );
    })
    .await;
}

#[tokio::test]
async fn returns_happen_once_each_and_never_go_above_what_was_spent() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        let first = hold(&pool, &asked("a", &card, 3_000)).await;
        assert_eq!(first, held(3_000));
        for _ in 0..2 {
            assert_eq!(give_back(&pool, "a", "1", 1_000).await, Back::Returned);
        }
        assert_eq!(
            release(&pool, "a").await,
            ReleaseAnswer::Spent { amount: 3_000 },
            "spent by the return"
        );
        assert_eq!(give_back(&pool, "a", "1", 999).await, Back::OtherContents);
        assert_eq!(give_back(&pool, "a", "2", 2_001).await, Back::TooMuch { left: 2_000 });
        assert_eq!(balance(&pool, &card).await, 3_000);
        let (one, two) = tokio::join!(give_back(&pool, "a", "2", 1_500), give_back(&pool, "a", "3", 1_500));
        let left = Back::TooMuch { left: 500 };
        assert!(
            [(&Back::Returned, &left), (&left, &Back::Returned)].contains(&(&one, &two)),
            "{one:?} {two:?}"
        );
        assert_eq!(give_back(&pool, "a", "4", 500).await, Back::Returned);
        assert_eq!(give_back(&pool, "a", "5", 1).await, Back::TooMuch { left: 0 });
        assert_eq!(balance(&pool, &card).await, 5_000);

        assert_eq!(hold(&pool, &asked("b", &card, 10)).await, held(10));
        assert_eq!(
            give_back(&pool, "b", "1", 10).await,
            Back::Returned,
            "a key of a return is of its hold"
        );
        assert_eq!(balance(&pool, &card).await, 5_000);
    })
    .await;
}

#[tokio::test]
async fn a_block_and_the_switch_stop_new_holds_and_not_those_that_stand() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        for key in ["paid", "unpaid"] {
            assert_eq!(hold(&pool, &asked(key, &card, 1_000)).await, held(1_000));
        }
        run(&pool, BLOCK, &card).await;
        assert_eq!(hold(&pool, &asked("new", &card, 1)).await, HoldAnswer::CardBlocked);
        switch(&pool, false).await;
        assert_eq!(hold(&pool, &asked("paid", &card, 1_000)).await, held(1_000));
        assert_eq!(spend(&pool, "paid").await, SpendAnswer::Spent { amount: 1_000 });
        assert_eq!(release(&pool, "unpaid").await, ReleaseAnswer::Released);
        assert_eq!(give_back(&pool, "paid", "1", 400).await, Back::Returned);
        assert_eq!(balance(&pool, &card).await, 4_400);
    })
    .await;
}

#[tokio::test]
async fn after_the_account_was_deleted_a_release_is_removed_and_a_return_is_for_the_operator() {
    on_own_database(async |pool| {
        let card = owned(&pool, "card", ANN, 5_000).await;
        for key in ["unpaid", "paid", "unsaid"] {
            assert_eq!(hold(&pool, &asked(key, &card, 1_000)).await, held(1_000));
        }
        assert_eq!(give_back(&pool, "paid", "before", 300).await, Back::Returned);
        delete_ann(&pool).await;
        for _ in 0..2 {
            assert_eq!(release(&pool, "unpaid").await, ReleaseAnswer::Released);
            assert_eq!(give_back(&pool, "paid", "before", 300).await, Back::Returned);
            assert_eq!(give_back(&pool, "paid", "after", 700).await, Back::CardClosed);
            assert_eq!(
                give_back(&pool, "paid", "after", 701).await,
                Back::TooMuch { left: 700 }
            );
            assert_eq!(give_back(&pool, "unsaid", "1", 1_000).await, Back::CardClosed);
            assert_eq!(balance(&pool, &card).await, 0);
        }
        assert_eq!(spend(&pool, "unsaid").await, SpendAnswer::Spent { amount: 1_000 });
        assert_eq!(hold(&pool, &asked("new", &card, 1)).await, HoldAnswer::NoSuchCard);
        let removed: i64 = sqlx::query_scalar(
            "SELECT sum(amount)::bigint FROM giftcards.movements WHERE card_id = $1 AND kind = 'removed'",
        )
        .bind(&card)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(removed, -2_300 - 1_000);
    })
    .await;
}

/// Whichever comes first, nothing is left on the card.
#[tokio::test]
async fn a_release_beside_the_deletion_leaves_nothing_on_the_card() {
    on_own_database(async |pool| {
        for turn in 0..10 {
            let card = owned(&pool, &format!("card/{turn}"), BOB, 5_000).await;
            let key = turn.to_string();
            let new = NewHold {
                user_id: BOB.into(),
                ..asked(&key, &card, 1_000)
            };
            assert_eq!(hold(&pool, &new).await, held(1_000));
            let close = async {
                let mut deletion = pool.begin().await.unwrap();
                sqlx::query("DELETE FROM giftcards.purged_users")
                    .execute(&mut *deletion)
                    .await
                    .unwrap();
                close_cards(&mut deletion, BOB).await.unwrap();
                deletion.commit().await.unwrap();
            };
            let (released, ()) = tokio::join!(release(&pool, &key), close);
            assert_eq!(released, ReleaseAnswer::Released);
            assert_eq!(balance(&pool, &card).await, 0);
            sqlx::query("DELETE FROM giftcards.purged_users")
                .execute(&pool)
                .await
                .unwrap();
        }
    })
    .await;
}

#[tokio::test]
async fn a_code_added_again_shows_what_is_held() {
    on_own_database(async |pool| {
        let (card, code) = coded(&pool, "card", 5_000).await;
        assert_eq!(add(&pool, ANN, &code).await.unwrap().card.held, 0);
        assert_eq!(hold(&pool, &asked("a", &card, 2_000)).await, held(2_000));
        let again = add(&pool, ANN, &code).await.unwrap();
        assert!(!again.added);
        assert_eq!((again.card.balance, again.card.held), (3_000, 2_000));
        assert_eq!(mine(&pool, ANN).await, [again.card]);
    })
    .await;
}
