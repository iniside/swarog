use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use opsapi::{Caller, Error, RetryMode, Status};
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::catalog::check_decls;
use crate::families::declare;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

pub(crate) fn both(text: &str) -> LocalText {
    LocalText {
        pl: Some(text.into()),
        en: Some(text.into()),
    }
}

fn axis(axis: &str, value: &str) -> AxisValue {
    AxisValue {
        axis: axis.into(),
        value: value.into(),
        axis_label: LocalText::default(),
        value_label: LocalText::default(),
    }
}

pub(crate) fn in_group(external_ref: &str, group: &str, size: &str) -> ProductDecl {
    ProductDecl {
        group: Some(ProductGroup {
            reference: group.into(),
            name: format!("Group {group}"),
        }),
        axes: vec![axis("size", size)],
        ..decl(external_ref, 100)
    }
}

/// `external_ref -> (group reference, size)` of every member of the source's families.
async fn members(pool: &PgPool, source: &str) -> BTreeMap<String, (String, String)> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT p.external_ref, f.reference, COALESCE(m.axes->0->>'value', '') \
           FROM store.family_members m JOIN store.products p ON p.id = m.product_id \
           JOIN store.families f ON f.id = m.family_id \
          WHERE p.source = $1 AND f.source = $1",
    )
    .bind(source)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|(r, g, s)| (r, (g, s))).collect()
}

fn want(rows: &[(&str, &str, &str)]) -> BTreeMap<String, (String, String)> {
    rows.iter()
        .map(|(r, g, s)| (r.to_string(), (g.to_string(), s.to_string())))
        .collect()
}

pub(crate) async fn family_id(pool: &PgPool, source: &str, group: &str) -> String {
    sqlx::query_scalar("SELECT id FROM store.families WHERE source = $1 AND reference = $2")
        .bind(source)
        .bind(group)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn stored_details(pool: &PgPool, source: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM store.product_details d JOIN store.products p ON p.id = d.product_id WHERE p.source = $1",
    )
    .bind(source)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[test]
fn family_fields_outside_the_contract_are_refused() {
    type Change = fn(&mut ProductDecl);
    let mut ok = in_group("a", "g", "s");
    ok.category = Some(Category {
        reference: "c".into(),
        name: both("Name"),
    });
    ok.vat_rate_bp = Some(MAX_VAT_RATE_BP);
    ok.texts.title = both("Title");
    ok.texts.description = both("One\n\ttwo");
    check_decls(std::slice::from_ref(&ok)).unwrap();
    let cases: Vec<(&str, Change)> = vec![
        ("empty group reference", |d| d.group.as_mut().unwrap().reference.clear()),
        ("newline in group name", |d| {
            d.group.as_mut().unwrap().name = "a\nb".into()
        }),
        ("tab in group reference", |d| {
            d.group.as_mut().unwrap().reference = "a\tb".into()
        }),
        ("axes without a group", |d| d.group = None),
        ("a fourth axis", |d| {
            d.axes = ["a", "b", "c", "d"].map(|a| axis(a, "1")).into()
        }),
        ("one axis twice", |d| d.axes.push(axis("size", "m"))),
        ("empty axis value", |d| d.axes[0].value.clear()),
        ("newline in axis label", |d| d.axes[0].axis_label = both("a\nb")),
        ("empty value label", |d| d.axes[0].value_label = both("")),
        ("escape in category name", |d| {
            d.category.as_mut().unwrap().name = both("\u{1b}")
        }),
        ("newline in category reference", |d| {
            d.category.as_mut().unwrap().reference = "a\nb".into()
        }),
        ("rate above 100 %", |d| d.vat_rate_bp = Some(MAX_VAT_RATE_BP + 1)),
        ("newline in title", |d| d.texts.title.pl = Some("a\nb".into())),
        ("NUL in description", |d| d.texts.description.en = Some("a\0b".into())),
        ("carriage return in description", |d| {
            d.texts.description.en = Some("a\r\nb".into())
        }),
    ];
    for (what, change) in cases {
        let mut d = ok.clone();
        change(&mut d);
        assert_eq!(check_decls(&[d]).unwrap_err().status, Status::Invalid, "{what}");
    }
}

#[test]
fn a_call_with_too_many_products_of_one_group_is_refused() {
    let full: Vec<ProductDecl> = (0..=MAX_FAMILY_VARIANTS)
        .map(|n| in_group(&format!("p{n}"), "g", &n.to_string()))
        .collect();
    check_decls(&full[..MAX_FAMILY_VARIANTS]).unwrap();
    assert_eq!(check_decls(&full).unwrap_err().status, Status::Invalid);
}

#[tokio::test]
async fn a_nul_byte_in_an_older_field_is_invalid_and_other_control_characters_are_stored() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let nul = "a\0b".to_string();
    let cases = [
        ProductDecl {
            title: nul.clone(),
            ..decl("a", 1)
        },
        ProductDecl {
            description: nul.clone(),
            ..decl("a", 1)
        },
        decl(&nul, 1),
    ];
    for d in cases {
        let e = svc.upsert_products(source.clone(), vec![d]).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{}", e.msg);
    }
    let e = svc.upsert_products(nul.clone(), vec![decl("a", 1)]).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let e = svc.retire(source.clone(), nul.clone()).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let level = StockLevel {
        external_ref: nul,
        level: 1,
        source_rev: 1,
    };
    let e = svc
        .set_stock(source.clone(), vec![level], Vec::new())
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid);

    let mut old = decl("a\u{1}", 1);
    old.title = "line\r\nbreak\u{1}".into();
    svc.upsert_products(source, vec![old]).await.unwrap();
}

#[tokio::test]
async fn a_feed_without_family_fields_writes_none_and_reads_as_before() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 100)]).await.unwrap();
    assert!(members(&pool, &source).await.is_empty());
    assert_eq!(stored_details(&pool, &source).await, 0);

    let id = id_of(&pool, &source, "a").await;
    let before = svc.get_product(id.clone()).await.unwrap();
    assert_eq!(before.product.title, "Product a");
    let mut grouped = in_group("a", "g", "s");
    grouped.texts.title = both("Other title");
    svc.upsert_products(source.clone(), vec![grouped]).await.unwrap();
    assert_eq!(
        svc.get_product(id).await.unwrap(),
        before,
        "a family changes no product read"
    );
}

#[tokio::test]
async fn a_group_reference_shared_by_two_sources_is_two_families() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (one, two) = (unique("f"), unique("f"));
    for source in [&one, &two] {
        svc.upsert_products(source.clone(), vec![in_group("a", "g", "s")])
            .await
            .unwrap();
    }
    assert_ne!(family_id(&pool, &one, "g").await, family_id(&pool, &two, "g").await);
    for source in [&one, &two] {
        assert_eq!(members(&pool, source).await, want(&[("a", "g", "s")]));
    }
}

#[tokio::test]
async fn equal_axis_values_in_one_call_are_invalid_and_store_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let mut a = in_group("a", "g", "s");
    a.axes = vec![axis("size", "s"), axis("wood", "oak")];
    let mut b = in_group("b", "g", "s");
    b.axes = vec![axis("wood", "oak"), axis("size", "s")];
    let e = svc.upsert_products(source.clone(), vec![a, b]).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    let products: i64 = sqlx::query_scalar("SELECT count(*) FROM store.products WHERE source = $1")
        .bind(&source)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(products, 0);
}

#[tokio::test]
async fn products_swap_axis_values_within_one_call() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let call = |a: &str, b: &str, c: &str| vec![in_group("a", "g", a), in_group("b", "g", b), in_group("c", "g", c)];
    svc.upsert_products(source.clone(), call("s", "m", "l")).await.unwrap();
    svc.upsert_products(source.clone(), call("m", "s", "l")).await.unwrap();
    assert_eq!(
        members(&pool, &source).await,
        want(&[("a", "g", "m"), ("b", "g", "s"), ("c", "g", "l")])
    );
    svc.upsert_products(source.clone(), call("l", "m", "s")).await.unwrap();
    assert_eq!(
        members(&pool, &source).await,
        want(&[("a", "g", "l"), ("b", "g", "m"), ("c", "g", "s")])
    );
}

#[tokio::test]
async fn an_incoming_product_takes_axis_values_and_the_other_returns_when_declared() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![in_group("a", "g", "s"), in_group("b", "g", "m")])
        .await
        .unwrap();
    svc.upsert_products(source.clone(), vec![in_group("a", "g", "m"), decl("other", 1)])
        .await
        .unwrap();
    assert_eq!(members(&pool, &source).await, want(&[("a", "g", "m")]));
    let b = svc.get_product(id_of(&pool, &source, "b").await).await.unwrap();
    assert!(b.offer.active, "the displaced product stays on sale");

    svc.upsert_products(source.clone(), vec![in_group("b", "g", "s")])
        .await
        .unwrap();
    assert_eq!(members(&pool, &source).await, want(&[("a", "g", "m"), ("b", "g", "s")]));
}

#[tokio::test]
async fn a_product_moves_between_groups_and_an_emptied_group_keeps_its_id() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![in_group("a", "g1", "s"), in_group("b", "g2", "s")])
        .await
        .unwrap();
    let g1 = family_id(&pool, &source, "g1").await;

    svc.upsert_products(source.clone(), vec![in_group("a", "g2", "m")])
        .await
        .unwrap();
    assert_eq!(
        members(&pool, &source).await,
        want(&[("a", "g2", "m"), ("b", "g2", "s")])
    );

    svc.upsert_products(source.clone(), vec![decl("b", 1)]).await.unwrap();
    assert_eq!(
        members(&pool, &source).await,
        want(&[("a", "g2", "m")]),
        "no group leaves"
    );

    svc.upsert_products(source.clone(), vec![in_group("a", "g1", "l")])
        .await
        .unwrap();
    assert_eq!(members(&pool, &source).await, want(&[("a", "g1", "l")]));
    assert_eq!(family_id(&pool, &source, "g1").await, g1);
}

#[tokio::test]
async fn a_retired_product_keeps_its_membership() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![in_group("a", "g", "s")])
        .await
        .unwrap();
    svc.retire(source.clone(), "a".into()).await.unwrap();
    assert_eq!(members(&pool, &source).await, want(&[("a", "g", "s")]));
}

#[tokio::test]
async fn a_family_grown_past_its_maximum_drops_retired_then_longest_undeclared_products() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let old = |n: usize| in_group(&format!("p{n:03}"), "g", &format!("old{n}"));
    svc.upsert_products(source.clone(), vec![old(0)]).await.unwrap();
    svc.upsert_products(source.clone(), (1..MAX_FAMILY_VARIANTS).map(old).collect())
        .await
        .unwrap();
    svc.retire(source.clone(), "p050".into()).await.unwrap();

    svc.upsert_products(source.clone(), vec![in_group("n1", "g", "new1")])
        .await
        .unwrap();
    let now = members(&pool, &source).await;
    assert_eq!(now.len(), MAX_FAMILY_VARIANTS);
    assert!(!now.contains_key("p050") && now.contains_key("p000") && now.contains_key("n1"));

    svc.upsert_products(source.clone(), vec![in_group("n2", "g", "new2")])
        .await
        .unwrap();
    let now = members(&pool, &source).await;
    assert_eq!(now.len(), MAX_FAMILY_VARIANTS);
    assert!(!now.contains_key("p000") && now.contains_key("n1") && now.contains_key("n2"));
}

type Details = (
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<String>,
    Option<String>,
);

async fn details(pool: &PgPool, source: &str, external_ref: &str) -> Option<Details> {
    sqlx::query_as(
        "SELECT c.reference, c.name_pl, d.vat_rate_bp, d.title_pl, d.description_en \
           FROM store.product_details d JOIN store.products p ON p.id = d.product_id \
           LEFT JOIN store.categories c ON c.id = d.category_id AND c.source = p.source \
          WHERE p.source = $1 AND p.external_ref = $2",
    )
    .bind(source)
    .bind(external_ref)
    .fetch_optional(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn category_vat_and_texts_follow_the_last_declaration() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let categorised = |external_ref: &str, name: &str| ProductDecl {
        category: Some(Category {
            reference: "knives".into(),
            name: both(name),
        }),
        ..in_group(external_ref, "g", external_ref)
    };
    let mut a = categorised("a", "First");
    a.vat_rate_bp = Some(2300);
    a.texts.title.pl = Some("Nóż".into());
    a.texts.description.en = Some("One\n\t\"two\"".into());
    let mut b = categorised("b", "Last");
    b.group.as_mut().unwrap().name = "Last group name".into();
    svc.upsert_products(source.clone(), vec![a, b]).await.unwrap();
    assert_eq!(
        details(&pool, &source, "a").await,
        Some((
            Some("knives".into()),
            Some("Last".into()),
            Some(2300),
            Some("Nóż".into()),
            Some("One\n\t\"two\"".into())
        ))
    );
    let name: String = sqlx::query_scalar("SELECT name FROM store.families WHERE source = $1")
        .bind(&source)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(name, "Last group name");

    let mut vat_only = decl("a", 1);
    vat_only.vat_rate_bp = Some(0);
    svc.upsert_products(source.clone(), vec![vat_only]).await.unwrap();
    assert_eq!(
        details(&pool, &source, "a").await,
        Some((None, None, Some(0), None, None))
    );
    svc.upsert_products(source.clone(), vec![decl("a", 1)]).await.unwrap();
    assert_eq!(details(&pool, &source, "a").await, None);
    assert!(details(&pool, &source, "b").await.is_some());
}

#[tokio::test]
async fn two_calls_of_one_source_write_families_one_after_the_other() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("a", 1)]).await.unwrap();
    let mut first = pool.begin().await.unwrap();
    declare(&mut first, &source, &[in_group("a", "g1", "s")]).await.unwrap();

    svc.upsert_products(unique("f"), vec![in_group("a", "g1", "s")])
        .await
        .unwrap();
    let mut second = tokio::spawn({
        let (svc, source) = (svc.clone(), source.clone());
        async move { svc.upsert_products(source, vec![in_group("b", "g2", "s")]).await }
    });
    let early = tokio::time::timeout(Duration::from_millis(500), &mut second).await;
    assert!(early.is_err(), "the second call waits for the first");
    first.commit().await.unwrap();
    second.await.unwrap().unwrap();
    assert_eq!(
        members(&pool, &source).await,
        want(&[("a", "g1", "s"), ("b", "g2", "s")])
    );
}

#[derive(Default)]
struct Capture(Mutex<Vec<u8>>);

#[async_trait]
impl Caller for Capture {
    async fn call(&self, _: &str, _: Option<&str>, payload: &[u8], _: RetryMode) -> Result<Vec<u8>, Error> {
        *self.0.lock().unwrap() = payload.to_vec();
        Err(Error::unavailable("captured"))
    }
}

/// Room kept under `edge::MAX_FRAME` for the envelope and fields added later.
const FRAME_HEADROOM: usize = 128 * 1024;

#[tokio::test]
async fn the_largest_call_the_store_accepts_fits_the_edge_frame() {
    // Older fields accept every character but NUL, so theirs cost six bytes each on the wire;
    // the newer ones accept nothing that costs more than two.
    let six = |n: usize| "\u{1}".repeat(n);
    let two = |n: usize| "\"".repeat(n);
    let numbered = |n: usize, len: usize, zero: char, one: char| -> String {
        (0..len)
            .map(|bit| if bit < 16 && n >> bit & 1 == 1 { one } else { zero })
            .collect()
    };
    let text = |n: usize| both(&two(n));
    let decls: Vec<ProductDecl> = (0..MAX_FEED_BATCH)
        .map(|n| ProductDecl {
            external_ref: numbered(n, MAX_EXTERNAL_REF_BYTES, '\u{1}', '\u{2}'),
            title: six(MAX_TITLE_BYTES),
            description: six(MAX_DESCRIPTION_BYTES),
            offer: Offer {
                price: MAX_PRICE,
                available_from: Some("2026-12-20T08:00:00.123456789+01:00".into()),
                available_until: Some("2026-12-21T08:00:00.123456789+01:00".into()),
                active: false,
                ..crate::tests::offer(0)
            },
            group: Some(ProductGroup {
                reference: numbered(n / MAX_FAMILY_VARIANTS, MAX_GROUP_REF_BYTES, '"', '\\'),
                name: two(MAX_GROUP_NAME_BYTES),
            }),
            axes: (0..MAX_PRODUCT_AXES)
                .map(|a| AxisValue {
                    axis: numbered(a, MAX_AXIS_BYTES, '"', '\\'),
                    value: numbered(n, MAX_AXIS_VALUE_BYTES, '"', '\\'),
                    axis_label: text(MAX_AXIS_LABEL_BYTES),
                    value_label: text(MAX_AXIS_LABEL_BYTES),
                })
                .collect(),
            category: Some(Category {
                reference: two(MAX_CATEGORY_REF_BYTES),
                name: text(MAX_CATEGORY_NAME_BYTES),
            }),
            vat_rate_bp: Some(MAX_VAT_RATE_BP),
            texts: ProductTexts {
                title: text(MAX_LOCAL_TITLE_BYTES),
                description: text(MAX_LOCAL_DESCRIPTION_BYTES),
            },
            ..decl("", 0)
        })
        .collect();
    check_decls(&decls).unwrap();

    let capture = Arc::new(Capture::default());
    let client = storerpc::catalog_feed_rpc::Client::new(capture.clone());
    let source = "\u{1}".repeat(MAX_SOURCE_BYTES);
    client.upsert_products(source, decls.clone()).await.unwrap_err();
    let payload = std::mem::take(&mut *capture.0.lock().unwrap());
    assert!(
        payload.len() + FRAME_HEADROOM <= edge::MAX_FRAME,
        "{} bytes against {}",
        payload.len(),
        edge::MAX_FRAME
    );
    let sent: serde_json::Value = serde_json::from_slice(&payload).unwrap();
    let back: Vec<ProductDecl> = serde_json::from_value(sent["decls"].clone()).unwrap();
    assert_eq!(back, decls);
}
