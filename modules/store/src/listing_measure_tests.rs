//! The time of a whole listing request over a large catalogue, run by hand:
//! `cargo run -p verifyctl -- test -- --release -p store listing_measure -- --ignored --nocapture --test-threads=1`.

use std::time::{Duration, Instant};

use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::in_group;
use crate::family_reads_tests::retire_everything;
use crate::tests::{decl, service, unique, DB_LOCK};
use crate::Service;

const ROUNDS: usize = 15;

/// Stock for every product of the source, with one live reservation and two committed order lines.
const SELL_SQL: [&str; 4] = [
    "INSERT INTO store.stock_levels (product_id, level, source_rev) \
     SELECT id, 3 + abs(hashtext(id)) % 5, 1 FROM store.products WHERE source = $1",
    "INSERT INTO store.reservations (hold_id, product_id, quantity, expires_at) \
     SELECT $1 || id, id, 1, now() + interval '1 hour' FROM store.products WHERE source = $1",
    "INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
     SELECT $1 || n, $1, n::text, $1, 'paid', 'PLN', 0, now() FROM generate_series(0, 1) n",
    "INSERT INTO store.order_lines \
            (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price, committed) \
     SELECT $1 || n, row_number() OVER (PARTITION BY n ORDER BY p.id), p.id, p.kind, p.external_ref, p.title, 1, 0, true \
       FROM store.products p CROSS JOIN generate_series(0, 1) n WHERE p.source = $1",
];

const CLEAN_SQL: [&str; 12] = [
    "DELETE FROM store.order_lines WHERE order_id IN (SELECT id FROM store.orders WHERE source = $1)",
    "DELETE FROM store.orders WHERE source = $1",
    "DELETE FROM store.reservations USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.stock_levels USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.price_claims USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.price_history USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.product_details USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.family_members USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.offers USING store.products p WHERE p.id = product_id AND p.source = $1",
    "DELETE FROM store.products WHERE source = $1",
    "DELETE FROM store.families WHERE source = $1",
    "DELETE FROM store.categories WHERE source = $1",
];

async fn run_each(pool: &PgPool, statements: &[&'static str], source: &str) {
    for sql in statements {
        sqlx::query(*sql).bind(source).execute(pool).await.unwrap();
    }
}

/// The median and the longest of the rounds, each the service's answer and its JSON.
async fn timed(svc: &Service, filter: Option<FamilyFilter>, sort: Option<FamilySort>, cards: usize) -> [Duration; 2] {
    let mut took = Vec::new();
    for _ in 0..ROUNDS {
        let start = Instant::now();
        let page = svc
            .list_families(String::new(), 100, filter.clone(), sort)
            .await
            .unwrap();
        let bytes = serde_json::to_vec(&page).unwrap().len();
        took.push(start.elapsed());
        assert!(bytes > 0);
        assert_eq!(page.items.len(), cards);
    }
    took.sort();
    [took[ROUNDS / 2], took[ROUNDS - 1]]
}

async fn measure(what: &str, source: &str, decls: Vec<ProductDecl>, limit: Duration) {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    for batch in decls.chunks(MAX_FEED_BATCH) {
        svc.upsert_products(source.into(), batch.to_vec()).await.unwrap();
    }
    run_each(&pool, &SELL_SQL, source).await;

    let filter = FamilyFilter {
        categories: vec![CategoryKey {
            source: source.into(),
            reference: "all".into(),
        }],
        currency: Some("PLN".into()),
        price_min: Some(1),
        price_max: Some(MAX_PRICE),
        in_stock: true,
        axes: Vec::new(),
    };
    let mut by_axis = filter.clone();
    by_axis.axes.push(AxisFilter {
        axis: "size".into(),
        values: decls
            .iter()
            .flat_map(|d| &d.axes)
            .take(MAX_FILTER_VALUES - 1)
            .map(|a| a.value.clone())
            .collect(),
    });
    let mut slowest = Duration::ZERO;
    for analyzed in [false, true] {
        if analyzed {
            sqlx::raw_sql("ANALYZE store.products, store.offers, store.stock_levels, store.reservations, store.order_lines, store.family_members, store.families, store.product_details").execute(&pool).await.unwrap();
        }
        let mut asked = vec![
            ("plain", None, None),
            ("price order", None, Some(FamilySort::PriceAsc)),
            (
                "filter and price order",
                Some(filter.clone()),
                Some(FamilySort::PriceDesc),
            ),
        ];
        if !by_axis.axes[0].values.is_empty() {
            asked.push((
                "axis filter and price order",
                Some(by_axis.clone()),
                Some(FamilySort::PriceAsc),
            ));
        }
        for (question, filter, sort) in asked {
            let [median, longest] = timed(&svc, filter, sort, 100).await;
            println!("{what}, analyzed {analyzed}, {question}: median {median:?}, longest {longest:?}");
            // Right after an import, before the tables are analyzed, the numbers are for information.
            if analyzed {
                slowest = slowest.max(median);
            }
        }
    }
    run_each(&pool, &CLEAN_SQL, source).await;
    assert!(slowest <= limit, "{what}: {slowest:?} is over {limit:?}");
}

fn sold(mut d: ProductDecl, n: usize) -> ProductDecl {
    d.offer.price = 100 + (n as i64 * 7919) % 10_000;
    d.category = Some(Category {
        reference: "all".into(),
        name: LocalText::default(),
    });
    d
}

#[tokio::test]
#[ignore = "a measurement over a large catalogue, run by hand"]
async fn three_thousand_ordinary_products() {
    let decls = (0..3000).map(|n| sold(decl(&format!("p{n}"), 1), n)).collect();
    measure("3,000 products", &unique("m"), decls, Duration::from_millis(100)).await;
}

#[tokio::test]
#[ignore = "a measurement over a large catalogue, run by hand"]
async fn a_hundred_families_of_ninety_variants() {
    let decls = (0..9000)
        .map(|n| {
            sold(
                in_group(&format!("v{n}"), &format!("g{}", n / 90), &format!("s{}", n % 90)),
                n,
            )
        })
        .collect();
    measure("100 families of 90", &unique("m"), decls, Duration::from_millis(200)).await;
}
