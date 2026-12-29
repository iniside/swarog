use std::sync::atomic::Ordering;

use giftcardsapi::{HoldAnswer, Holds as _, NewHold, PurchaseState, NO_SUCH_CODE};
use sqlx::PgPool;

use super::*;
use crate::fake_charges::reversed;
use crate::fake_pages::{for_eva, shop, Shop};
use crate::issuing::tests::{code_in, mails};
use crate::test_support::{add, balance, on_own_database, word, ANN, BOB};

async fn blocked(pool: &PgPool, card: &str) -> bool {
    let sql = "SELECT blocked_at IS NOT NULL FROM giftcards.cards WHERE id = $1";
    sqlx::query_scalar(sql).bind(card).fetch_one(pool).await.unwrap()
}

async fn take_back(pool: &PgPool, id: &str) -> String {
    let sql = "SELECT giftcards.take_sale_back($1, 'operator', 'a complaint', 'ola')";
    sqlx::query_scalar(sql).bind(id).fetch_one(pool).await.unwrap()
}

fn hold(key: &str, card: &str, at_most: i64) -> NewHold {
    NewHold {
        key: key.into(),
        card_id: card.into(),
        user_id: BOB.into(),
        order_id: None,
        currency: "PLN".into(),
        at_most,
        least_left: 0,
    }
}

fn dispute(id: &str, state: ReversalState) -> ChargeReversed {
    reversed(id, ReversalKind::Dispute, state, None)
}

#[tokio::test]
async fn the_money_of_a_deleted_buyer_goes_back_by_itself_and_once() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let waiting = shop.bought(ANN, 1, 3).await;
        let sent = shop.sent(ANN, 2).await;
        shop.deleted(ANN).await;
        shop.charges.loses_answers.store(true, Ordering::SeqCst);
        for _ in 0..2 {
            assert!(shop.returns_pass().await.is_err());
        }
        let (state, why) = shop.money(&waiting).await;
        assert!(state == "waiting" && why.is_some_and(|why| why.contains("lost")));
        shop.charges.loses_answers.store(false, Ordering::SeqCst);
        let (one, other) = tokio::join!(shop.returns_pass(), shop.returns_pass());
        one.and(other).unwrap();
        assert_eq!(shop.charges.asked(), [("sale-1".to_owned(), 5_000)]);
        assert_eq!(shop.money(&waiting).await, ("waiting".to_owned(), None));

        // The event makes the job ask before its time.
        shop.charges.becomes(RefundState::Made);
        shop.money_told(&reversed(
            &waiting,
            ReversalKind::Refund,
            ReversalState::Made,
            Some("sale-1"),
        ))
        .await;
        shop.svc.give_money_back().await.unwrap();
        assert_eq!(shop.money(&waiting).await.0, "made");
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.charges.asked().len(), 1);
        let card = shop.card_of(&waiting).await;
        assert_eq!((blocked(&pool, &card).await, balance(&pool, &card).await), (true, 0));
        let works_on = shop.card_of(&sent).await;
        assert_eq!(
            (blocked(&pool, &works_on).await, balance(&pool, &works_on).await),
            (false, 5_000)
        );
    })
    .await;
}

#[tokio::test]
async fn a_payment_after_the_deletion_goes_back_too() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.buy(ANN, 1, &for_eva(&pool, 0).await).await.unwrap().id;
        shop.deleted(ANN).await;
        shop.returns_pass().await.unwrap();
        assert!(shop.charges.asked().is_empty());
        shop.paid(&id).await;
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.charges.asked().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_sale_is_taken_back_until_its_card_is_used_and_then_no_code_opens_it() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let unpaid = shop.buy(ANN, 9, &for_eva(&pool, 0).await).await.unwrap().id;
        assert_eq!(take_back(&pool, &unpaid).await, "no such sale");
        let waiting = shop.bought(ANN, 1, 3).await;
        assert_eq!(take_back(&pool, &waiting).await, "done");
        assert_eq!(take_back(&pool, &waiting).await, "already");
        shop.due(&waiting).await;
        shop.svc.send_due().await.unwrap();
        assert!(
            mails(&pool).await.is_empty(),
            "a card that was taken back is never sent"
        );
        assert_eq!(shop.one(ANN, &waiting).await.unwrap().state, PurchaseState::TakenBack);

        let used = shop.sent(ANN, 2).await;
        let card = shop.card_of(&used).await;
        add(&pool, BOB, code_in(&mails(&pool).await[0])).await.unwrap();
        let _ = shop.svc.hold(hold("a", &card, 1_000)).await.unwrap();
        assert_eq!(take_back(&pool, &used).await, "used");
        let _ = shop.svc.spend("a".into()).await.unwrap();
        let _ = shop.svc.give_back("a".into(), "r".into(), 1_000).await.unwrap();
        assert_eq!(take_back(&pool, &used).await, "used", "its order can still be refunded");
        assert_eq!(balance(&pool, &card).await, 5_000);

        for n in 3..8 {
            let id = shop.sent(ANN, n).await;
            let code = code_in(mails(&pool).await.last().unwrap()).to_owned();
            let (added, taken) = tokio::join!(add(&pool, BOB, &code), take_back(&pool, &id));
            assert_eq!(taken, "done");
            if added.is_err() {
                assert_eq!(word(added), NO_SUCH_CODE);
            }
            assert_eq!(balance(&pool, &shop.card_of(&id).await).await, 0);
        }
    })
    .await;
}

#[tokio::test]
async fn a_dispute_blocks_the_card_before_and_after_spending() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.sent(ANN, 1).await;
        let card = shop.card_of(&id).await;
        let code = code_in(&mails(&pool).await[0]).to_owned();
        add(&pool, BOB, &code).await.unwrap();
        let _ = shop.svc.hold(hold("before", &card, 3_000)).await.unwrap();
        for _ in 0..2 {
            shop.money_told(&dispute(&id, ReversalState::Opened)).await;
        }
        assert_eq!(
            shop.svc.hold(hold("after", &card, 1_000)).await.unwrap(),
            HoldAnswer::CardBlocked
        );
        let _ = shop.svc.spend("before".into()).await.unwrap();
        assert_eq!(balance(&pool, &card).await, 2_000, "what was spent stays spent");

        // The operator unblocks it after a dispute that was won; only a new change blocks it again.
        shop.money_told(&dispute(&id, ReversalState::Won)).await;
        sqlx::query("UPDATE giftcards.cards SET blocked_at = NULL")
            .execute(&pool)
            .await
            .unwrap();
        shop.money_told(&dispute(&id, ReversalState::Won)).await;
        assert!(!blocked(&pool, &card).await);
        shop.money_told(&dispute(&id, ReversalState::Lost)).await;
        assert!(blocked(&pool, &card).await);

        // Told before the payment itself.
        let early = shop.buy(ANN, 2, &for_eva(&pool, 0).await).await.unwrap().id;
        shop.money_told(&dispute(&early, ReversalState::Opened)).await;
        shop.paid(&early).await;
        shop.due(&early).await;
        shop.svc.send_due().await.unwrap();
        assert_eq!(mails(&pool).await.len(), 1);
        assert!(blocked(&pool, &shop.card_of(&early).await).await);
    })
    .await;
}

/// Money the buyer has back through the bank is not given back again.
#[tokio::test]
async fn a_return_waits_for_the_bank_and_ends_as_the_dispute_does() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let taken = async |shop: &Shop, n: u8| {
            shop.charges.disputed(DisputeState::Opened);
            let id = shop.bought(ANN, n, 3).await;
            assert_eq!(take_back(&pool, &id).await, "done");
            shop.returns_pass().await.unwrap();
            assert_eq!(shop.money(&id).await.0, "waiting");
            id
        };
        let lost = taken(&shop, 1).await;
        shop.charges.disputed(DisputeState::Lost);
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.money(&lost).await.0, "made");
        assert!(shop.charges.asked().is_empty());

        let won = taken(&shop, 2).await;
        shop.charges.disputed(DisputeState::Won);
        shop.money_told(&dispute(&won, ReversalState::Won)).await;
        shop.svc.give_money_back().await.unwrap();
        assert_eq!(shop.charges.asked().len(), 1);
    })
    .await;
}

#[tokio::test]
async fn a_dispute_lost_and_won_after_the_sale_was_taken_back_gives_the_price_back() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.bought(ANN, 1, 3).await;
        shop.charges.disputed(DisputeState::Lost);
        assert_eq!(take_back(&pool, &id).await, "done");
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.money(&id).await, ("made".to_owned(), None));
        assert!(shop.charges.asked().is_empty());

        shop.charges.disputed(DisputeState::Won);
        shop.money_told(&dispute(&id, ReversalState::Won)).await;
        shop.svc.give_money_back().await.unwrap();
        assert_eq!(shop.money(&id).await.0, "waiting");
        shop.charges.becomes(RefundState::Made);
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.money(&id).await.0, "made");
        assert_eq!(shop.charges.asked(), [("sale-1".to_owned(), 5_000)]);

        // A refund that failed is no debt once the bank gave the price back.
        shop.charges.becomes(RefundState::Failed);
        shop.charges.disputed(DisputeState::Lost);
        shop.money_told(&dispute(&id, ReversalState::Lost)).await;
        shop.svc.give_money_back().await.unwrap();
        assert_eq!(shop.money(&id).await, ("made".to_owned(), None));
    })
    .await;
}

/// The part that went back another way comes again after the rest was given back.
#[tokio::test]
async fn a_part_that_comes_again_is_given_back_too() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        for by_the_bank in [false, true] {
            shop.charges.refunds.lock().unwrap().clear();
            let id = shop.bought(ANN, 1 + u8::from(by_the_bank), 3).await;
            match by_the_bank {
                true => shop.charges.disputed_of(1_000, DisputeState::Lost),
                false => shop.charges.outside(RefundState::Made, 1_000),
            }
            assert_eq!(take_back(&pool, &id).await, "done");
            shop.returns_pass().await.unwrap();
            shop.charges.becomes(RefundState::Made);
            shop.returns_pass().await.unwrap();
            assert_eq!(shop.money(&id).await.0, "made");

            let (kind, state) = match by_the_bank {
                true => {
                    shop.charges.disputed_of(1_000, DisputeState::Won);
                    (ReversalKind::Dispute, ReversalState::Won)
                }
                false => {
                    shop.charges.refunds.lock().unwrap()[0].state = RefundState::Failed;
                    (ReversalKind::Refund, ReversalState::Failed)
                }
            };
            shop.money_told(&reversed(&id, kind, state, None)).await;
            shop.svc.give_money_back().await.unwrap();
            assert_eq!(shop.money(&id).await.0, "waiting");
            let mut asked = shop.charges.asked();
            asked.retain(|(key, _)| !key.is_empty());
            assert_eq!(asked, [("sale-1".to_owned(), 4_000), ("sale-2".to_owned(), 1_000)]);
            shop.charges.becomes(RefundState::Made);
            shop.returns_pass().await.unwrap();
            assert_eq!(shop.money(&id).await.0, "made");
        }
    })
    .await;
}

/// The return is not made before the part somebody else gives back is.
#[tokio::test]
async fn a_part_on_its_way_elsewhere_is_waited_for() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.bought(ANN, 1, 3).await;
        shop.charges.outside(RefundState::Waiting, 1_000);
        assert_eq!(take_back(&pool, &id).await, "done");
        shop.returns_pass().await.unwrap();
        shop.charges.becomes(RefundState::Made);
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.money(&id).await.0, "waiting");
        shop.charges.refunds.lock().unwrap()[0].state = RefundState::Made;
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.money(&id).await.0, "made");
        assert_eq!(shop.charges.asked().len(), 2);
    })
    .await;
}

#[tokio::test]
async fn only_what_did_not_go_back_at_the_provider_is_given_back() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.bought(ANN, 1, 3).await;
        shop.charges.outside(RefundState::Made, 1_000);
        shop.money_told(&reversed(&id, ReversalKind::Refund, ReversalState::Made, None))
            .await;
        assert!(blocked(&pool, &shop.card_of(&id).await).await);
        assert_eq!(take_back(&pool, &id).await, "done");
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.charges.asked()[1], ("sale-1".to_owned(), 4_000));
    })
    .await;
}

/// The answer of a question that was asked before an event is older than the event.
#[tokio::test]
async fn an_answer_an_event_overtook_is_not_kept() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        let id = shop.bought(ANN, 1, 3).await;
        assert_eq!(take_back(&pool, &id).await, "done");
        let claimed = sqlx::query_as(CLAIM_SQL).bind(LEASE_SECS).fetch_one(&pool).await;
        let due: Due = claimed.unwrap();
        shop.money_told(&reversed(
            &id,
            ReversalKind::Refund,
            ReversalState::Failed,
            Some("sale-1"),
        ))
        .await;
        shop.svc.settle(&due, Stands::Made).await.unwrap();
        assert_eq!(shop.money(&id).await.0, "waiting");
        shop.svc.give_money_back().await.unwrap();
        assert_eq!(shop.charges.asked().len(), 1, "it is asked again at once");
    })
    .await;
}
