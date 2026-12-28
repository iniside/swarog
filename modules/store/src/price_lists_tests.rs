use std::time::Duration;

use opsapi::Status;
use sqlx::{PgExecutor, PgPool};
use storeapi::{PriceListDecl, PriceRowDecl, PriceRunAnswer, MAX_FEED_BATCH, MAX_PRICE, SOURCE_OWN};
use testdb::test_pool;

use crate::tests::{decl, service, unique, DB_LOCK};
use crate::Service;

type Row = (String, String, i64, i64);

fn row(external_ref: &str, least_quantity: i64, price: i64) -> PriceRowDecl {
    PriceRowDecl {
        external_ref: external_ref.into(),
        least_quantity,
        price,
    }
}

fn list(reference: &str, rows: Vec<PriceRowDecl>) -> PriceListDecl {
    PriceListDecl {
        reference: reference.into(),
        name: format!("List {reference}"),
        currency: "PLN".into(),
        rows,
    }
}

fn got(reference: &str, external_ref: &str, least_quantity: i64, price: i64) -> Row {
    (reference.into(), external_ref.into(), least_quantity, price)
}

/// A new feeder source with these products.
async fn source_with(svc: &Service, products: &[&str]) -> String {
    let source = unique("pl-");
    let decls = products.iter().map(|r| decl(r, 100)).collect();
    svc.upsert_products(source.clone(), decls).await.unwrap();
    source
}

async fn put(svc: &Service, source: &str, run: i64, lists: Vec<PriceListDecl>) -> PriceRunAnswer {
    svc.put_price_lists(source.into(), run, lists).await.unwrap()
}

async fn finish(svc: &Service, source: &str, run: i64) -> PriceRunAnswer {
    svc.finish_price_run(source.into(), run).await.unwrap()
}

/// The rows that count now.
async fn rows(db: impl PgExecutor<'_>, source: &str) -> Vec<Row> {
    sqlx::query_as(
        "SELECT r.list_reference, p.external_ref, r.least_quantity, r.price \
           FROM store.price_feeds f \
           JOIN store.price_list_rows r ON r.source = f.source AND r.run = f.finished_run \
           JOIN store.products p ON p.id = r.product_id \
          WHERE f.source = $1 ORDER BY 1, 2, 3",
    )
    .bind(source)
    .fetch_all(db)
    .await
    .unwrap()
}

/// Reference, name and currency of the lists that count now.
async fn lists(pool: &PgPool, source: &str) -> Vec<(String, String, String)> {
    sqlx::query_as(
        "SELECT l.reference, l.name, l.currency FROM store.price_feeds f \
           JOIN store.price_lists l ON l.source = f.source AND l.run = f.finished_run \
          WHERE f.source = $1 ORDER BY 1",
    )
    .bind(source)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The runs the store holds anything of.
async fn kept_runs(pool: &PgPool, source: &str) -> Vec<i64> {
    sqlx::query_scalar(
        "SELECT run FROM store.price_lists WHERE source = $1 \
         UNION SELECT run FROM store.price_list_rows WHERE source = $1 ORDER BY 1",
    )
    .bind(source)
    .fetch_all(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_run_in_several_batches_counts_when_it_is_finished() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a", "b"]).await;

    let first = vec![list("x", vec![row("a", 1, 90)]), list("empty", Vec::new())];
    assert_eq!(put(&svc, &source, 1, first.clone()).await, PriceRunAnswer::Accepted);
    assert_eq!(put(&svc, &source, 1, first).await, PriceRunAnswer::Accepted, "a replay");
    let renamed = PriceListDecl {
        name: "Restaurants".into(),
        ..list("x", vec![row("a", 10, 80), row("b", 1, 70)])
    };
    assert_eq!(put(&svc, &source, 1, vec![renamed]).await, PriceRunAnswer::Accepted);
    assert!(rows(&pool, &source).await.is_empty());
    assert!(lists(&pool, &source).await.is_empty());

    assert_eq!(finish(&svc, &source, 1).await, PriceRunAnswer::Accepted);
    let whole = [got("x", "a", 1, 90), got("x", "a", 10, 80), got("x", "b", 1, 70)];
    assert_eq!(rows(&pool, &source).await, whole);
    assert_eq!(
        lists(&pool, &source).await,
        [
            ("empty".into(), "List empty".into(), "PLN".into()),
            ("x".into(), "Restaurants".into(), "PLN".into())
        ]
    );

    assert_eq!(finish(&svc, &source, 1).await, PriceRunAnswer::Accepted, "a replay");
    let late = vec![list("x", vec![row("a", 1, 1)])];
    assert_eq!(put(&svc, &source, 1, late).await, PriceRunAnswer::Closed);
    assert_eq!(rows(&pool, &source).await, whole);
}

#[tokio::test]
async fn a_run_that_breaks_off_changes_nothing_and_leaves_nothing_behind() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let _ = put(&svc, &source, 1, vec![list("x", vec![row("a", 1, 90)])]).await;
    let _ = finish(&svc, &source, 1).await;

    let _ = put(&svc, &source, 2, vec![list("broken", vec![row("a", 1, 50)])]).await;
    assert_eq!(rows(&pool, &source).await, [got("x", "a", 1, 90)]);
    let _ = put(&svc, &source, 3, vec![list("x", vec![row("a", 1, 85)])]).await;
    assert_eq!(
        kept_runs(&pool, &source).await,
        [1, 3],
        "the broken run is deleted, the one that counts stays"
    );
    assert_eq!(rows(&pool, &source).await, [got("x", "a", 1, 90)]);

    assert_eq!(finish(&svc, &source, 2).await, PriceRunAnswer::Closed);
    assert_eq!(finish(&svc, &source, 3).await, PriceRunAnswer::Accepted);
    assert_eq!(rows(&pool, &source).await, [got("x", "a", 1, 85)]);
    assert_eq!(kept_runs(&pool, &source).await, [3]);
}

#[tokio::test]
async fn an_older_run_never_replaces_a_newer_one() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let old = || vec![list("old", vec![row("a", 1, 10)])];
    let _ = put(&svc, &source, 5, old()).await;
    let _ = put(&svc, &source, 6, vec![list("new", vec![row("a", 1, 60)])]).await;
    assert_eq!(put(&svc, &source, 5, old()).await, PriceRunAnswer::Closed);
    assert_eq!(finish(&svc, &source, 5).await, PriceRunAnswer::Closed);
    assert!(rows(&pool, &source).await.is_empty());

    let _ = finish(&svc, &source, 6).await;
    assert_eq!(put(&svc, &source, 5, old()).await, PriceRunAnswer::Closed);
    assert_eq!(finish(&svc, &source, 5).await, PriceRunAnswer::Closed);
    assert_eq!(rows(&pool, &source).await, [got("new", "a", 1, 60)]);
    assert_eq!(kept_runs(&pool, &source).await, [6]);

    let _ = put(&svc, &source, 7, vec![list("open", Vec::new())]).await;
    assert_eq!(
        finish(&svc, &source, 6).await,
        PriceRunAnswer::Accepted,
        "a late replay"
    );
    assert_eq!(kept_runs(&pool, &source).await, [6, 7], "the open run goes on");
}

#[tokio::test]
async fn a_batch_that_waited_for_a_newer_run_is_closed() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let _ = put(&svc, &source, 1, vec![list("x", vec![row("a", 1, 90)])]).await;

    let mut tx = pool.begin().await.unwrap();
    let said: String = sqlx::query_scalar(super::FINISH_SQL)
        .bind(&source)
        .bind(2_i64)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(said, "accepted");
    let late = tokio::spawn({
        let (svc, source) = (svc.clone(), source.clone());
        async move { put(&svc, &source, 1, vec![list("x", vec![row("a", 10, 80)])]).await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!late.is_finished(), "the late batch waits for the source's row");
    tx.commit().await.unwrap();
    assert_eq!(late.await.unwrap(), PriceRunAnswer::Closed);
    assert!(kept_runs(&pool, &source).await.is_empty());
}

#[tokio::test]
async fn a_finished_run_takes_away_the_lists_it_does_not_name() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let other = source_with(&svc, &["a"]).await;
    let both = vec![list("x", vec![row("a", 1, 90)]), list("y", vec![row("a", 1, 80)])];
    for s in [&source, &other] {
        let _ = put(&svc, s, 1, both.clone()).await;
        let _ = finish(&svc, s, 1).await;
    }

    let _ = put(&svc, &source, 2, vec![list("y", vec![row("a", 1, 75)])]).await;
    let _ = finish(&svc, &source, 2).await;
    assert_eq!(rows(&pool, &source).await, [got("y", "a", 1, 75)]);
    assert_eq!(lists(&pool, &source).await.len(), 1);

    assert_eq!(finish(&svc, &source, 3).await, PriceRunAnswer::Accepted);
    assert!(lists(&pool, &source).await.is_empty(), "a run may name no list");
    assert_eq!(rows(&pool, &other).await.len(), 2, "another source keeps its lists");
}

#[tokio::test]
async fn a_row_for_an_unknown_product_comes_with_a_later_run() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let stranger = source_with(&svc, &["new"]).await;
    let fed = || vec![list("x", vec![row("new", 1, 70), row("a", 1, 90)])];
    assert_eq!(put(&svc, &source, 1, fed()).await, PriceRunAnswer::Accepted);
    let _ = finish(&svc, &source, 1).await;
    assert_eq!(
        rows(&pool, &source).await,
        [got("x", "a", 1, 90)],
        "the product {stranger:?} calls \"new\" is another one"
    );

    svc.upsert_products(source.clone(), vec![decl("new", 100)])
        .await
        .unwrap();
    let _ = put(&svc, &source, 2, fed()).await;
    let _ = finish(&svc, &source, 2).await;
    assert_eq!(
        rows(&pool, &source).await,
        [got("x", "a", 1, 90), got("x", "new", 1, 70)]
    );
}

#[tokio::test]
async fn of_two_rows_of_one_product_and_quantity_the_lower_price_counts() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a", "b"]).await;
    let one_call = vec![list(
        "x",
        vec![row("a", 1, 90), row("a", 1, 80), row("a", 1, 85), row("b", 1, 50)],
    )];
    let _ = put(&svc, &source, 1, one_call).await;
    let next_call = vec![
        list("x", vec![row("a", 1, 82), row("b", 1, 40), row("b", 2, 60)]),
        list("y", vec![row("a", 1, 10)]),
    ];
    let _ = put(&svc, &source, 1, next_call).await;
    let _ = finish(&svc, &source, 1).await;
    assert_eq!(
        rows(&pool, &source).await,
        [
            got("x", "a", 1, 80),
            got("x", "b", 1, 40),
            got("x", "b", 2, 60),
            got("y", "a", 1, 10)
        ]
    );
}

#[tokio::test]
async fn a_read_while_a_run_finishes_sees_one_whole_run() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a", "b"]).await;
    let of = |price| vec![list("x", vec![row("a", 1, price), row("b", 1, price)])];
    let whole = |price| [got("x", "a", 1, price), got("x", "b", 1, price)];
    let _ = put(&svc, &source, 1, of(90)).await;
    let _ = finish(&svc, &source, 1).await;
    let _ = put(&svc, &source, 2, of(80)).await;

    let mut tx = pool.begin().await.unwrap();
    let said: String = sqlx::query_scalar(super::FINISH_SQL)
        .bind(&source)
        .bind(2_i64)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(said, "accepted");
    assert_eq!(rows(&mut *tx, &source).await, whole(80));
    let meanwhile = tokio::time::timeout(Duration::from_secs(5), rows(&pool, &source)).await;
    assert_eq!(meanwhile.expect("a read never waits for a finish"), whole(90));
    tx.commit().await.unwrap();
    assert_eq!(rows(&pool, &source).await, whole(80));
}

#[tokio::test]
async fn price_lists_leave_the_public_price_and_its_history_alone() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let public = || async {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT o.price, (SELECT count(*) FROM store.price_history h WHERE h.product_id = p.id) \
               FROM store.products p JOIN store.offers o ON o.product_id = p.id WHERE p.source = $1",
        )
        .bind(&source)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let before = public().await;
    let _ = put(&svc, &source, 1, vec![list("x", vec![row("a", 1, 10)])]).await;
    let _ = finish(&svc, &source, 1).await;
    assert_eq!(public().await, before);
}

#[tokio::test]
async fn a_list_keeps_its_currency_for_the_run() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = source_with(&svc, &["a"]).await;
    let euros = |price| PriceListDecl {
        currency: "EUR".into(),
        ..list("x", vec![row("a", 1, price)])
    };
    let _ = put(&svc, &source, 1, vec![list("x", vec![row("a", 1, 90)])]).await;
    let mixed = vec![list("y", vec![row("a", 1, 70)]), euros(20)];
    let e = svc.put_price_lists(source.clone(), 1, mixed).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let _ = finish(&svc, &source, 1).await;
    assert_eq!(rows(&pool, &source).await, [got("x", "a", 1, 90)]);

    let _ = put(&svc, &source, 2, vec![euros(20)]).await;
    let _ = finish(&svc, &source, 2).await;
    assert_eq!(
        lists(&pool, &source).await,
        [("x".into(), "List x".into(), "EUR".into())]
    );
}

#[test]
fn lists_outside_the_contract_are_refused() {
    let one = |r| vec![list("x", vec![r])];
    let cases = [
        ("no reference", vec![list("", Vec::new())]),
        ("a control character", vec![list("a\nb", Vec::new())]),
        ("a list twice", vec![list("x", Vec::new()), list("x", Vec::new())]),
        (
            "no name",
            vec![PriceListDecl {
                name: String::new(),
                ..list("x", Vec::new())
            }],
        ),
        (
            "a lowercase currency",
            vec![PriceListDecl {
                currency: "pln".into(),
                ..list("x", Vec::new())
            }],
        ),
        ("no product", one(row("", 1, 1))),
        ("no quantity", one(row("a", 0, 1))),
        ("a negative price", one(row("a", 1, -1))),
        ("a price over the cap", one(row("a", 1, MAX_PRICE + 1))),
        (
            "too many lists",
            (0..=MAX_FEED_BATCH).map(|i| list(&i.to_string(), Vec::new())).collect(),
        ),
        (
            "too many rows together",
            vec![
                list("x", vec![row("a", 1, 1); MAX_FEED_BATCH]),
                list("y", vec![row("a", 1, 1)]),
            ],
        ),
    ];
    for (what, lists) in cases {
        assert_eq!(
            super::check_lists(&lists).unwrap_err().status,
            Status::Invalid,
            "{what}"
        );
    }
    let full = vec![
        list("x", vec![row("a", 1, 0); MAX_FEED_BATCH - 1]),
        list("y", vec![row("a", 1, MAX_PRICE)]),
    ];
    assert!(super::check_lists(&full).is_ok());
}

#[tokio::test]
async fn a_run_needs_a_feeder_source_and_a_number() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    for (source, run) in [(SOURCE_OWN, 1), ("erp", 0), ("erp", -1)] {
        let put = svc.put_price_lists(source.into(), run, Vec::new()).await.unwrap_err();
        let finish = svc.finish_price_run(source.into(), run).await.unwrap_err();
        assert_eq!(
            (put.status, finish.status),
            (Status::Invalid, Status::Invalid),
            "{source} {run}"
        );
    }
}
