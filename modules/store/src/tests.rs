use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use lifecycle::{Context, Module};
use opsapi::Status;
use sqlx::PgPool;
use storeapi::{
    Offer, PriceSource, ProductDecl, ProductKind, ProductTexts, MAX_CURSOR_BYTES, MAX_FEED_BATCH, MAX_PRICE,
};
use testdb::test_pool;

use crate::catalog::{check_decls, check_feed_source, decode_cursor, resolve_limit};
use crate::rfc3339::is_rfc3339;
use crate::{Service, StoreModule};

/// Serializes the live tests: the paging test retires every product, and the sweep deletes
/// every expired reservation.
pub(crate) static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) async fn service(pool: &PgPool) -> Arc<Service> {
    let ctx = Context::with_db(pool.clone());
    let m = StoreModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.svc()
}

pub(crate) fn unique(prefix: &str) -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    format!("{prefix}{nanos:x}{}", N.fetch_add(1, Ordering::Relaxed))
}

pub(crate) fn offer(price: i64) -> Offer {
    Offer {
        price,
        price_source: PriceSource::Fiat,
        currency: "PLN".into(),
        available_from: None,
        available_until: None,
        active: true,
    }
}

pub(crate) fn decl(external_ref: &str, price: i64) -> ProductDecl {
    ProductDecl {
        external_ref: external_ref.into(),
        kind: ProductKind::Physical,
        title: format!("Product {external_ref}"),
        description: "A test product".into(),
        offer: offer(price),
        group: None,
        axes: Vec::new(),
        category: None,
        vat_rate_bp: None,
        texts: ProductTexts::default(),
    }
}

pub(crate) async fn id_of(pool: &PgPool, source: &str, external_ref: &str) -> String {
    sqlx::query_scalar("SELECT id FROM store.products WHERE source = $1 AND external_ref = $2")
        .bind(source)
        .bind(external_ref)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// An empty database, its name and a pool over it: what a test writes there meets no
/// other test. The caller ends with [`drop_database`].
pub(crate) async fn own_database(shared: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'store_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await
        .unwrap();
    (database, own)
}

/// No `FORCE`: the server then stops an autovacuum worker in the database itself, which `FORCE` may not
/// do without superuser.
pub(crate) async fn drop_database(shared: &PgPool, database: &str, own: PgPool) {
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
}

async fn listed_anywhere(svc: &Service, id: &str) -> bool {
    let mut cursor = String::new();
    loop {
        let page = svc.list_products(cursor, 100).await.unwrap();
        if page.items.iter().any(|v| v.product.id == id) {
            return true;
        }
        if page.next_cursor.is_empty() {
            return false;
        }
        cursor = page.next_cursor;
    }
}

#[test]
fn decls_outside_the_contract_are_refused() {
    let ok = decl("sku-1", 100);
    assert!(check_decls(std::slice::from_ref(&ok)).is_ok());
    let cases: Vec<(&str, ProductDecl)> = vec![
        (
            "empty ref",
            ProductDecl {
                external_ref: String::new(),
                ..ok.clone()
            },
        ),
        (
            "long ref",
            ProductDecl {
                external_ref: "r".repeat(129),
                ..ok.clone()
            },
        ),
        (
            "empty title",
            ProductDecl {
                title: String::new(),
                ..ok.clone()
            },
        ),
        (
            "long title",
            ProductDecl {
                title: "t".repeat(201),
                ..ok.clone()
            },
        ),
        (
            "long description",
            ProductDecl {
                description: "d".repeat(4097),
                ..ok.clone()
            },
        ),
        (
            "negative price",
            ProductDecl {
                offer: offer(-1),
                ..ok.clone()
            },
        ),
        (
            "price above cap",
            ProductDecl {
                offer: offer(MAX_PRICE + 1),
                ..ok.clone()
            },
        ),
        (
            "lowercase currency",
            ProductDecl {
                offer: Offer {
                    currency: "pln".into(),
                    ..offer(1)
                },
                ..ok.clone()
            },
        ),
        (
            "long currency",
            ProductDecl {
                offer: Offer {
                    currency: "PLNX".into(),
                    ..offer(1)
                },
                ..ok.clone()
            },
        ),
        (
            "window word",
            ProductDecl {
                offer: Offer {
                    available_from: Some("now".into()),
                    ..offer(1)
                },
                ..ok.clone()
            },
        ),
        (
            "impossible day",
            ProductDecl {
                offer: Offer {
                    available_until: Some("2026-02-30T00:00:00Z".into()),
                    ..offer(1)
                },
                ..ok.clone()
            },
        ),
    ];
    for (what, d) in cases {
        let e = check_decls(&[d]).unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{what}");
    }
    let twice = check_decls(&[ok.clone(), ok.clone()]).unwrap_err();
    assert_eq!(twice.status, Status::Invalid);
    let over = vec![ok; MAX_FEED_BATCH + 1];
    assert_eq!(check_decls(&over).unwrap_err().status, Status::Invalid);
}

#[test]
fn feeder_sources_exclude_own_virtual_and_out_of_cap() {
    assert!(check_feed_source("erp").is_ok());
    for bad in [storeapi::SOURCE_OWN, storeapi::SOURCE_VIRTUAL, "", &"s".repeat(33)] {
        assert_eq!(check_feed_source(bad).unwrap_err().status, Status::Invalid, "{bad:?}");
    }
}

#[test]
fn rfc3339_accepts_the_contract_shape_only() {
    for good in [
        "2026-12-20T08:00:00Z",
        "2026-12-20T08:00:00.123456Z",
        "2024-02-29T23:59:59+01:00",
        "2026-12-20T08:00:00-05:30",
    ] {
        assert!(is_rfc3339(good), "{good}");
    }
    for bad in [
        "now",
        "2026-12-20",
        "2026-12-20 08:00:00Z",
        "2025-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-12-20T24:00:00Z",
        "2026-12-20T08:00:00",
        "2026-12-20T08:00:00.Z",
        "2026-12-20T08:00:00.1234567890Z",
        "2026-12-20T08:00:00+0100",
        "0000-01-01T00:00:00Z",
    ] {
        assert!(!is_rfc3339(bad), "{bad}");
    }
}

#[test]
fn cursor_and_limit_follow_the_paging_contract() {
    assert_eq!(resolve_limit(0).unwrap(), storeapi::DEFAULT_PAGE_LIMIT);
    assert_eq!(resolve_limit(7).unwrap(), 7);
    assert_eq!(resolve_limit(10_000).unwrap(), storeapi::MAX_PAGE_LIMIT);
    assert_eq!(resolve_limit(-1).unwrap_err().status, Status::Invalid);
    assert_eq!(decode_cursor("").unwrap(), None);
    let id = "0123abcd-0000-4000-8000-000000000000";
    assert_eq!(decode_cursor(id).unwrap(), Some(id));
    for bad in ["page-2".to_string(), "a".repeat(MAX_CURSOR_BYTES + 1)] {
        assert_eq!(decode_cursor(&bad).unwrap_err().status, Status::Invalid);
    }
}

#[tokio::test]
async fn virtual_source_and_price_are_refused() {
    let Some(pool) = test_pool().await else { return };
    let svc = service(&pool).await;
    for source in [storeapi::SOURCE_VIRTUAL, storeapi::SOURCE_OWN] {
        let e = svc
            .upsert_products(source.into(), vec![decl("v-1", 1)])
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{source}");
        let e = svc.retire(source.into(), "v-1".into()).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{source}");
    }
    let mut wire = serde_json::to_value(decl("v-2", 1)).unwrap();
    wire["offer"]["price_source"] = "virtual".into();
    assert!(serde_json::from_value::<ProductDecl>(wire).is_err());
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM store.products WHERE source = 'virtual'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn upsert_replaces_the_product_and_its_offer() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 100)]).await.unwrap();
    let id = id_of(&pool, &source, "a").await;
    let v = svc.get_product(id.clone()).await.unwrap();
    assert_eq!(
        (v.product.source.as_str(), v.offer.price, v.stock.available),
        (source.as_str(), 100, 0)
    );
    assert!(v.offer.active);

    let mut changed = decl("a", 250);
    changed.title = "Renamed".into();
    changed.offer.available_from = Some("2026-01-01T10:00:00+02:00".into());
    svc.upsert_products(source.clone(), vec![changed]).await.unwrap();
    let v = svc.get_product(id.clone()).await.unwrap();
    assert_eq!(id_of(&pool, &source, "a").await, id, "the key keeps its product id");
    assert_eq!((v.product.title.as_str(), v.offer.price), ("Renamed", 250));
    assert_eq!(v.offer.available_from.as_deref(), Some("2026-01-01T08:00:00.000000Z"));

    let mut inverted = decl("a", 1);
    inverted.offer.available_from = Some("2026-02-01T00:00:00Z".into());
    inverted.offer.available_until = Some("2026-01-01T00:00:00Z".into());
    let e = svc.upsert_products(source.clone(), vec![inverted]).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);

    let e = svc.get_product("not-an-id".into()).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    let e = svc
        .get_product("00000000-0000-4000-8000-000000000000".into())
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::NotFound);
}

#[tokio::test]
async fn retire_hides_the_product_but_keeps_it_readable_by_id() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("gone", 10)])
        .await
        .unwrap();
    let id = id_of(&pool, &source, "gone").await;
    assert!(listed_anywhere(&svc, &id).await, "an active product is listed");
    svc.retire(source.clone(), "gone".into()).await.unwrap();
    svc.retire(source.clone(), "gone".into()).await.unwrap();
    svc.retire(source.clone(), "never-existed".into()).await.unwrap();

    let v = svc.get_product(id.clone()).await.unwrap();
    assert_eq!(v.product.external_ref, "gone");
    assert!(!v.offer.active, "a retired product reads as off sale");
    assert!(!listed_anywhere(&svc, &id).await, "a retired product is not listed");

    svc.upsert_products(source.clone(), vec![decl("gone", 10)])
        .await
        .unwrap();
    assert_eq!(id_of(&pool, &source, "gone").await, id);
    assert!(
        svc.get_product(id).await.unwrap().offer.active,
        "a re-declared product is back on sale"
    );
}

#[tokio::test]
async fn list_pages_in_id_order_with_exact_page_and_past_end_cursor() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    sqlx::query("UPDATE store.products SET retired_at = now() WHERE retired_at IS NULL")
        .execute(&pool)
        .await
        .unwrap();
    let source = unique("f");
    let mut inactive = decl("inactive", 1);
    inactive.offer.active = false;
    let mut future = decl("future", 1);
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let mut past = decl("past", 1);
    past.offer.available_until = Some("2000-01-01T00:00:00Z".into());
    let mut open = decl("open-window", 1);
    open.offer.available_from = Some("2000-01-01T00:00:00Z".into());
    open.offer.available_until = Some("2999-01-01T00:00:00Z".into());
    svc.upsert_products(
        source.clone(),
        vec![decl("x1", 1), decl("x2", 1), open, inactive, future, past],
    )
    .await
    .unwrap();
    let mut want = Vec::new();
    for r in ["x1", "x2", "open-window"] {
        want.push(id_of(&pool, &source, r).await);
    }
    want.sort();
    let ids = |p: &storeapi::ProductPage| p.items.iter().map(|v| v.product.id.clone()).collect::<Vec<_>>();

    let exact = svc.list_products(String::new(), 3).await.unwrap();
    assert_eq!(ids(&exact), want);
    assert_eq!(exact.next_cursor, "", "exactly a page is the last page");

    let first = svc.list_products(String::new(), 2).await.unwrap();
    assert_eq!(ids(&first), want[..2]);
    assert_eq!(first.next_cursor, want[1]);
    let second = svc.list_products(first.next_cursor, 2).await.unwrap();
    assert_eq!(ids(&second), want[2..]);
    assert_eq!(second.next_cursor, "");

    let past_end = svc
        .list_products("ffffffff-ffff-ffff-ffff-ffffffffffff".into(), 2)
        .await
        .unwrap();
    assert!(past_end.items.is_empty());
    assert_eq!(past_end.next_cursor, "");

    let e = svc.list_products("garbage".into(), 2).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let e = svc.list_products(String::new(), -1).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
}
