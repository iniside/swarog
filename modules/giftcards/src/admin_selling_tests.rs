use giftcardsapi::Sales as _;

use super::*;
use crate::fake_pages::shop;
use crate::test_support::{admin, on_own_database, open, panel, run, submit, wrong, ANN};

fn sell(revision: u64, amounts: &str, smallest: &str, largest: &str) -> InvokeCall {
    let input = [
        (FIELD_ENABLED, "true"),
        (FIELD_AMOUNTS, amounts),
        (FIELD_SMALLEST, smallest),
        (FIELD_LARGEST, largest),
    ];
    let input = input.map(|(key, value)| (key, value.to_owned()));
    submit(CHANGE_SELLING, None, revision, "", &input)
}

#[tokio::test]
async fn an_operator_sets_what_is_sold_above_the_smallest_charge() {
    on_own_database(async |pool| {
        let shop = shop(&pool).await;
        run(&pool, "DELETE FROM giftcards.settings WHERE name = $1", "selling").await;
        assert_eq!(shop.svc.selling().await.unwrap().offer, None);
        let a = admin(&pool);
        assert_eq!(open(&a, CHANGE_SELLING, None).await.revision, Some(0));
        for (field, call) in [
            (FIELD_AMOUNTS, sell(0, "2", "", "")),
            (FIELD_AMOUNTS, sell(0, "50, many", "", "")),
            (FIELD_AMOUNTS, sell(0, "", "", "")),
            (FIELD_SMALLEST, sell(0, "50", "2.00", "100")),
            (FIELD_LARGEST, sell(0, "50", "10", "")),
            (FIELD_LARGEST, sell(0, "50", "10", "9")),
            (FIELD_LARGEST, sell(0, "50", "10", "10000.01")),
        ] {
            assert_eq!(wrong(a.invoke(call).await.unwrap()).0, field);
        }
        let (one, other) = tokio::join!(
            a.invoke(sell(0, "100, 50, 50", "2.01", "300")),
            a.invoke(sell(0, "100, 50, 50", "2.01", "300"))
        );
        let conflicts = [one.unwrap(), other.unwrap()]
            .into_iter()
            .filter(|o| *o == InvokeOutcome::Conflict { current_revision: 1 });
        assert_eq!(conflicts.count(), 1);
        let offer = shop.svc.selling().await.unwrap().offer.unwrap();
        assert_eq!(offer.amounts, [5_000, 10_000]);
        assert_eq!((offer.smallest, offer.largest), (Some(201), Some(30_000)));
        let form = open(&a, CHANGE_SELLING, None).await;
        assert_eq!(form.fields[1].default.as_deref(), Some("50.00, 100.00"));

        assert_eq!(panel(&a, SELLING, None, None).await.banner, None);
        shop.bought(ANN, 1, 3).await;
        shop.deleted(ANN).await;
        assert!(panel(&a, SELLING, None, None).await.banner.is_some());
    })
    .await;
}
