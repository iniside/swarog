use sqlx::PgPool;
use storeapi::PriceReduction;
use testdb::test_pool;

use super::tests::{price, Subject, Write};
use super::HISTORY_SWEEP_BATCH;
use crate::families_tests::in_group;
use crate::family_reads_tests::{retire_everything, walk};
use crate::media::tests::sweep;
use crate::rfc3339::is_rfc3339;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

/// The time `back` before the database clock.
async fn ago(pool: &PgPool, back: &str) -> String {
    sqlx::query_scalar("SELECT (now() - $1::text::interval)::text")
        .bind(back)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// What each read says of the product: `list_products`, `get_product`, `list_families`,
/// `get_family`; an outer `None` when the read does not show the product. No read shows it twice.
async fn reductions(svc: &Service, id: &str) -> [Option<Option<PriceReduction>>; 4] {
    let listed = svc.list_products(String::new(), 100).await.unwrap();
    assert_eq!(listed.next_cursor, "", "one page holds what the test sells");
    let cards = walk(svc, 100).await;
    let view = svc.get_family(id.into()).await.unwrap();
    let found = [
        listed
            .items
            .into_iter()
            .filter(|v| v.product.id == id)
            .map(|v| v.reduction)
            .collect::<Vec<_>>(),
        vec![svc.get_product(id.into()).await.unwrap().reduction],
        cards
            .into_iter()
            .flat_map(|c| c.variants)
            .filter(|v| v.product_id == id)
            .map(|v| v.reduction)
            .collect(),
        view.variants
            .into_iter()
            .filter(|v| v.product.product.id == id)
            .map(|v| v.product.reduction)
            .collect(),
    ];
    found.map(|mut shown| {
        assert!(shown.len() <= 1, "{id} is shown {} times", shown.len());
        shown.pop()
    })
}

fn lowest(shown: [Option<Option<PriceReduction>>; 4]) -> [Option<Option<i64>>; 4] {
    shown.map(|read| read.map(|reduction| reduction.map(|r| r.lowest_price)))
}

const PLAIN: [Option<Option<i64>>; 4] = [Some(None); 4];

#[tokio::test]
async fn each_read_shows_a_reduction_and_leaves_the_field_out_without_one() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("r");
    let mut call = vec![
        in_group("cut", "g", "s"),
        in_group("same", "g", "m"),
        decl("alone", 100),
    ];
    svc.upsert_products(source.clone(), call.clone()).await.unwrap();
    let cut = id_of(&pool, &source, "cut").await;
    let same = id_of(&pool, &source, "same").await;
    let alone = id_of(&pool, &source, "alone").await;
    for id in [&cut, &same, &alone] {
        assert_eq!(lowest(reductions(&svc, id).await), PLAIN);
    }

    call[0].offer.price = 80;
    call[2].offer.price = 60;
    svc.upsert_products(source, call).await.unwrap();
    for id in [&cut, &alone] {
        let shown = reductions(&svc, id).await;
        let first = shown[0].clone().unwrap().unwrap();
        assert_eq!(first.lowest_price, 100);
        assert!(is_rfc3339(&first.starts_at), "{first:?}");
        let stored: bool = sqlx::query_scalar(
            "SELECT starts_at = $2::text::timestamptz FROM store.price_claims WHERE product_id = $1",
        )
        .bind(id)
        .bind(&first.starts_at)
        .fetch_one(&pool)
        .await
        .unwrap();
        assert!(stored, "{first:?}");
        assert!(shown.iter().all(|read| *read == Some(Some(first.clone()))), "{shown:?}");
    }
    assert_eq!(lowest(reductions(&svc, &same).await), PLAIN);
    let plain = svc.get_product(same).await.unwrap();
    assert!(serde_json::to_value(plain).unwrap().get("reduction").is_none());
}

#[tokio::test]
async fn a_claim_shows_only_between_its_start_and_its_end() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let first = ago(&pool, "1200 hours").await;
    for (since, want) in [("719 hours", [Some(Some(100)); 4]), ("721 hours", PLAIN)] {
        let s = Subject::created(&pool, price(&first, 100)).await;
        s.write(price(&ago(&pool, since).await, 80)).await;
        assert!(s.claim().await.is_some(), "the claim is stored");
        assert_eq!(lowest(reductions(&svc, &s.id).await), want, "reduced {since} ago");
    }

    let opens = ago(&pool, "-1 hour").await;
    let s = Subject::created(&pool, price(&first, 100)).await;
    s.write(Write {
        from: Some(&opens),
        ..price(&ago(&pool, "1 hour").await, 80)
    })
    .await;
    assert!(s.claim().await.is_some(), "the claim is stored");
    assert_eq!(lowest(reductions(&svc, &s.id).await), [None, Some(None), None, None]);
}

#[tokio::test]
async fn a_claim_of_a_variant_off_sale_is_in_no_family_answer() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("r");
    let cut = |external_ref: &str, value| {
        let mut d = in_group(external_ref, "g", external_ref);
        d.offer.price = value;
        d
    };
    for value in [100, 80] {
        let call = vec![
            in_group("shown", "g", "s"),
            cut("inactive", value),
            cut("past", value),
            cut("retired", value),
        ];
        svc.upsert_products(source.clone(), call).await.unwrap();
    }
    let mut inactive = cut("inactive", 80);
    inactive.offer.active = false;
    let mut past = cut("past", 80);
    past.offer.available_until = Some("2000-01-01T00:00:00Z".into());
    svc.upsert_products(source.clone(), vec![inactive, past]).await.unwrap();
    svc.retire(source.clone(), "retired".into()).await.unwrap();

    for external_ref in ["inactive", "past", "retired"] {
        let id = id_of(&pool, &source, external_ref).await;
        let shown = lowest(reductions(&svc, &id).await);
        assert_eq!(shown, [None, Some(Some(100)), None, None], "{external_ref}");
        let view = svc.get_family(id).await.unwrap();
        assert_eq!(view.variants.len(), 1);
        assert!(!serde_json::to_string(&view).unwrap().contains("reduction"));
    }
    let cards = walk(&svc, 100).await;
    assert_eq!((cards.len(), cards[0].variants.len()), (1, 1));
    assert!(!serde_json::to_string(&cards).unwrap().contains("reduction"));
}

/// Sweeps until no period that ended before `end` is left; the shared test database may hold older ones.
async fn sweep_before(pool: &PgPool, end: &str) {
    for _ in 0..10_000 {
        sweep(pool).await;
        let left: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM store.price_history WHERE ended_at <= $1::text::timestamptz)",
        )
        .bind(end)
        .fetch_one(pool)
        .await
        .unwrap();
        if !left {
            return;
        }
    }
    panic!("periods that ended by {end} stay");
}

async fn prices(pool: &PgPool, id: &str) -> Vec<i64> {
    sqlx::query_scalar("SELECT price FROM store.price_history WHERE product_id = $1 ORDER BY began_at")
        .bind(id)
        .fetch_all(pool)
        .await
        .unwrap()
}

#[tokio::test]
async fn the_sweep_leaves_what_the_current_and_the_next_claim_need() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let created = ago(&pool, "500 days").await;
    let old = ago(&pool, "401 days").await;

    let s = Subject::created(&pool, price(&created, 100)).await;
    s.write(price(&ago(&pool, "450 days").await, 50)).await;
    s.write(price(&old, 95)).await;
    s.write(price(&ago(&pool, "399 days").await, 90)).await;
    s.write(price(&ago(&pool, "10 days").await, 80)).await;
    let claim = s.claim().await;
    assert_eq!(claim.as_ref().map(|c| c.0), Some(90));
    // Its only closed period, the one that proves the recorder saw it created, is past keeping.
    let steady = Subject::created(&pool, price(&created, 100)).await;
    steady.write(price(&old, 90)).await;

    sweep_before(&pool, &old).await;
    assert_eq!(prices(&pool, &s.id).await, [95, 90, 80]);
    assert_eq!(prices(&pool, &steady.id).await, [90]);
    assert_eq!(s.claim().await, claim);
    assert_eq!(lowest(reductions(&svc, &s.id).await), [Some(Some(90)); 4]);

    let now = ago(&pool, "0").await;
    s.write(price(&now, 60)).await;
    steady.write(price(&now, 60)).await;
    assert_eq!(lowest(reductions(&svc, &s.id).await), [Some(Some(80)); 4]);
    assert_eq!(lowest(reductions(&svc, &steady.id).await), [Some(Some(90)); 4]);
}

#[tokio::test]
async fn one_sweep_deletes_one_batch_of_periods() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    // Periods this old are first in the sweep's order, whatever else the database holds.
    sweep_before(&pool, "1500-01-01T00:00:00Z").await;
    let s = Subject::created(&pool, price(&ago(&pool, "0").await, 100)).await;
    sqlx::query(
        "INSERT INTO store.price_history \
                (product_id, began_at, ended_at, price, price_source, currency, on_sale, at_creation) \
         SELECT $1, t, t + interval '1 hour', 100, 'fiat', 'PLN', true, false \
           FROM generate_series(0, $2::bigint) n, \
                LATERAL (SELECT timestamptz '1000-01-01T00:00:00Z' + n * interval '1 hour' AS t) b",
    )
    .bind(&s.id)
    .bind(HISTORY_SWEEP_BATCH)
    .execute(&pool)
    .await
    .unwrap();
    for left in [2, 1] {
        sweep(&pool).await;
        assert_eq!(s.rows().await, left, "the open period stays");
    }
}
