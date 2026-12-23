use std::collections::{BTreeMap, BTreeSet};

use opsapi::Status;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::family_id;
use crate::family_reads_tests::{retire_everything, walk};
use crate::listing_tests::{by_axes, feed, in_category, in_euro, priced, refused, variant, with_axis, SORTS};
use crate::media::tests::fresh_file;
use crate::shop_texts::ShopTexts;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

fn local(pl: &str, en: &str) -> LocalText {
    LocalText {
        pl: Some(pl.into()),
        en: Some(en.into()),
    }
}

fn wooden(mut d: ProductDecl, title: &str, wood: &str, pl: &str, en: &str) -> ProductDecl {
    d.title = title.into();
    d.group.as_mut().unwrap().name = "Nóż kuchenny".into();
    let mut d = with_axis(in_category(d, "knives"), "wood", wood);
    let axis = d.axes.last_mut().unwrap();
    axis.axis_label = local("Drewno", "Wood");
    axis.value_label = local(pl, en);
    d.category.as_mut().unwrap().name = local("Ostrza", "Blades");
    d
}

/// A family of two knives on sale beside three hidden ones, and a board standing alone. What only
/// the hidden ones have: "sekretny", the wood "heban", the category "tajne", the currency AAA.
async fn shop(svc: &Service) -> String {
    let source = unique("l");
    let hidden = |r: &str| {
        let mut d = wooden(variant(r, "knives", r, 1), "Sekretny", "ebony", "Heban", "Ebony");
        d.offer.currency = "AAA".into();
        d.category.as_mut().unwrap().reference = "secret".into();
        d.category.as_mut().unwrap().name = local("Tajne", "Classified");
        d.texts.title = local("Schowany", "Concealed");
        d
    };
    let mut inactive = hidden("inactive");
    inactive.offer.active = false;
    let mut future = hidden("future");
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let mut board = in_category(decl("board", 700), "boards");
    board.title = "Deska XL".into();
    board.texts.title = local("Deska do krojenia", "Cutting board");
    board.category.as_mut().unwrap().name = local("Kuchnia", "Kitchen");
    let decls = vec![
        wooden(variant("k1", "knives", "s", 100), "Santoku", "oak", "Dąb", "Oak"),
        wooden(variant("k2", "knives", "m", 900), "Nakiri", "ash", "Jesion", "Ash"),
        inactive,
        future,
        hidden("retired"),
        board,
    ];
    feed(svc, &source, decls, &["k1", "inactive", "future", "retired", "board"]).await;
    svc.retire(source.clone(), "retired".into()).await.unwrap();
    source
}

async fn ask(svc: &Service, filter: Option<FamilyFilter>, query: &str) -> FamilyPage {
    svc.list_families(String::new(), 100, filter, None, Some(query.into()), Some(true))
        .await
        .unwrap()
}

async fn found(svc: &Service, query: &str) -> Vec<String> {
    let page = ask(svc, None, query).await;
    assert_eq!(page.facets.unwrap().total, page.items.len() as i64);
    page.items.into_iter().map(|c| c.name).collect()
}

const KNIFE: &str = "Nóż kuchenny";
const BOARD: &str = "Deska XL";

#[tokio::test]
async fn words_are_found_in_every_text_a_shopper_sees_and_nowhere_else() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    shop(&svc).await;
    for (query, want) in [
        ("noz", KNIFE),
        ("NÓŻ", KNIFE),
        ("kuch santoku", KNIFE),
        ("dab", KNIFE),
        ("oak wood", KNIFE),
        ("drewno jesion", KNIFE),
        ("ostrza", KNIFE),
        ("blades", KNIFE),
        ("krojenia", BOARD),
        ("cutting", BOARD),
        ("xl", BOARD),
        ("kitchen", BOARD),
    ] {
        assert_eq!(found(&svc, query).await, [want], "{query}");
    }
    assert_eq!(found(&svc, "kuch").await.len(), 2, "a name and a category");
    assert!(found(&svc, "santoku jesion").await.is_empty(), "words of two variants");
    for none in ["%", "_", ".*", "s%u", "s_ntoku", "'"] {
        let page = ask(&svc, None, none).await;
        assert!(page.items.is_empty(), "{none}");
        assert_eq!(page.suggestion, None, "{none}");
    }
    assert!(found(&svc, "uchenny").await.is_empty(), "not from the middle of a word");
    for hidden in [
        "sekretny",
        "heban",
        "ebony",
        "tajne",
        "classified",
        "schowany",
        "concealed",
        "inactive",
    ] {
        assert!(found(&svc, hidden).await.is_empty(), "{hidden}");
    }
}

#[tokio::test]
async fn the_words_and_the_filter_must_meet_on_one_variant() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = shop(&svc).await;
    let wood = |value: &str| {
        Some(by_axes(vec![AxisFilter {
            axis: "wood".into(),
            values: vec![value.into()],
        }]))
    };
    let page = ask(&svc, wood("oak"), "santoku").await;
    let k1 = id_of(&pool, &source, "k1").await;
    let marks: BTreeMap<&str, bool> = page.items[0]
        .variants
        .iter()
        .map(|v| (v.product_id.as_str(), v.filtered_out))
        .collect();
    assert_eq!(marks.len(), 2, "the card keeps all its variants on sale");
    assert!(marks.iter().all(|(id, out)| *out == (*id != k1)));

    let page = ask(&svc, wood("ash"), "santoku").await;
    assert!(page.items.is_empty());
    assert_eq!(page.suggestion, None, "a well spelled word the filter hides");
    let page = ask(&svc, wood("ash"), "noz").await;
    assert_eq!(page.items.len(), 1, "a word of the family goes with any variant");
}

#[tokio::test]
async fn a_suggestion_finds_something_and_never_names_what_is_hidden() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    shop(&svc).await;
    for (query, want) in [
        ("santokku", "santoku"),
        ("deksa", "deska"),
        ("jeseon", "jesion"),
        ("cuting board", "cutting board"),
        ("noz sentoku", "noz santoku"),
    ] {
        let page = ask(&svc, None, query).await;
        assert!(page.items.is_empty());
        assert_eq!(page.suggestion.as_deref(), Some(want), "{query}");
        assert!(!found(&svc, want).await.is_empty());
    }
    let nowhere = Some(priced(Some(MAX_PRICE), None));
    let page = ask(&svc, nowhere, "santokku").await;
    assert_eq!(
        page.suggestion.as_deref(),
        Some("santoku"),
        "found once the filter is off"
    );
    for none in [
        "sekretnyy",
        "sekretny",
        "hebann",
        "heban",
        "tajna",
        "schowanyy",
        "concealled",
        "santoku jesion",
        "santokku jesion",
        "deska noz",
        "zzzzzzzz",
    ] {
        let page = ask(&svc, None, none).await;
        assert!(page.items.is_empty(), "{none}");
        assert_eq!(page.suggestion, None, "{none}");
    }
    assert_eq!(ask(&svc, None, "santoku").await.suggestion, None);
}

#[tokio::test]
async fn an_operators_name_is_found_beside_the_feeds_once_it_shows() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = shop(&svc).await;
    let names = |pl: &str, en: &str| ShopTexts {
        names: local(pl, en),
        ..ShopTexts::default()
    };
    let board = id_of(&pool, &source, "board").await;
    let family = family_id(&pool, &source, "knives").await;
    svc.save_shop_texts(&board, 0, &names("Blat mistrza", "Butcher block"), "tester")
        .await
        .unwrap();
    for query in ["blat", "butcher", "deska", "cutting", "xl"] {
        assert_eq!(found(&svc, query).await, [BOARD], "{query}");
    }

    // The texts a product brought into the family show only once it is released.
    for (reference, name) in [("future", "Zapowiedz"), ("k1", "Mistrz")] {
        let id = id_of(&pool, &source, reference).await;
        sqlx::query("INSERT INTO store.shop_texts (subject_id, name_pl, updated_by) VALUES ($1, $2, 'tester')")
            .bind(id)
            .bind(name)
            .execute(&pool)
            .await
            .unwrap();
    }
    assert_eq!(found(&svc, "mistrz").await.len(), 2);
    let page = ask(&svc, None, "zapowiedzz").await;
    assert_eq!((page.items.len(), page.suggestion), (0, None));
    svc.save_shop_texts(&family, 0, &names("Ostry", "Sharp"), "tester")
        .await
        .unwrap();
    assert_eq!(found(&svc, "sharp").await, [KNIFE]);
    assert_eq!(found(&svc, "mistrz").await, [BOARD], "a name that no longer shows");
}

#[tokio::test]
async fn families_named_by_the_query_come_first_and_the_walk_gives_each_once() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let mut decls = Vec::new();
    for n in 0..6 {
        let mut d = variant(&format!("t{n}"), &format!("t{n}"), "s", 100 + n % 2);
        d.title = "Dębowa deska".into();
        decls.push(d);
        let mut d = variant(&format!("n{n}"), &format!("n{n}"), "s", 100);
        d.group.as_mut().unwrap().name = format!("Deska dębowa {n}");
        decls.push(d);
    }
    svc.upsert_products(source, decls).await.unwrap();
    let walked = async |sort, limit| {
        let (mut out, mut cursor) = (Vec::new(), String::new());
        loop {
            let query = Some("deb desk".to_string());
            let page = svc.list_families(cursor, limit, None, sort, query, None).await.unwrap();
            out.extend(page.items.into_iter().map(|c| (c.name.starts_with("Group"), c.id)));
            if page.next_cursor.is_empty() {
                return out;
            }
            assert!(page.next_cursor.len() <= MAX_CURSOR_BYTES);
            cursor = page.next_cursor;
        }
    };
    let whole = walked(None, 100).await;
    let mut in_order = whole.clone();
    in_order.sort();
    assert_eq!((whole.len(), &whole), (12, &in_order), "by rank, then id");
    for sort in SORTS {
        let whole = walked(sort, 100).await;
        assert_eq!(whole.iter().collect::<BTreeSet<_>>().len(), 12);
        for limit in [1, 5, 6, 7] {
            assert_eq!(walked(sort, limit).await, whole, "{sort:?} by {limit}");
        }
    }
    let first = async |query: Option<&str>, cursor: &str| {
        svc.list_families(cursor.into(), 1, None, None, query.map(Into::into), None)
            .await
    };
    let cursor = first(Some("deb desk"), "").await.unwrap().next_cursor;
    assert!(first(Some(" DESK dęb"), &cursor).await.is_ok(), "the same words");
    for other in [Some("deb"), Some("deb deska"), Some("%"), Some(" "), None] {
        assert_eq!(refused(first(other, &cursor).await), Status::Invalid, "{other:?}");
    }
    let digest = cursor.split('.').next().unwrap();
    for forged in [
        format!("{digest}.rank.2.{}", whole[0].1),
        format!("{digest}.id.{}", whole[0].1),
    ] {
        assert_eq!(refused(first(Some("deb desk"), &forged).await), Status::Invalid);
    }
}

fn counts(facets: &FamilyFacets, axis: &str) -> Vec<(String, i64)> {
    let of = facets.axes.iter().find(|a| a.axis == axis);
    of.map_or_else(Vec::new, |a| {
        a.values.iter().map(|v| (v.value.clone(), v.families)).collect()
    })
}

fn pairs(want: &[(&str, i64)]) -> Vec<(String, i64)> {
    want.iter().map(|(value, n)| (value.to_string(), *n)).collect()
}

#[tokio::test]
async fn a_facet_ignores_its_own_filter_and_no_other() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let item = |r: &str, group: &str, size: &str, wood: &str, price: i64, category: &str| {
        in_category(with_axis(variant(r, group, size, price), "wood", wood), category)
    };
    let decls = vec![
        item("a1", "a", "s", "oak", 100, "x"),
        item("a2", "a", "m", "oak", 200, "x"),
        item("b1", "b", "s", "ash", 300, "x"),
        item("b2", "b", "l", "oak", 400, "x"),
        item("c1", "c", "s", "oak", 500, "y"),
        in_euro(item("d1", "d", "s", "elm", 600, "y")),
    ];
    feed(&svc, &source, decls, &["a1", "b1", "d1"]).await;
    let facets = async |filter: FamilyFilter| {
        let page = svc
            .list_families(String::new(), 1, Some(filter), SORTS[1], None, Some(true))
            .await
            .unwrap();
        page.facets.unwrap()
    };
    let categories = |f: &FamilyFacets| -> Vec<(String, i64)> {
        assert!(f.categories.iter().all(|c| c.source == source));
        f.categories.iter().map(|c| (c.reference.clone(), c.families)).collect()
    };
    let wood = |value: &str| AxisFilter {
        axis: "wood".into(),
        values: vec![value.into()],
    };

    let all = facets(FamilyFilter::default()).await;
    assert_eq!((all.total, all.in_stock), (4, 3));
    assert_eq!(categories(&all), pairs(&[("x", 2), ("y", 2)]));
    assert_eq!(
        counts(&all, "wood"),
        pairs(&[("oak", 3), ("ash", 1), ("elm", 1)]),
        "families, not variants"
    );
    assert_eq!(counts(&all, "size"), pairs(&[("s", 4), ("l", 1), ("m", 1)]));
    let price = |currency: &str, min, max| PriceFacet {
        currency: currency.into(),
        min,
        max,
    };
    assert_eq!(all.prices, [price("EUR", 600, 600), price("PLN", 100, 500)]);

    let oak = facets(by_axes(vec![wood("oak")])).await;
    assert_eq!((oak.total, oak.in_stock), (3, 1));
    assert_eq!(counts(&oak, "wood"), counts(&all, "wood"), "its own filter");
    assert_eq!(counts(&oak, "size"), pairs(&[("s", 2), ("l", 1), ("m", 1)]));
    assert_eq!(categories(&oak), pairs(&[("x", 2), ("y", 1)]));
    assert_eq!(oak.prices, [price("PLN", 100, 500)]);

    let mut bounded = priced(Some(150), Some(300));
    bounded.axes = vec![wood("oak")];
    let bounded = facets(bounded).await;
    assert_eq!((bounded.total, bounded.in_stock), (1, 0));
    assert_eq!(counts(&bounded, "wood"), pairs(&[("ash", 1), ("oak", 1)]));
    assert_eq!(counts(&bounded, "size"), pairs(&[("m", 1)]));
    assert_eq!(
        bounded.prices,
        [price("PLN", 100, 500)],
        "price ignores its bounds, not the wood"
    );

    let stocked = facets(FamilyFilter {
        in_stock: true,
        categories: vec![CategoryKey {
            source: source.clone(),
            reference: "x".into(),
        }],
        ..FamilyFilter::default()
    })
    .await;
    assert_eq!((stocked.total, stocked.in_stock), (2, 2));
    assert_eq!(
        categories(&stocked),
        pairs(&[("x", 2), ("y", 1)]),
        "stock counts, the category does not"
    );
    assert_eq!(counts(&stocked, "wood"), pairs(&[("ash", 1), ("oak", 1)]));

    let two = facets(by_axes(vec![
        wood("ash"),
        AxisFilter {
            axis: "size".into(),
            values: vec!["l".into()],
        },
    ]))
    .await;
    assert_eq!(two.total, 0);
    assert_eq!(counts(&two, "wood"), pairs(&[("oak", 1)]), "what size l comes in");
    assert_eq!(counts(&two, "size"), pairs(&[("s", 1)]), "what ash comes in");
    assert!(two.prices.is_empty() && two.categories.is_empty());
}

#[tokio::test]
async fn facets_tell_nothing_of_a_hidden_variant_and_carry_the_shown_labels() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    shop(&svc).await;
    for query in [None, Some("noz"), Some("santokku")] {
        let page = svc
            .list_families(String::new(), 100, None, None, query.map(Into::into), Some(true))
            .await
            .unwrap();
        let told = serde_json::to_string(&page).unwrap();
        for hidden in [
            "AAA", "ebony", "Heban", "secret", "Tajne", "Sekretny", "Schowany", "inactive", "future",
        ] {
            assert!(!told.contains(hidden), "{hidden} in the answer to {query:?}");
        }
        let facets = page.facets.unwrap();
        assert_eq!(facets.total, page.items.len() as i64);
    }
    let facets = ask(&svc, None, "noz").await.facets.unwrap();
    let wood = facets.axes.iter().find(|a| a.axis == "wood").unwrap();
    assert_eq!(wood.label, local("Drewno", "Wood"));
    assert_eq!(wood.values[1].label, local("Dąb", "Oak"));
    assert_eq!(facets.categories[0].name, local("Ostrza", "Blades"));
}

#[tokio::test]
async fn values_merge_across_families_under_the_label_of_the_first() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let decls = ["a", "b", "c"]
        .map(|r| wooden(variant(r, r, "s", 1), r, "oak", &format!("Dąb {r}"), "Oak"))
        .to_vec();
    svc.upsert_products(source.clone(), decls).await.unwrap();
    let page = ask(&svc, None, "noz").await;
    let facets = page.facets.unwrap();
    let wood = facets.axes.iter().find(|a| a.axis == "wood").unwrap();
    assert_eq!((wood.values.len(), wood.values[0].families), (1, 3));
    let mut ids = Vec::new();
    for r in ["a", "b", "c"] {
        ids.push((family_id(&pool, &source, r).await, format!("Dąb {r}")));
    }
    ids.sort();
    assert_eq!(wood.values[0].label.pl.as_ref(), Some(&ids[0].1));
}

#[tokio::test]
async fn the_facet_values_are_capped_and_keep_the_chosen_ones() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let over = MAX_FACET_VALUES + 30;
    let mut decls: Vec<ProductDecl> = (0..over)
        .map(|n| variant(&format!("v{n}"), &format!("g{}", n / 50), &format!("s{n:04}"), 1))
        .collect();
    decls.push(variant("twice", "other", "s0229", 1));
    svc.upsert_products(unique("l"), decls).await.unwrap();
    let last = format!("s{:04}", over - 2);
    let chosen = by_axes(vec![AxisFilter {
        axis: "size".into(),
        values: vec![last.clone()],
    }]);
    for (filter, kept) in [(None, false), (Some(chosen), true)] {
        let page = svc
            .list_families(String::new(), 1, filter, None, None, Some(true))
            .await
            .unwrap();
        let sizes = counts(&page.facets.unwrap(), "size");
        assert_eq!(sizes.len(), MAX_FACET_VALUES);
        assert_eq!(sizes[0], ("s0229".to_string(), 2), "the most families first");
        assert_eq!(sizes.iter().any(|(value, _)| *value == last), kept);
    }
}

#[tokio::test]
async fn a_first_page_with_facets_goes_on_without_them() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let decls = (0..5)
        .map(|n| variant(&format!("v{n}"), &format!("g{n}"), "s", n))
        .collect();
    svc.upsert_products(unique("l"), decls).await.unwrap();
    let plain = walk(&svc, 100).await;
    let small = by_axes(vec![AxisFilter {
        axis: "size".into(),
        values: vec!["s".into()],
    }]);
    for filter in [None, Some(FamilyFilter::default()), Some(small)] {
        for turns in [[true, false, true], [false, true, false]] {
            let (mut cards, mut cursor) = (Vec::new(), String::new());
            for facets in turns {
                let page = svc
                    .list_families(cursor, 2, filter.clone(), None, Some("  ".into()), Some(facets))
                    .await
                    .unwrap();
                assert_eq!(page.facets.map(|f| f.total), facets.then_some(5), "asked {facets}");
                cards.extend(page.items);
                cursor = page.next_cursor;
            }
            assert!(cursor.is_empty());
            assert_eq!(cards, plain);
        }
    }
    let page = svc
        .list_families(String::new(), 2, None, None, None, Some(true))
        .await
        .unwrap();
    assert_eq!(
        page.next_cursor, plain[1].id,
        "the cursor of a plain listing stays the id"
    );
}

/// Every kind of field a card has is somewhere in this shop.
async fn full_shop(svc: &Service, pool: &sqlx::PgPool) {
    let source = shop(svc).await;
    let mut decls = Vec::new();
    for n in 0..12i64 {
        let mut d = with_axis(
            variant(&format!("w{n}"), &format!("w{}", n / 3), &format!("s{n}"), 50 * n),
            "wood",
            "oak",
        );
        d.vat_rate_bp = (n % 2 == 0).then_some(2300);
        if n % 3 > 0 {
            d = in_category(d, &format!("c{}", n % 4));
        }
        if n % 5 == 0 {
            d = in_euro(d);
        }
        decls.push(d);
        let mut d = decl(&format!("alone{n}"), 40 * n);
        d.texts.title = local(&format!("Nóż {n}"), "Knife");
        decls.push(d);
    }
    let stocked = ["w0", "w4", "w5", "w9", "alone2", "alone3"];
    feed(svc, &source, decls, &stocked).await;
    let file = fresh_file(svc).await;
    for r in ["w1", "w5", "w8", "alone1", "k2"] {
        let id = id_of(pool, &source, r).await;
        sqlx::query(
            "INSERT INTO store.product_media (product_id, position, sha256, kind, alt_pl) \
             VALUES ($1, 0, $2, 'image', 'Obraz ' || $3)",
        )
        .bind(&id)
        .bind(&file)
        .bind(r)
        .execute(pool)
        .await
        .unwrap();
    }
    for r in ["w2", "w4", "alone3"] {
        sqlx::query(
            "INSERT INTO store.price_claims (product_id, lowest_price, starts_at, ends_at) \
             VALUES ($1, 9999, now() - interval '1 hour', now() + interval '1 hour')",
        )
        .bind(id_of(pool, &source, r).await)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO store.reservations (hold_id, product_id, quantity, expires_at) \
             VALUES ($1, $1, 2, now() + interval '1 hour')",
        )
        .bind(id_of(pool, &source, r).await)
        .execute(pool)
        .await
        .unwrap();
    }
    for (r, stars) in [("w1", 5), ("w2", 2), ("w5", 4), ("alone2", 3)] {
        sqlx::query(
            "INSERT INTO store.review_totals (product_id, revision, stars_1, stars_2, stars_3, stars_4, stars_5) \
             VALUES ($1, 1, 1, 0, 0, 0, $2)",
        )
        .bind(id_of(pool, &source, r).await)
        .bind(stars)
        .execute(pool)
        .await
        .unwrap();
    }
    let texts = ShopTexts {
        names: local("Nasz nóż", "Our knife"),
        tagline: local("Hasło", "Tagline"),
        badge: local("Nowość", "New"),
        tags: vec![local("Tag", "Tag")],
        ..ShopTexts::default()
    };
    for id in [
        id_of(pool, &source, "alone1").await,
        family_id(pool, &source, "w1").await,
    ] {
        svc.save_shop_texts(&id, 0, &texts, "tester").await.unwrap();
    }
}

#[tokio::test]
async fn every_card_of_any_question_is_that_of_the_plain_listing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    full_shop(&svc, &pool).await;
    let plain: BTreeMap<String, FamilyCard> = walk(&svc, 100).await.into_iter().map(|c| (c.id.clone(), c)).collect();
    assert_eq!(plain.len(), 18);
    let has = |what: &dyn Fn(&FamilyCard) -> bool| plain.values().any(what) && !plain.values().all(what);
    assert!(has(&|c| c.image.is_some()) && has(&|c| c.category.is_some()) && has(&|c| !c.tagline.is_empty()));
    assert!(has(&|c| c.rating.is_some()));
    assert!(has(&|c| !c.tags.is_empty()) && has(&|c| !c.badge.is_empty()) && has(&|c| !c.names.is_empty()));
    let of_variant = |what: &dyn Fn(&CardVariant) -> bool| has(&|c| c.variants.iter().any(what));
    assert!(of_variant(&|v| v.reduction.is_some()) && of_variant(&|v| v.vat_rate_bp.is_some()));
    assert!(of_variant(&|v| v.available > 0) && of_variant(&|v| !v.axes.is_empty()));

    let axis = |axis: &str, values: &[&str]| AxisFilter {
        axis: axis.into(),
        values: values.iter().map(|v| v.to_string()).collect(),
    };
    let filters = [
        None,
        Some(priced(None, None)),
        Some(priced(Some(100), Some(400))),
        Some(FamilyFilter {
            in_stock: true,
            ..FamilyFilter::default()
        }),
        Some(by_axes(vec![axis("wood", &["oak"])])),
        Some(by_axes(vec![
            axis("wood", &["oak", "ash"]),
            axis("size", &["s1", "s4", "m"]),
        ])),
        Some(FamilyFilter {
            stars_min: Some(4),
            ..FamilyFilter::default()
        }),
    ];
    let mut compared = 0;
    for filter in &filters {
        for sort in SORTS {
            for query in [
                None,
                Some("noz"),
                Some("w"),
                Some("knife"),
                Some("oak"),
                Some("group w1"),
            ] {
                for limit in [4, 100] {
                    let (mut cursor, mut seen) = (String::new(), BTreeSet::new());
                    loop {
                        let page = svc
                            .list_families(cursor, limit, filter.clone(), sort, query.map(Into::into), Some(true))
                            .await
                            .unwrap();
                        for mut card in page.items {
                            assert!(card.variants.iter().any(|v| !v.filtered_out));
                            card.variants.iter_mut().for_each(|v| v.filtered_out = false);
                            assert_eq!(card, plain[&card.id], "{filter:?} {sort:?} {query:?}");
                            assert!(seen.insert(card.id));
                        }
                        cursor = page.next_cursor;
                        if cursor.is_empty() {
                            assert_eq!(page.facets.unwrap().total, seen.len() as i64, "{filter:?} {query:?}");
                            break;
                        }
                    }
                    compared += seen.len();
                }
            }
        }
    }
    assert!(compared > 1000, "{compared} cards");
}
