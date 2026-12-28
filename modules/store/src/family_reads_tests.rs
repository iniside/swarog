use opsapi::Status;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::{both, family_id, in_group};
use crate::media::tests::b64;
use crate::media_route::{path_of, router};
use crate::media_types::tests::{glb_with, png_with};
use crate::order_tests::level;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

pub(crate) async fn retire_everything(pool: &PgPool) {
    sqlx::query("UPDATE store.products SET retired_at = now() WHERE retired_at IS NULL")
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) async fn walk(svc: &Service, limit: i64) -> Vec<FamilyCard> {
    let (mut out, mut cursor) = (Vec::new(), String::new());
    loop {
        let page = Storefront::list_families(svc, cursor, limit, None, None, None, None)
            .await
            .unwrap();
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

async fn picture(svc: &Service) -> String {
    let png = png_with(unique("png-").as_bytes());
    svc.upload_media(b64(&png)).await.unwrap().sha256
}

async fn show(svc: &Service, source: &str, external_ref: &str, files: &[(&str, LocalText)]) {
    let media = files.iter().map(|(sha256, alt)| MediaDecl {
        sha256: sha256.to_string(),
        alt: alt.clone(),
    });
    let outcome = svc
        .replace_media(source.into(), external_ref.into(), media.collect())
        .await;
    assert_eq!(outcome.unwrap(), MediaListOutcome::Replaced);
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
    stocked.texts.title = both("Little one");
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
        code: Some("stocked".into()),
        title: Some("Product stocked".into()),
        titles: both("Little one"),
        axes: vec![CardAxis {
            axis: "size".into(),
            value: "s".into(),
            axis_label: LocalText::default(),
            value_label: both("Small"),
        }],
        price: 100,
        currency: "PLN".into(),
        available: 4,
        vat_rate_bp: Some(2300),
        reduction: None,
        filtered_out: false,
    };
    assert_eq!(small, &want);
    let sorted = svc
        .list_families(String::new(), 50, None, Some(FamilySort::PriceAsc), None, None)
        .await
        .unwrap();
    assert_eq!(sorted.items, cards, "the read of a question shows the same card");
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
    let mut hidden = Vec::new();
    for r in ["inactive", "future", "past", "retired"] {
        let r = format!("{MARK}-{r}");
        hidden.push(id_of(&pool, &source, &r).await);
        let picture = picture(&svc).await;
        show(&svc, &source, &r, &[(&picture, both(MARK))]).await;
        hidden.push(picture);
    }
    svc.retire(source.clone(), format!("{MARK}-retired")).await.unwrap();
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
    assert_eq!(cards[0].image, None, "never a picture of a variant off sale");
    let shown = id_of(&pool, &source, "shown").await;
    let family = cards[0].id.clone();
    clean(serde_json::to_string(&cards).unwrap());
    for id in [&family, &shown].into_iter().chain(hidden.iter().step_by(2)) {
        let view = svc.get_family(id.clone()).await.unwrap();
        assert_eq!(variant_ids(&view), [shown.as_str()]);
        clean(serde_json::to_string(&view).unwrap());
    }

    svc.retire(source, "shown".into()).await.unwrap();
    clean(serde_json::to_string(&svc.get_family(family).await.unwrap()).unwrap());
}

#[tokio::test]
async fn a_card_shows_the_first_picture_of_the_first_variant_on_sale_that_has_one() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    let refs = ["a", "b", "c", "d", "e"];
    let decls = refs.iter().map(|r| in_group(r, "g", r)).collect();
    svc.upsert_products(source.clone(), decls).await.unwrap();
    let mut by_id = Vec::new();
    for r in refs {
        by_id.push((id_of(&pool, &source, r).await, r));
    }
    by_id.sort();
    let [off, bare, model_only, first, second] = by_id.iter().map(|(_, r)| *r).collect::<Vec<_>>()[..] else {
        panic!("five products")
    };

    let glb = glb_with(&format!(r#"{{"asset":{{"version":"2.0"}},"x":"{}"}}"#, unique("glb-")));
    let model = svc.upload_media(b64(&glb)).await.unwrap().sha256;
    let (hidden, front, back, other) = (
        picture(&svc).await,
        picture(&svc).await,
        picture(&svc).await,
        picture(&svc).await,
    );
    let none = LocalText::default;
    let polish = LocalText {
        pl: Some("Przód".into()),
        en: None,
    };
    show(&svc, &source, off, &[(&hidden, none())]).await;
    show(&svc, &source, model_only, &[(&model, both("Model"))]).await;
    let list = [
        (model.as_str(), none()),
        (front.as_str(), polish.clone()),
        (back.as_str(), none()),
    ];
    show(&svc, &source, first, &list).await;
    show(&svc, &source, second, &[(&other, none()), (&front, both("Again"))]).await;
    svc.retire(source.clone(), off.into()).await.unwrap();

    let cards = walk(&svc, 50).await;
    let want = CardImage {
        path: path_of(&front),
        alt: polish.clone(),
    };
    assert_eq!(cards[0].image, Some(want));

    let view = svc.get_family(cards[0].id.clone()).await.unwrap();
    let media: Vec<(&str, Vec<ProductMedia>)> = view
        .variants
        .iter()
        .map(|v| (v.product.product.external_ref.as_str(), v.media.clone()))
        .collect();
    let item = |sha256: &str, kind: MediaKind, alt: LocalText| ProductMedia {
        path: path_of(sha256),
        kind,
        alt,
    };
    let want = [
        (bare, vec![]),
        (model_only, vec![item(&model, MediaKind::Model, both("Model"))]),
        (
            first,
            vec![
                item(&model, MediaKind::Model, none()),
                item(&front, MediaKind::Image, polish),
                item(&back, MediaKind::Image, none()),
            ],
        ),
        (
            second,
            vec![
                item(&other, MediaKind::Image, none()),
                item(&front, MediaKind::Image, both("Again")),
            ],
        ),
    ];
    assert_eq!(media, want);
}

#[tokio::test]
async fn the_path_of_a_card_image_is_served() {
    use tower::ServiceExt as _;
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![decl("alone", 1)])
        .await
        .unwrap();
    let front = picture(&svc).await;
    show(&svc, &source, "alone", &[(&front, both("Front"))]).await;
    let path = walk(&svc, 50).await.remove(0).image.unwrap().path;
    let request = axum::http::Request::get(&path).body(axum::body::Body::empty()).unwrap();
    let answer = router(svc).oneshot(request).await.unwrap();
    assert_eq!(answer.status(), axum::http::StatusCode::OK, "{path}");
    assert_eq!(answer.headers()["content-type"], "image/png");
}

#[tokio::test]
async fn a_product_without_media_reads_without_media_fields() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("f");
    svc.upsert_products(source.clone(), vec![in_group("a", "g", "s"), decl("alone", 1)])
        .await
        .unwrap();
    let cards = walk(&svc, 50).await;
    assert_eq!(cards.len(), 2);
    for card in cards {
        let view = svc.get_family(card.id.clone()).await.unwrap();
        assert!(serde_json::to_value(&card).unwrap().get("image").is_none());
        assert!(serde_json::to_value(&view).unwrap()["variants"][0]
            .get("media")
            .is_none());
    }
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
    let exact = svc
        .list_families(String::new(), 8, None, None, None, None)
        .await
        .unwrap();
    assert_eq!(exact.next_cursor, "", "exactly a page is the last page");

    let past_end = "ffffffff-ffff-ffff-ffff-ffffffffffff";
    let page = svc
        .list_families(past_end.into(), 2, None, None, None, None)
        .await
        .unwrap();
    assert!(page.items.is_empty() && page.next_cursor.is_empty());
    for (cursor, limit) in [("garbage", 2), ("", -1)] {
        let e = svc
            .list_families(cursor.into(), limit, None, None, None, None)
            .await
            .unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
}

#[test]
fn the_largest_page_of_feed_values_fits_the_edge_frame() {
    let two = |n: usize| "\"".repeat(n);
    let id = "00000000-0000-4000-8000-000000000000".to_string();
    let variant = CardVariant {
        product_id: id.clone(),
        code: None,
        title: None,
        titles: LocalText::default(),
        axes: vec![
            CardAxis {
                axis: two(MAX_AXIS_BYTES),
                value: two(MAX_AXIS_VALUE_BYTES),
                axis_label: LocalText::default(),
                value_label: LocalText::default(),
            };
            MAX_PRODUCT_AXES
        ],
        price: MAX_PRICE,
        currency: "PLN".into(),
        available: i64::MAX,
        vat_rate_bp: Some(MAX_VAT_RATE_BP),
        reduction: Some(PriceReduction {
            lowest_price: MAX_PRICE,
            starts_at: "2026-12-22T00:00:00.000000Z".into(),
        }),
        filtered_out: true,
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
        image: Some(CardImage {
            path: path_of(&"a".repeat(MEDIA_SHA256_BYTES)),
            alt: both(&two(MAX_MEDIA_ALT_BYTES)),
        }),
        rating: Some(FamilyRating {
            count: i64::MAX,
            average_hundredths: MAX_STARS * 100,
        }),
        variants: vec![variant; MAX_FAMILY_VARIANTS],
    };
    let facets = FamilyFacets {
        total: i64::MAX,
        categories: vec![
            CategoryFacet {
                source: "\u{1}".repeat(MAX_SOURCE_BYTES),
                reference: two(MAX_CATEGORY_REF_BYTES),
                name: both(&two(MAX_CATEGORY_NAME_BYTES)),
                families: i64::MAX,
            };
            MAX_FACET_VALUES
        ],
        axes: vec![
            AxisFacet {
                axis: two(MAX_AXIS_BYTES),
                label: both(&two(MAX_AXIS_LABEL_BYTES)),
                values: vec![AxisValueFacet {
                    value: two(MAX_AXIS_VALUE_BYTES),
                    label: both(&two(MAX_AXIS_LABEL_BYTES)),
                    families: i64::MAX,
                }],
            };
            MAX_FACET_VALUES
        ],
        prices: Vec::new(),
        in_stock: i64::MAX,
        stars: vec![
            StarsFacet {
                stars: MAX_STARS,
                families: i64::MAX,
            };
            MAX_STARS as usize
        ],
    };
    let page = FamilyPage {
        items: vec![card; MAX_PAGE_LIMIT as usize],
        next_cursor: id,
        facets: Some(facets),
        suggestion: Some(two(MAX_QUERY_BYTES)),
    };
    let bytes = serde_json::to_vec(&page).unwrap().len();
    // The shop texts of a page have a quarter of the frame and the words of its variants an eighth, each tested
    // beside them.
    assert!(bytes < edge::MAX_FRAME / 8 * 5, "{bytes} bytes");
}
