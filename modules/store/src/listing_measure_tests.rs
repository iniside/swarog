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

/// Order lines in the whole history.
const HISTORY: usize = 300_000;
/// Set to measure with every line of the history still committed, as when the ERP reflects no order.
const ALL_COMMITTED_ENV: &str = "STORE_MEASURE_ALL_COMMITTED";

/// One live reservation for every product of the source.
const RESERVE_SQL: &str = "INSERT INTO store.reservations (hold_id, product_id, quantity, expires_at) \
     SELECT $1 || id, id, 1, now() + interval '1 hour' FROM store.products WHERE source = $1";

/// Stock above what is committed, and `$2` order lines per product, the last `$3` of them committed.
const SELL_SQL: [&str; 3] = [
    "INSERT INTO store.stock_levels (product_id, level, source_rev) \
     SELECT id, $3 + 1 + abs(hashtext(id)) % 5 + 0 * $2, 1 FROM store.products WHERE source = $1",
    "INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
     SELECT $1 || n, $1, n::text, $1, 'paid', 'PLN', 0, now() FROM generate_series(1, $2 + 0 * $3) n",
    "INSERT INTO store.order_lines \
            (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price, committed) \
     SELECT $1 || n, row_number() OVER (PARTITION BY n ORDER BY p.id), p.id, p.kind, p.external_ref, p.title, 1, 0, \
            n > $2 - $3 \
       FROM store.products p CROSS JOIN generate_series(1, $2) n WHERE p.source = $1",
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

#[derive(Clone, Default)]
struct Asked {
    what: &'static str,
    filter: Option<FamilyFilter>,
    sort: Option<FamilySort>,
    query: Option<&'static str>,
    facets: bool,
    /// Nothing is found and a word is suggested.
    misspelled: bool,
}

/// The median and the longest of the rounds, each the service's answer and its JSON.
async fn timed(svc: &Service, asked: &Asked) -> [Duration; 2] {
    let mut took = Vec::new();
    for _ in 0..ROUNDS {
        let start = Instant::now();
        let page = svc
            .list_families(
                String::new(),
                100,
                asked.filter.clone(),
                asked.sort,
                asked.query.map(Into::into),
                Some(asked.facets),
            )
            .await
            .unwrap();
        let bytes = serde_json::to_vec(&page).unwrap().len();
        took.push(start.elapsed());
        assert!(bytes > 0);
        assert_eq!(page.items.len(), if asked.misspelled { 0 } else { 100 });
        assert_eq!(page.suggestion.is_some(), asked.misspelled);
    }
    took.sort();
    [took[ROUNDS / 2], took[ROUNDS - 1]]
}

async fn measure(
    what: &str,
    source: &str,
    decls: Vec<ProductDecl>,
    [word, misspelled]: [&'static str; 2],
    limit: Duration,
) {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    for batch in decls.chunks(MAX_FEED_BATCH) {
        svc.upsert_products(source.into(), batch.to_vec()).await.unwrap();
    }
    run_each(&pool, &[RESERVE_SQL], source).await;
    let lines = HISTORY.div_ceil(decls.len()) as i32;
    let all_committed = std::env::var_os(ALL_COMMITTED_ENV).is_some();
    let committed = if all_committed { lines } else { 2 };
    for sql in SELL_SQL {
        sqlx::query(sql)
            .bind(source)
            .bind(lines)
            .bind(committed)
            .execute(&pool)
            .await
            .unwrap();
    }
    println!("{what}: {lines} order lines per product, {committed} committed");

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
        stars_min: None,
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
            sqlx::raw_sql("ANALYZE store.products, store.offers, store.stock_levels, store.reservations, store.order_lines, store.family_members, store.families, store.product_details, store.categories").execute(&pool).await.unwrap();
        }
        let (asc, desc) = (Some(FamilySort::PriceAsc), Some(FamilySort::PriceDesc));
        let plain = Asked {
            what: "plain",
            ..Asked::default()
        };
        let searched = Asked {
            what: "query",
            query: Some(word),
            ..Asked::default()
        };
        let mut questions = vec![
            plain.clone(),
            Asked {
                what: "price order",
                sort: asc,
                ..Asked::default()
            },
            Asked {
                what: "filter and price order",
                filter: Some(filter.clone()),
                sort: desc,
                ..Asked::default()
            },
            Asked {
                what: "facets",
                facets: true,
                ..Asked::default()
            },
            searched.clone(),
            Asked {
                what: "query, filter, price order and facets",
                filter: Some(filter.clone()),
                sort: asc,
                facets: true,
                ..searched.clone()
            },
            Asked {
                what: "misspelled query and facets",
                query: Some(misspelled),
                facets: true,
                misspelled: true,
                ..Asked::default()
            },
        ];
        if !by_axis.axes[0].values.is_empty() {
            questions.push(Asked {
                what: "query, axis filter, price order and facets",
                filter: Some(by_axis.clone()),
                sort: asc,
                facets: true,
                ..searched
            });
        }
        for asked in questions {
            let [median, longest] = timed(&svc, &asked).await;
            println!(
                "{what}, analyzed {analyzed}, {}: median {median:?}, longest {longest:?}",
                asked.what
            );
            // Right after an import, before the tables are analyzed, the numbers are for information.
            if analyzed {
                slowest = slowest.max(median);
            }
        }
    }
    run_each(&pool, &CLEAN_SQL, source).await;
    if !all_committed {
        assert!(slowest <= limit, "{what}: {slowest:?} is over {limit:?}");
    }
}

fn words(pl: &str, en: &str) -> LocalText {
    LocalText {
        pl: Some(pl.into()),
        en: Some(en.into()),
    }
}

fn sold(mut d: ProductDecl, n: usize) -> ProductDecl {
    d.offer.price = 100 + (n as i64 * 7919) % 10_000;
    d.category = Some(Category {
        reference: "all".into(),
        name: words("Kategoria", "Category"),
    });
    d.texts.title = words(&format!("Produkt dębowy {n}"), &format!("Oak product {n}"));
    for axis in &mut d.axes {
        axis.axis_label = words("Rozmiar", "Size");
        axis.value_label = words(&format!("Długość {}", axis.value), &format!("Length {}", axis.value));
    }
    d
}

#[tokio::test]
#[ignore = "a measurement over a large catalogue, run by hand"]
async fn three_thousand_ordinary_products() {
    let decls = (0..3000).map(|n| sold(decl(&format!("p{n}"), 1), n)).collect();
    measure(
        "3,000 products",
        &unique("m"),
        decls,
        ["debowy produkt", "debwoy produkt"],
        Duration::from_millis(100),
    )
    .await;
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
    measure(
        "100 families of 90",
        &unique("m"),
        decls,
        ["dlugosc group", "dlgosc group"],
        Duration::from_millis(200),
    )
    .await;
}
