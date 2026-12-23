use std::time::{Duration, Instant};

use opsapi::{Error, Status};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::{family_id, in_group};
use crate::family_reads_tests::{retire_everything, walk};
use crate::listing::{Question, MAX_READS};
use crate::listing_read::Ask;
use crate::media_route::tests::pool_of;
use crate::order_tests::level;
use crate::service::share_of;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::Service;

pub(crate) const SORTS: [Option<FamilySort>; 4] = [
    None,
    Some(FamilySort::PriceAsc),
    Some(FamilySort::PriceDesc),
    Some(FamilySort::Rating),
];

pub(crate) fn variant(external_ref: &str, group: &str, size: &str, price: i64) -> ProductDecl {
    let mut d = in_group(external_ref, group, size);
    d.offer.price = price;
    d
}

pub(crate) fn in_euro(mut d: ProductDecl) -> ProductDecl {
    d.offer.currency = "EUR".into();
    d
}

pub(crate) fn with_axis(mut d: ProductDecl, axis: &str, value: &str) -> ProductDecl {
    d.axes.push(AxisValue {
        axis: axis.into(),
        value: value.into(),
        axis_label: LocalText::default(),
        value_label: LocalText::default(),
    });
    d
}

pub(crate) fn in_category(mut d: ProductDecl, reference: &str) -> ProductDecl {
    d.category = Some(Category {
        reference: reference.into(),
        name: LocalText::default(),
    });
    d
}

pub(crate) fn axis(axis: &str, values: &[&str]) -> AxisFilter {
    AxisFilter {
        axis: axis.into(),
        values: values.iter().map(|v| v.to_string()).collect(),
    }
}

pub(crate) fn by_axes(axes: Vec<AxisFilter>) -> FamilyFilter {
    FamilyFilter {
        axes,
        ..FamilyFilter::default()
    }
}

pub(crate) fn priced(min: Option<i64>, max: Option<i64>) -> FamilyFilter {
    FamilyFilter {
        currency: Some("PLN".into()),
        price_min: min,
        price_max: max,
        ..FamilyFilter::default()
    }
}

/// The names of the families of every page.
async fn names(svc: &Service, filter: &FamilyFilter, sort: Option<FamilySort>, limit: i64) -> Vec<String> {
    let (mut out, mut cursor) = (Vec::new(), String::new());
    loop {
        let page = svc
            .list_families(cursor, limit, Some(filter.clone()), sort, None, None)
            .await
            .unwrap();
        assert!(page.items.len() as i64 <= limit);
        assert!(page.next_cursor.len() <= MAX_CURSOR_BYTES);
        out.extend(page.items.into_iter().map(|c| c.name.replace("Group ", "")));
        if page.next_cursor.is_empty() {
            return out;
        }
        cursor = page.next_cursor;
    }
}

async fn sorted_names(svc: &Service, filter: &FamilyFilter) -> Vec<String> {
    let mut found = names(svc, filter, None, 100).await;
    found.sort();
    found
}

pub(crate) async fn feed(svc: &Service, source: &str, decls: Vec<ProductDecl>, in_stock: &[&str]) {
    svc.upsert_products(source.into(), decls).await.unwrap();
    let levels = in_stock.iter().map(|r| level(r, 5, 1)).collect();
    svc.set_stock(source.into(), levels, Vec::new()).await.unwrap();
}

pub(crate) fn refused<T>(answer: Result<T, Error>) -> Status {
    answer.err().expect("a refusal").status
}

#[tokio::test]
async fn the_bulk_stock_is_that_of_the_function_for_every_product() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let refs = ["plain", "held", "sold", "oversold", "unstocked"];
    let decls = refs.iter().map(|r| decl(r, 100)).collect();
    svc.upsert_products(source.clone(), decls).await.unwrap();
    let levels = refs[..4].iter().map(|r| level(r, 10, 1)).collect();
    svc.set_stock(source.clone(), levels, Vec::new()).await.unwrap();
    let mut ids = Vec::new();
    for r in refs {
        ids.push(id_of(&pool, &source, r).await);
    }
    for (product, quantity, live) in [(1, 2, true), (1, 3, true), (1, 4, false), (2, 1, true)] {
        sqlx::query(
            "INSERT INTO store.reservations (hold_id, product_id, quantity, expires_at) \
             VALUES ($1, $2, $3, now() + CASE WHEN $4 THEN interval '1 hour' ELSE interval '-1 hour' END)",
        )
        .bind(unique("hold-"))
        .bind(&ids[product])
        .bind(quantity as i64)
        .bind(live)
        .execute(&pool)
        .await
        .unwrap();
    }
    let order = unique("o");
    sqlx::query(
        "INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
         VALUES ($1, 'u', $1, $2, 'paid', 'PLN', 0, now())",
    )
    .bind(&order)
    .bind(&source)
    .execute(&pool)
    .await
    .unwrap();
    for (idx, (product, quantity, committed)) in [(2, 3, true), (2, 2, true), (2, 4, false), (3, 12, true)]
        .into_iter()
        .enumerate()
    {
        sqlx::query(
            "INSERT INTO store.order_lines \
                    (order_id, idx, product_id, kind, external_ref, title, quantity, unit_price, committed) \
             VALUES ($1, $2, $3, 'physical', 'r', 't', $4, 0, $5)",
        )
        .bind(&order)
        .bind(idx as i32)
        .bind(&ids[product])
        .bind(quantity as i64)
        .bind(committed)
        .execute(&pool)
        .await
        .unwrap();
    }

    const DIFFERENT: &str = concat!(
        "SELECT p.id FROM store.products p ",
        bulk_stock_join!(),
        "WHERE ",
        bulk_available!(),
        " IS DISTINCT FROM store.available(p.id)"
    );
    let different: Vec<String> = sqlx::query_scalar(DIFFERENT).fetch_all(&pool).await.unwrap();
    assert!(different.is_empty(), "{different:?}");

    for sort in SORTS {
        let cards = svc
            .list_families(String::new(), 100, None, sort, None, None)
            .await
            .unwrap()
            .items;
        let shown: Vec<i64> = ids
            .iter()
            .map(|id| cards.iter().find(|c| c.id == *id).unwrap().variants[0].available)
            .collect();
        assert_eq!(shown, [10, 5, 4, 0, 0], "{sort:?}");
    }
    let in_stock = FamilyFilter {
        in_stock: true,
        ..FamilyFilter::default()
    };
    assert_eq!(names(&svc, &in_stock, None, 100).await.len(), 3);
}

#[tokio::test]
async fn one_variant_must_satisfy_every_variant_filter() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let decls = vec![
        with_axis(variant("a1", "apart", "s", 100), "wood", "oak"),
        with_axis(variant("a2", "apart", "m", 500), "wood", "ash"),
        with_axis(variant("t1", "together", "s", 500), "wood", "ash"),
        with_axis(variant("t2", "together", "l", 900), "wood", "elm"),
    ];
    feed(&svc, &source, decls, &["a2", "t1"]).await;

    let small = || axis("size", &["s"]);
    let costly = FamilyFilter {
        axes: vec![small()],
        ..priced(Some(400), Some(600))
    };
    assert_eq!(names(&svc, &costly, None, 100).await, ["together"], "axis and price");
    let stocked = FamilyFilter {
        in_stock: true,
        ..by_axes(vec![small()])
    };
    assert_eq!(names(&svc, &stocked, None, 100).await, ["together"], "axis and stock");
    let both_axes = by_axes(vec![small(), axis("wood", &["ash"])]);
    assert_eq!(names(&svc, &both_axes, None, 100).await, ["together"], "two axes");

    let either = by_axes(vec![axis("size", &["m", "l"])]);
    assert_eq!(
        sorted_names(&svc, &either).await,
        ["apart", "together"],
        "values of one axis"
    );
    let split = by_axes(vec![axis("size", &["m"]), axis("size", &["l"])]);
    assert_eq!(
        sorted_names(&svc, &split).await,
        ["apart", "together"],
        "one axis named twice"
    );
    let none = by_axes(vec![axis("colour", &["s"])]);
    assert!(names(&svc, &none, None, 100).await.is_empty(), "an axis nothing has");
    let bounds = priced(Some(900), Some(900));
    assert_eq!(
        names(&svc, &bounds, None, 100).await,
        ["together"],
        "bounds are included"
    );

    let page = svc
        .list_families(String::new(), 100, Some(costly), None, None, None)
        .await
        .unwrap();
    assert_eq!(page.items[0].variants.len(), 2, "a card keeps all its variants on sale");
}

#[tokio::test]
async fn a_category_is_that_of_the_card_within_its_source() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let (source, other) = (unique("l"), unique("l"));
    let decls = vec![
        in_category(variant("k", "knives", "s", 1), "knives"),
        in_category(variant("b", "boards", "s", 1), "boards"),
        variant("n", "bare", "s", 1),
        in_category(variant("m1", "mixed", "s", 1), "x"),
        in_category(variant("m2", "mixed", "m", 1), "y"),
    ];
    svc.upsert_products(source.clone(), decls).await.unwrap();
    let elsewhere = in_category(variant("k", "elsewhere", "s", 1), "knives");
    svc.upsert_products(other.clone(), vec![elsewhere]).await.unwrap();
    let of = |keys: &[(&str, &str)]| FamilyFilter {
        categories: keys
            .iter()
            .map(|(source, reference)| CategoryKey {
                source: source.to_string(),
                reference: reference.to_string(),
            })
            .collect(),
        ..FamilyFilter::default()
    };

    assert_eq!(sorted_names(&svc, &of(&[(&source, "knives")])).await, ["knives"]);
    let two = of(&[(&source, "knives"), (&source, "boards")]);
    assert_eq!(sorted_names(&svc, &two).await, ["boards", "knives"]);
    assert_eq!(sorted_names(&svc, &of(&[(&other, "knives")])).await, ["elsewhere"]);

    let card = walk(&svc, 100)
        .await
        .into_iter()
        .find(|c| c.name == "Group mixed")
        .unwrap();
    for reference in ["x", "y"] {
        let shown = card.category.as_ref().unwrap().reference == reference;
        let found = !names(&svc, &of(&[(&source, reference)]), None, 100).await.is_empty();
        assert_eq!(found, shown, "{reference}");
    }
}

/// `cheap` costs 100 in stock; `trap` has a sold-out variant at 50 and one in stock at 300; `gone` is
/// sold out at 200; `two` is sold in euro and zloty, `half` too, but in euro sold out.
async fn price_shop(svc: &Service) -> String {
    let source = unique("l");
    let decls = vec![
        variant("c", "cheap", "s", 100),
        variant("t1", "trap", "s", 50),
        variant("t2", "trap", "m", 300),
        variant("g", "gone", "s", 200),
        in_euro(variant("w1", "two", "s", 700)),
        in_euro(variant("w2", "two", "m", 900)),
        variant("w3", "two", "l", 10),
        in_euro(variant("e", "euro", "s", 800)),
        in_euro(variant("h1", "half", "s", 1)),
        variant("h2", "half", "m", 400),
    ];
    feed(svc, &source, decls, &["c", "t2", "w1", "w2", "w3", "e", "h2"]).await;
    source
}

#[tokio::test]
async fn a_price_order_goes_by_currency_then_by_the_from_price() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    price_shop(&svc).await;
    let all = FamilyFilter::default();
    let (asc, desc) = (Some(FamilySort::PriceAsc), Some(FamilySort::PriceDesc));
    let up = ["two", "euro", "cheap", "gone", "trap", "half"];
    let down = ["euro", "two", "half", "trap", "gone", "cheap"];
    assert_eq!(names(&svc, &all, asc, 100).await, up);
    assert_eq!(names(&svc, &all, desc, 100).await, down);

    let zloty = priced(None, None);
    let up = ["two", "cheap", "gone", "trap", "half"];
    assert_eq!(
        names(&svc, &zloty, asc, 100).await,
        up,
        "the filter's currency places a family"
    );
    let sold_out_match = priced(None, Some(60));
    assert_eq!(names(&svc, &sold_out_match, asc, 100).await, ["two", "trap"]);
}

#[tokio::test]
async fn walking_the_pages_of_any_question_gives_each_match_once() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = price_shop(&svc).await;
    let same_price = (0..5)
        .map(|n| variant(&format!("p{n}"), &format!("same{n}"), "s", 100))
        .collect();
    svc.upsert_products(source, same_price).await.unwrap();
    let in_stock = FamilyFilter {
        in_stock: true,
        ..FamilyFilter::default()
    };
    for (filter, count) in [
        (FamilyFilter::default(), 11),
        (in_stock, 5),
        (priced(Some(100), Some(300)), 8),
        (by_axes(vec![axis("size", &["m", "l"])]), 3),
    ] {
        for sort in SORTS {
            let whole = names(&svc, &filter, sort, 100).await;
            let distinct: std::collections::BTreeSet<&String> = whole.iter().collect();
            assert_eq!((whole.len(), distinct.len()), (count, count), "{filter:?} {sort:?}");
            for limit in [1, 2, 3, count as i64] {
                assert_eq!(
                    names(&svc, &filter, sort, limit).await,
                    whole,
                    "{filter:?} {sort:?} by {limit}"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_variant_off_sale_places_and_matches_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let hidden = |r: &str, currency: &str| {
        let mut d = in_category(with_axis(variant(r, "mixed", r, 1), "wood", "secret"), "secret");
        d.offer.currency = currency.into();
        d
    };
    let mut inactive = hidden("inactive", "AAA");
    inactive.offer.active = false;
    let mut past = hidden("past", "PLN");
    past.offer.available_until = Some("2000-01-01T00:00:00Z".into());
    let mut future = hidden("future", "PLN");
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let decls = vec![
        variant("shown", "mixed", "s", 500),
        inactive,
        past,
        future,
        hidden("retired", "AAA"),
        variant("cheaper", "cheaper", "s", 400),
    ];
    feed(
        &svc,
        &source,
        decls,
        &["shown", "inactive", "past", "future", "retired", "cheaper"],
    )
    .await;
    svc.retire(source.clone(), "retired".into()).await.unwrap();

    let all = FamilyFilter::default();
    let up = names(&svc, &all, Some(FamilySort::PriceAsc), 100).await;
    assert_eq!(up, ["cheaper", "mixed"]);
    let secret = FamilyFilter {
        categories: vec![CategoryKey {
            source,
            reference: "secret".into(),
        }],
        ..FamilyFilter::default()
    };
    let foreign = FamilyFilter {
        currency: Some("AAA".into()),
        ..FamilyFilter::default()
    };
    for filter in [
        secret,
        foreign,
        priced(None, Some(1)),
        by_axes(vec![axis("wood", &["secret"])]),
    ] {
        for sort in SORTS {
            assert!(names(&svc, &filter, sort, 100).await.is_empty(), "{filter:?}");
        }
    }
}

#[tokio::test]
async fn a_cursor_of_another_question_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    price_shop(&svc).await;
    let sizes = |values: &[&str]| Some(by_axes(vec![axis("size", values)]));
    let questions = [
        (None, None),
        (None, SORTS[1]),
        (None, SORTS[2]),
        (sizes(&["s", "m"]), None),
        (sizes(&["s", "m"]), SORTS[1]),
        (sizes(&["s", "l"]), SORTS[1]),
        (Some(priced(None, None)), None),
        (Some(priced(Some(0), None)), None),
        (Some(priced(None, Some(0))), None),
    ];
    let mut cursors = Vec::new();
    for (filter, sort) in questions.iter().take(7) {
        let page = svc
            .list_families(String::new(), 1, filter.clone(), *sort, None, None)
            .await
            .unwrap();
        assert!(!page.next_cursor.is_empty());
        cursors.push(page.next_cursor);
    }
    for (asked, cursor) in cursors.iter().enumerate() {
        for (n, (filter, sort)) in questions.iter().enumerate() {
            let answer = svc
                .list_families(cursor.clone(), 1, filter.clone(), *sort, None, None)
                .await;
            if n == asked {
                assert_eq!(answer.unwrap().items.len(), 1);
            } else {
                assert_eq!(refused(answer), Status::Invalid, "the cursor of {asked} asked with {n}");
            }
        }
    }

    let respelled = sizes(&["m", "s", "m"]);
    assert!(svc
        .list_families(cursors[3].clone(), 1, respelled, None, None, None)
        .await
        .is_ok());
    let digest = cursors[1].split('.').next().unwrap();
    let id = "00000000-0000-4000-8000-000000000000";
    for forged in [
        format!("{digest}.asc.PLN.x.{id}"),
        format!("{digest}.asc.pln.1.{id}"),
        format!("{digest}.asc.PLN.1.nobody"),
        format!("{digest}.desc.PLN.1.{id}"),
        format!("{digest}.id.{id}"),
        "x".repeat(MAX_CURSOR_BYTES + 1),
    ] {
        let answer = svc.list_families(forged.clone(), 1, None, SORTS[1], None, None).await;
        assert_eq!(refused(answer), Status::Invalid, "{forged}");
    }
}

#[tokio::test]
async fn an_empty_filter_is_the_plain_listing() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    price_shop(&svc).await;
    let plain = svc
        .list_families(String::new(), 2, None, None, None, None)
        .await
        .unwrap();
    assert_eq!(plain.next_cursor, plain.items[1].id, "the cursor stays the family's id");
    let empty = Some(FamilyFilter::default());
    let asked = svc
        .list_families(String::new(), 2, empty, None, None, None)
        .await
        .unwrap();
    assert_eq!(asked, plain);

    let whole = walk(&svc, 100).await;
    let mut by_price = svc
        .list_families(String::new(), 100, None, SORTS[1], None, None)
        .await
        .unwrap()
        .items;
    by_price.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(by_price, whole, "both statements answer the same cards");
}

fn ask(limit: usize) -> Ask {
    Ask {
        question: Question::new(None, SORTS[1], None).unwrap(),
        query: None,
        after: None,
        limit,
        facets: false,
    }
}

#[tokio::test]
async fn a_family_withdrawn_between_the_two_reads_leaves_the_page_and_the_walk_goes_on() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    let mut decls: Vec<ProductDecl> = (1..=4)
        .map(|n| variant(&format!("v{n}"), &format!("f{n}"), "s", n))
        .collect();
    decls.push(decl("alone", 5));
    decls.push(decl("last", 6));
    svc.upsert_products(source.clone(), decls).await.unwrap();

    let (found, _turn) = svc.find_families(ask(2)).await.unwrap();
    assert_eq!(found.families.len(), 2);
    svc.retire(source.clone(), "v2".into()).await.unwrap();
    let page = svc.found_page(found).await.unwrap();
    let shown: Vec<&str> = page.items.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(shown, ["Group f1"]);
    let next = svc
        .list_families(page.next_cursor, 100, None, SORTS[1], None, None)
        .await
        .unwrap();
    let shown: Vec<&str> = next.items.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(shown, ["Group f3", "Group f4", "Product alone", "Product last"]);

    let (found, _turn) = svc.find_families(ask(100)).await.unwrap();
    let alone = id_of(&pool, &source, "alone").await;
    assert!(found.families.iter().any(|f| f.id == alone));
    svc.upsert_products(source.clone(), vec![variant("alone", "f1", "m", 5)])
        .await
        .unwrap();
    let page = svc.found_page(found).await.unwrap();
    assert!(
        page.items.iter().all(|c| c.id != alone),
        "a product that joined a family is no card"
    );
    let f1 = family_id(&pool, &source, "f1").await;
    let variants = |page: &FamilyPage| page.items.iter().find(|c| c.id == f1).unwrap().variants.len();
    assert_eq!(variants(&page), 1, "the variants are those of the first read");
    let next = svc
        .list_families(String::new(), 100, None, SORTS[1], None, None)
        .await
        .unwrap();
    assert_eq!(variants(&next), 2, "the next request shows the one that joined");
}

#[tokio::test]
async fn a_card_shows_price_stock_and_reduction_of_one_moment() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    let source = unique("l");
    feed(
        &svc,
        &source,
        vec![variant("v", "f", "s", 500), variant("w", "f", "m", 900)],
        &["v"],
    )
    .await;
    let before = walk(&svc, 100).await;

    let (found, _turn) = svc.find_families(ask(100)).await.unwrap();
    svc.upsert_products(source.clone(), vec![variant("v", "f", "s", 100)])
        .await
        .unwrap();
    svc.set_stock(source.clone(), vec![level("v", 1, 2)], Vec::new())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO store.price_claims (product_id, lowest_price, starts_at, ends_at) \
         VALUES ($1, 500, now() - interval '1 hour', now() + interval '1 hour') \
         ON CONFLICT (product_id) DO UPDATE SET lowest_price = 500, starts_at = EXCLUDED.starts_at, ends_at = EXCLUDED.ends_at",
    )
    .bind(id_of(&pool, &source, "v").await)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(svc.found_page(found).await.unwrap().items, before);
    let after = walk(&svc, 100).await;
    assert_ne!(after, before);

    svc.retire(source.clone(), "w".into()).await.unwrap();
    let (found, _turn) = svc.find_families(ask(100)).await.unwrap();
    let cards = svc.found_page(found).await.unwrap().items;
    assert_eq!(
        cards[0].variants.len(),
        1,
        "one withdrawn before the first read is gone"
    );
}

#[tokio::test]
async fn questions_leave_a_connection_of_the_pool_free() {
    let Some(pool) = test_pool().await else { return };
    for (max, reads) in [(1, 1), (2, 1), (3, 2), (4, 3), (20, 3)] {
        assert_eq!(share_of(&pool_of(max, &pool), MAX_READS), reads, "a pool of {max}");
    }
}

/// Six questions at once while a table lock holds every read on its connection: `reads` of them reach
/// the database, the others are answered as unavailable, and other work still gets a connection.
async fn stuck_questions(pool: &PgPool, connections: u32, reads: usize) {
    // Other tests of the crate may wait on the same table.
    let name = unique("questions-");
    let options = (*pool.connect_options()).clone().application_name(&name);
    let small = PgPoolOptions::new()
        .max_connections(connections)
        .connect_lazy_with(options);
    let svc = std::sync::Arc::new(Service::new(small.clone(), std::sync::Arc::new(bus::Bus::new()), None));
    let mut lock = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE store.stock_levels IN ACCESS EXCLUSIVE MODE")
        .execute(&mut *lock)
        .await
        .unwrap();
    let asked: Vec<_> = (0..6)
        .map(|_| {
            let svc = svc.clone();
            tokio::spawn(async move { svc.list_families(String::new(), 1, None, SORTS[1], None, None).await })
        })
        .collect();
    let waiting = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM pg_locks l JOIN pg_stat_activity a USING (pid) \
              WHERE NOT l.granted AND l.relation = 'store.stock_levels'::regclass AND a.application_name = $1",
        )
        .bind(&name)
        .fetch_one(pool)
        .await
        .unwrap()
    };
    let give_up = Instant::now() + Duration::from_secs(10);
    while asked.iter().filter(|a| a.is_finished()).count() < 6 - reads && Instant::now() < give_up {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let stuck = waiting().await;
    let other = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&small).await;
    lock.rollback().await.unwrap();

    assert_eq!(stuck, reads as i64);
    assert_eq!(other.expect("another query gets a connection"), 1);
    let mut busy = 0;
    for answer in asked {
        if let Err(e) = answer.await.unwrap() {
            assert_eq!(e.status, Status::Unavailable);
            busy += 1;
        }
    }
    assert_eq!(busy, 6 - reads);
    let after = svc.list_families(String::new(), 1, None, SORTS[1], None, None).await;
    assert!(after.is_ok(), "a turn comes back");
}

#[tokio::test(flavor = "multi_thread")]
async fn at_most_three_questions_are_read_at_once_and_one_in_a_pool_of_two() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    stuck_questions(&pool, 10, 3).await;
    stuck_questions(&pool, 2, 1).await;
}

#[test]
fn a_filter_outside_the_contract_is_refused() {
    let category = |source: &str, reference: &str| FamilyFilter {
        categories: vec![CategoryKey {
            source: source.into(),
            reference: reference.into(),
        }],
        ..FamilyFilter::default()
    };
    let currency = |code: &str| FamilyFilter {
        currency: Some(code.into()),
        ..FamilyFilter::default()
    };
    let no_currency = |mut f: FamilyFilter| {
        f.currency = None;
        f
    };
    let many = |n: usize| by_axes(vec![axis("size", &vec!["s"; n])]);
    let mut spread = many(MAX_FILTER_VALUES - 1);
    spread.categories = category("erp", "c").categories;
    let mut over = spread.clone();
    over.axes.push(axis("wood", &["oak"]));
    for (what, filter) in [
        ("empty source", category("", "c")),
        ("empty reference", category("erp", "")),
        ("control character", category("erp", "a\n")),
        ("lower case currency", currency("pln")),
        ("long currency", currency("PLNN")),
        ("no currency for a lower bound", no_currency(priced(Some(1), None))),
        ("no currency for an upper bound", no_currency(priced(None, Some(1)))),
        ("negative bound", priced(Some(-1), None)),
        ("bound over the cap", priced(None, Some(MAX_PRICE + 1))),
        ("bounds that cross", priced(Some(2), Some(1))),
        ("axis without values", by_axes(vec![axis("size", &[])])),
        ("empty axis", by_axes(vec![axis("", &["s"])])),
        ("empty value", by_axes(vec![axis("size", &[""])])),
        ("too many values", many(MAX_FILTER_VALUES + 1)),
        ("too many values together", over),
        ("too many axes", by_axes(vec![axis("size", &[]); MAX_FILTER_VALUES + 1])),
    ] {
        assert_eq!(
            refused(Question::new(Some(filter), None, None)),
            Status::Invalid,
            "{what}"
        );
    }
    for ok in [
        spread,
        many(MAX_FILTER_VALUES),
        priced(Some(0), Some(MAX_PRICE)),
        currency("EUR"),
    ] {
        assert!(Question::new(Some(ok), None, None).is_ok());
    }
}

#[test]
fn every_text_is_refused_right_above_its_cap() {
    for (field, cap) in [
        ("filter.categories.source", MAX_SOURCE_BYTES),
        ("filter.categories.reference", MAX_CATEGORY_REF_BYTES),
        ("filter.axes.axis", MAX_AXIS_BYTES),
        ("filter.axes.values", MAX_AXIS_VALUE_BYTES),
        ("query", MAX_QUERY_BYTES),
    ] {
        let refused = |len| crate::conformance::conformance_list_families_rejected(field, len);
        assert!(!refused(cap) && refused(cap + 1), "{field}");
    }
}
