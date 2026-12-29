use controlplane::DataTable;
use paymentsapi::RefundState;
use paymentsevents::{ReversalKind, ReversalState};

use super::*;
use crate::fake_charges::reversed;
use crate::fake_pages::shop;
use crate::test_support::{admin, coded, on_own_database, open, panel, submit, ANN};

async fn rows(a: &GiftcardsAdmin, id: &str, card: Option<&str>) -> Vec<Row> {
    match panel(a, id, card, None).await.primitive {
        Primitive::DataTable(DataTable { rows, .. }) => rows,
        _ => Vec::new(),
    }
}

#[tokio::test]
async fn a_refund_that_fails_is_shown_and_tried_again_once() {
    on_own_database(async |pool| {
        let (shop, a) = (shop(&pool).await, admin(&pool));
        let id = shop.bought(ANN, 1, 3).await;
        let card = shop.card_of(&id).await;
        assert_eq!(rows(&a, SALE, Some(&card)).await[0].actions, [TAKE_BACK]);
        let taking = submit(TAKE_BACK, Some(&id), 0, "", &[]);
        open(&a, TAKE_BACK, Some(&id)).await;
        let (one, other) = tokio::join!(a.invoke(taking.clone()), a.invoke(taking));
        let made = [one.unwrap(), other.unwrap()];
        assert_eq!(
            made.iter().filter(|o| matches!(o, InvokeOutcome::Ok { .. })).count(),
            1,
            "{made:?}"
        );
        assert_eq!(rows(&a, SALE, Some(&card)).await[0].actions, [""; 0]);

        shop.returns_pass().await.unwrap();
        assert_eq!(rows(&a, RETURNS, None).await[0].actions, [""; 0], "it is on its way");
        // It fails after it was made.
        for state in [RefundState::Made, RefundState::Failed] {
            shop.charges.becomes(state);
            shop.money_told(&reversed(
                &id,
                ReversalKind::Refund,
                ReversalState::Made,
                Some("sale-1"),
            ))
            .await;
            shop.svc.give_money_back().await.unwrap();
        }
        let failed = &rows(&a, RETURNS, None).await[0];
        assert_eq!(
            (failed.item.as_deref(), failed.actions.as_slice()),
            (Some(id.as_str()), &[REPEAT.to_owned()][..])
        );
        shop.returns_pass().await.unwrap();
        assert_eq!(shop.charges.asked().len(), 1, "it is not tried again by itself");

        let seen = open(&a, REPEAT, Some(&id)).await.revision.unwrap();
        let again = submit(REPEAT, Some(&id), seen, "", &[]);
        let (one, other) = tokio::join!(a.invoke(again.clone()), a.invoke(again));
        let made = [one.unwrap(), other.unwrap()];
        assert_eq!(
            made.iter().filter(|o| matches!(o, InvokeOutcome::Ok { .. })).count(),
            1,
            "{made:?}"
        );
        shop.returns_pass().await.unwrap();
        shop.charges.becomes(RefundState::Made);
        shop.returns_pass().await.unwrap();
        let keys: Vec<String> = shop.charges.asked().into_iter().map(|(key, _)| key).collect();
        assert_eq!(keys, ["sale-1", "sale-2"]);
        assert!(rows(&a, RETURNS, None).await.is_empty());
    })
    .await;
}

#[tokio::test]
async fn the_sale_of_a_card_shows_a_dispute_and_what_was_used() {
    on_own_database(async |pool| {
        let (shop, a) = (shop(&pool).await, admin(&pool));
        let id = shop.sent(ANN, 1).await;
        let card = shop.card_of(&id).await;
        assert!(crate::test_support::movement(&pool, &card, "order", -3_000, None).await);
        shop.money_told(&reversed(&id, ReversalKind::Dispute, ReversalState::Lost, None))
            .await;
        let sale = &rows(&a, SALE, Some(&card)).await[0];
        assert_eq!(
            (sale.cells[4].value.as_str(), sale.cells[5].value.as_str()),
            ("30.00 PLN", "dispute lost")
        );
        assert_eq!(sale.actions, [""; 0]);
        let refused = a.invoke(submit(TAKE_BACK, Some(&id), 0, "", &[])).await.unwrap_err();
        assert_eq!(refused.status, Status::Conflict);

        let (issued, _) = coded(&pool, "1", 100).await;
        assert!(rows(&a, SALE, Some(&issued)).await.is_empty());
    })
    .await;
}
