use opsapi::Status;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::{both, family_id, in_group};
use crate::order_tests::level;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

async fn retire_everything(pool: &PgPool) {
    sqlx::query("UPDATE store.products SET retired_at = now() WHERE retired_at IS NULL")
        .execute(pool)
        .await
        .unwrap();
}

async fn walk(svc: &Service, limit: i64) -> Vec<FamilyCard> {
    let (mut out, mut cursor) = (Vec::new(), String::new());
    loop {
        let page = Storefront::list_families(svc, cursor, limit).await.unwrap();
        assert!(page.items.len() as i64 <= limit);
        out.extend(page.items);
        if page.next_cursor.is_empty() {
            return out;
        }
        cursor = page.next_cursor;
    }
}

fn variant_ids(view: &FamilyView) -> Vec<&str> {
    view.variants.iter().map(|v| v.product.product.id.as_str()).collect()
}

async fn ids_of(pool: &PgPool, source: &str, refs: &[&str]) -> Vec<String> {
    let mut ids = Vec::new();
    for r in refs {
        ids.push(id_of(pool, source, r).await);
    }
    ids.sort();
    ids
}

#[tokio::test]
async fn a_family_offers_only_its_variants_on_sale() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    let mut stocked = in_group("stocked", "g", "s");
    stocked.vat_rate_bp = Some(2300);
    stocked.axes[0].value_label = both("Small");
    let sold_out = in_group("sold-out", "g", "m");
    let mut inactive = in_group("inactive", "g", "l");
    inactive.offer.active = false;
    let mut past = in_group("past", "g", "xl");
    past.offer.available_until = Some("2000-01-01T00:00:00Z".into());
    let mut future = in_group("future", "g", "xxl");
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let retired = in_group("retired", "g", "xs");
    svc.upsert_products(source.clone(), vec![stocked, sold_out, inactive, past, future, retired])
        .await
        .unwrap();
    svc.retire(source.clone(), "retired".into()).await.unwrap();
    svc.set_stock(source.clone(), vec![level("stocked", 4, 1)], Vec::new())
        .await
        .unwrap();
    let on_sale = ids_of(&pool, &source, &["stocked", "sold-out"]).await;
    let all = ids_of(
        &pool,
        &source,
        &["stocked", "sold-out", "inactive", "past", "future", "retired"],
    )
    .await;
    let stocked = id_of(&pool, &source, "stocked").await;

    let cards = walk(&svc, 50).await;
    let [card] = cards.as_slice() else {
        panic!("one card, not {cards:?}")
    };
    assert_eq!(card.id, family_id(&pool, &source, "g").await);
    assert_eq!((card.name.as_str(), &card.source), ("Group g", &source));
    assert_eq!(
        card.variants.iter().map(|v| v.product_id.clone()).collect::<Vec<_>>(),
        on_sale
    );
    let small = card.variants.iter().find(|v| v.product_id == stocked).unwrap();
    let want = CardVariant {
        product_id: stocked.clone(),
        axes: vec![CardAxis {
            axis: "size".into(),
            value: "s".into(),
        }],
        price: 100,
        currency: "PLN".into(),
        available: 4,
        vat_rate_bp: Some(2300),
    };
    assert_eq!(small, &want);
    let other = card.variants.iter().find(|v| v.product_id != stocked).unwrap();
    assert_eq!((other.available, other.vat_rate_bp), (0, None));

    for id in all.iter().chain([&card.id]) {
        let view = Storefront::get_family(&*svc, id.clone()).await.unwrap();
        assert_eq!(view.id, card.id);
        assert_eq!(variant_ids(&view), on_sale);
    }
    let view = svc.get_family(stocked.clone()).await.unwrap();
    let small = view.variants.iter().find(|v| v.product.product.id == stocked).unwrap();
    assert_eq!(small.product, svc.get_product(stocked).await.unwrap());
    assert_eq!(
        (&small.axes[0].value_label, small.vat_rate_bp),
        (&both("Small"), Some(2300))
    );
}

#[tokio::test]
async fn nothing_of_a_variant_off_sale_is_in_either_answer() {
    const MARK: &str = "unreleased";
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    let marked = |external_ref: &str| {
        let mut d = in_group(
            &format!("{MARK}-{external_ref}"),
            "g",
            &format!("{MARK}-{external_ref}"),
        );
        d.title = MARK.into();
        d.description = MARK.into();
        d.offer.price = 987_654_321;
        d.axes[0].axis_label = both(MARK);
        d.axes[0].value_label = both(MARK);
        d.axes.push(AxisValue {
            axis: MARK.into(),
            ..d.axes[0].clone()
        });
        d.category = Some(Category {
            reference: MARK.into(),
            name: both(MARK),
        });
        d.vat_rate_bp = Some(777);
        d.texts.title = both(MARK);
        d.texts.description = both(MARK);
        d
    };
    let mut inactive = marked("inactive");
    inactive.offer.active = false;
    let mut future = marked("future");
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let mut past = marked("past");
    past.offer.available_until = Some("2000-01-01T00:00:00Z".into());
    svc.upsert_products(
        source.clone(),
        vec![in_group("shown", "g", "s"), inactive, future, past, marked("retired")],
    )
    .await
    .unwrap();
    svc.retire(source.clone(), format!("{MARK}-retired")).await.unwrap();
    let mut hidden = Vec::new();
    for r in ["inactive", "future", "past", "retired"] {
        hidden.push(id_of(&pool, &source, &format!("{MARK}-{r}")).await);
    }
    let clean = |answer: String| {
        for secret in hidden
            .iter()
            .map(String::as_str)
            .chain([MARK, "987654321", "\"vat_rate_bp\":777"])
        {
            assert!(!answer.contains(secret), "{secret} in {answer}");
        }
    };

    let cards = walk(&svc, 50).await;
    assert_eq!((cards.len(), cards[0].variants.len()), (1, 1));
    let shown = id_of(&pool, &source, "shown").await;
    let family = cards[0].id.clone();
    clean(serde_json::to_string(&cards).unwrap());
    for id in [&family, &shown].into_iter().chain(&hidden) {
        let view = svc.get_family(id.clone()).await.unwrap();
        assert_eq!(variant_ids(&view), [shown.as_str()]);
        clean(serde_json::to_string(&view).unwrap());
    }

    svc.retire(source, "shown".into()).await.unwrap();
    clean(serde_json::to_string(&svc.get_family(family).await.unwrap()).unwrap());
}

#[tokio::test]
async fn a_family_with_nothing_on_sale_is_not_listed_but_reads_by_id() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    svc.upsert_products(
        source.clone(),
        vec![
            in_group("a", "g", "s"),
            decl("alone", 1),
            in_group("gone", "empty", "s"),
        ],
    )
    .await
    .unwrap();
    svc.upsert_products(source.clone(), vec![decl("gone", 1)])
        .await
        .unwrap();
    for r in ["a", "alone", "gone"] {
        svc.retire(source.clone(), r.into()).await.unwrap();
    }
    assert!(walk(&svc, 50).await.is_empty());

    let a = id_of(&pool, &source, "a").await;
    let family = svc.get_family(a).await.unwrap();
    assert_eq!((family.name.as_str(), family.variants.len()), ("Group g", 0));

    let alone = id_of(&pool, &source, "alone").await;
    let family = svc.get_family(alone.clone()).await.unwrap();
    assert_eq!((&family.id, family.name.as_str()), (&alone, "Product alone"));
    assert!(family.variants.is_empty());

    let empty = svc.get_family(family_id(&pool, &source, "empty").await).await.unwrap();
    assert_eq!(
        (empty.name.as_str(), empty.source, empty.variants.len()),
        ("Group empty", source, 0)
    );
}

#[tokio::test]
async fn an_unknown_or_malformed_family_id_is_not_found() {
    let Some(pool) = test_pool().await else { return };
    let svc = service(&pool).await;
    for id in ["", "not-an-id", "00000000-0000-4000-8000-000000000000"] {
        let e = svc.get_family(id.into()).await.unwrap_err();
        assert_eq!(e.status, Status::NotFound, "{id:?}");
    }
}

#[tokio::test]
async fn a_family_takes_texts_only_from_a_product_standing_alone() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    let described = |mut d: ProductDecl, category: &str| {
        d.texts.title.pl = Some("Nóż".into());
        d.texts.description = both("Long text");
        d.category = Some(Category {
            reference: category.into(),
            name: both("Knives"),
        });
        d
    };
    let mut off_sale = described(in_group("off", "g", "m"), "old");
    off_sale.offer.active = false;
    svc.upsert_products(
        source.clone(),
        vec![
            described(decl("alone", 1), "knives"),
            described(in_group("a", "g", "s"), "knives"),
            off_sale,
        ],
    )
    .await
    .unwrap();
    let title = LocalText {
        pl: Some("Nóż".into()),
        en: None,
    };

    let alone = id_of(&pool, &source, "alone").await;
    let view = svc.get_family(alone.clone()).await.unwrap();
    assert_eq!((&view.names, &view.description), (&title, &both("Long text")));
    assert!(view.variants[0].axes.is_empty());

    let grouped = svc.get_family(id_of(&pool, &source, "a").await).await.unwrap();
    assert!(grouped.names.is_empty() && grouped.description.is_empty());
    assert_eq!(grouped.variants[0].texts.title, title);
    assert_eq!(grouped.variants[0].texts.description, both("Long text"));

    let cards = walk(&svc, 50).await;
    assert_eq!(cards.len(), 2);
    for card in cards {
        assert_eq!(card.names.is_empty(), card.id != alone);
        assert_eq!(card.category.unwrap().reference, "knives", "not the off-sale variant's");
    }
}

#[tokio::test]
async fn a_paged_walk_returns_each_family_once_and_whole() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    let mut decls = Vec::new();
    let mut want = Vec::new();
    for n in 0..4 {
        decls.push(decl(&format!("alone{n}"), 1));
        for size in ["s", "m", "l"] {
            decls.push(in_group(&format!("{n}{size}"), &format!("g{n}"), size));
        }
    }
    svc.upsert_products(source.clone(), decls).await.unwrap();
    for n in 0..4 {
        want.push((id_of(&pool, &source, &format!("alone{n}")).await, 1));
        want.push((family_id(&pool, &source, &format!("g{n}")).await, 3));
    }
    want.sort();
    for limit in [1, 2, 3, 8, 100] {
        let seen: Vec<(String, usize)> = walk(&svc, limit)
            .await
            .into_iter()
            .map(|c| (c.id, c.variants.len()))
            .collect();
        assert_eq!(seen, want, "limit {limit}");
    }
    let exact = svc.list_families(String::new(), 8).await.unwrap();
    assert_eq!(exact.next_cursor, "", "exactly a page is the last page");

    let past_end = "ffffffff-ffff-ffff-ffff-ffffffffffff";
    let page = svc.list_families(past_end.into(), 2).await.unwrap();
    assert!(page.items.is_empty() && page.next_cursor.is_empty());
    for (cursor, limit) in [("garbage", 2), ("", -1)] {
        let e = svc.list_families(cursor.into(), limit).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
}

#[test]
fn the_largest_page_of_feed_values_fits_the_edge_frame() {
    let two = |n: usize| "\"".repeat(n);
    let id = "00000000-0000-4000-8000-000000000000".to_string();
    let variant = CardVariant {
        product_id: id.clone(),
        axes: vec![
            CardAxis {
                axis: two(MAX_AXIS_BYTES),
                value: two(MAX_AXIS_VALUE_BYTES),
            };
            MAX_PRODUCT_AXES
        ],
        price: MAX_PRICE,
        currency: "PLN".into(),
        available: i64::MAX,
        vat_rate_bp: Some(MAX_VAT_RATE_BP),
    };
    let card = FamilyCard {
        id: id.clone(),
        source: "\u{1}".repeat(MAX_SOURCE_BYTES),
        name: "\u{1}".repeat(MAX_TITLE_BYTES),
        names: both(&two(MAX_LOCAL_TITLE_BYTES)),
        tagline: LocalText::default(),
        badge: LocalText::default(),
        tags: Vec::new(),
        category: Some(Category {
            reference: two(MAX_CATEGORY_REF_BYTES),
            name: both(&two(MAX_CATEGORY_NAME_BYTES)),
        }),
        variants: vec![variant; MAX_FAMILY_VARIANTS],
    };
    let page = FamilyPage {
        items: vec![card; MAX_PAGE_LIMIT as usize],
        next_cursor: id,
    };
    let bytes = serde_json::to_vec(&page).unwrap().len();
    assert!(bytes < edge::MAX_FRAME / 2, "{bytes} bytes");
}
