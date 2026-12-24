use std::sync::{Arc, Mutex};

use opsapi::Status;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::families_tests::{both, family_id, in_group};
use crate::media::tests::b64;
use crate::media_route::path_of;
use crate::media_types::tests::png_with;
use crate::order_tests::{level, line};
use crate::product_sets::tests::{add, settings};
use crate::product_sets::SetSettings;
use crate::shop_texts::ShopTexts;
use crate::tests::{decl, drop_database, id_of, own_database, service};
use crate::Service;

struct Shop {
    svc: Arc<Service>,
    pool: PgPool,
}

impl Shop {
    async fn new(pool: &PgPool) -> Shop {
        Shop {
            svc: service(pool).await,
            pool: pool.clone(),
        }
    }

    async fn stock_of(&self, source: &str, product: ProductDecl, stock: i64) -> String {
        let external_ref = product.external_ref.clone();
        self.svc.upsert_products(source.into(), vec![product]).await.unwrap();
        let levels = vec![level(&external_ref, stock, 1)];
        self.svc.set_stock(source.into(), levels, Vec::new()).await.unwrap();
        id_of(&self.pool, source, &external_ref).await
    }

    /// A product standing alone, in stock.
    async fn alone(&self, external_ref: &str, price: i64) -> String {
        self.stock_of("feed", decl(external_ref, price), 5).await
    }

    /// A member of the family `group`, in stock.
    async fn member(&self, external_ref: &str, group: &str) -> String {
        self.stock_of("feed", in_group(external_ref, group, external_ref), 5)
            .await
    }

    async fn sets(&self, id: &str) -> Vec<FamilySet> {
        self.svc.get_family(id.into()).await.unwrap().sets
    }

    async fn set_ids(&self, id: &str) -> Vec<String> {
        self.sets(id).await.into_iter().map(|s| s.id).collect()
    }
}

/// The products of each part.
fn parts(set: &FamilySet) -> Vec<Vec<&String>> {
    set.parts
        .iter()
        .map(|part| part.products.iter().map(|p| &p.product_id).collect())
        .collect()
}

fn sorted<const N: usize>(mut ids: [&String; N]) -> Vec<&String> {
    ids.sort();
    ids.into()
}

#[tokio::test]
async fn a_set_shows_each_product_as_the_family_reads_do_at_the_price_of_a_quote() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let mut small = in_group("small", "knives", "s");
    small.offer.price = 1_005;
    small.axes[0].value_label = both("Small");
    let axes = small.axes.clone();
    let small = shop.stock_of("feed", small, 2).await;
    let mut large = in_group("large", "knives", "l");
    large.offer.price = 333;
    let large = shop.stock_of("feed", large, 1).await;
    let mut stone = decl("stone", 995);
    stone.texts.title = both("Whetstone");
    let title = stone.title.clone();
    let stone = shop.stock_of("feed", stone, 7).await;
    let mut media = Vec::new();
    for (name, alt) in [("one", both("Front")), ("two", both("Back"))] {
        let sha256 = shop
            .svc
            .upload_media(b64(&png_with(name.as_bytes())))
            .await
            .unwrap()
            .sha256;
        media.push(MediaDecl { sha256, alt });
    }
    let image = CardImage {
        path: path_of(&media[0].sha256),
        alt: both("Front"),
    };
    let shown = shop.svc.replace_media("feed".into(), "stone".into(), media).await;
    assert_eq!(shown.unwrap(), MediaListOutcome::Replaced);
    let knives = family_id(&pool, "feed", "knives").await;
    let words = ShopTexts {
        names: both("Kitchen knife"),
        ..ShopTexts::default()
    };
    shop.svc.save_shop_texts(&knives, 0, &words, "tester").await.unwrap();
    let id = add(&shop.svc, &settings(10, &[&[&small, &large], &[&stone]])).await;

    let knife = |product_id: &String, axes: Vec<AxisValue>, price, set_price, available| FamilySetProduct {
        product_id: product_id.clone(),
        family_id: knives.clone(),
        name: "Group knives".into(),
        names: both("Kitchen knife"),
        axes,
        image: None,
        price,
        set_price,
        available,
    };
    let mut large_axes = axes.clone();
    large_axes[0].value = "l".into();
    large_axes[0].value_label = LocalText::default();
    let mut choice = vec![
        knife(&small, axes, 1_005, 904, 2),
        knife(&large, large_axes, 333, 300, 1),
    ];
    choice.sort_by(|a, b| a.product_id.cmp(&b.product_id));
    let whetstone = FamilySetProduct {
        product_id: stone.clone(),
        family_id: stone.clone(),
        name: title,
        names: both("Whetstone"),
        axes: Vec::new(),
        image: Some(image),
        price: 995,
        set_price: 895,
        available: 7,
    };
    let want = FamilySet {
        id,
        name: LocalText {
            pl: Some("Nóż i ostrzałka".into()),
            en: Some("Knife and sharpener".into()),
        },
        text: LocalText {
            pl: Some("Taniej razem".into()),
            en: Some("Cheaper together".into()),
        },
        percent: 10,
        currency: "PLN".into(),
        parts: vec![
            FamilySetPart {
                products: choice.clone(),
            },
            FamilySetPart {
                products: vec![whetstone.clone()],
            },
        ],
    };
    for of in [&knives, &small, &stone] {
        assert_eq!(shop.sets(of).await, std::slice::from_ref(&want), "asked by {of}");
    }
    for knife in &choice {
        let cart = vec![line(&knife.product_id, 1), line(&stone, 1)];
        let quote = shop.svc.quote_cart(cart, None, None).await.unwrap();
        let paid: Vec<i64> = quote.lines.iter().map(|l| l.unit_price).collect();
        assert_eq!(paid, [knife.set_price, whetstone.set_price]);
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_set_that_cannot_be_bought_whole_now_is_not_offered() {
    const MARK: &str = "unreleased";
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let knife = shop.alone("knife", 1_000).await;
    let stone = shop.alone("stone", 500).await;
    let mut inactive = in_group(MARK, MARK, MARK);
    inactive.title = MARK.into();
    inactive.offer.active = false;
    let mut future = in_group("future", MARK, "f");
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    let mut euro = decl("euro", 500);
    euro.offer.currency = "EUR".into();
    let missing = [
        shop.stock_of("feed", inactive, 5).await,
        shop.stock_of("feed", future, 5).await,
        shop.stock_of("feed", decl("retired", 500), 5).await,
        shop.stock_of("feed", decl("sold-out", 500), 0).await,
        shop.stock_of("feed", euro, 5).await,
        shop.stock_of("other", decl("elsewhere", 500), 5).await,
    ];
    shop.svc.retire("feed".into(), "retired".into()).await.unwrap();
    for other in &missing {
        add(&shop.svc, &settings(20, &[&[&knife], &[other]])).await;
    }
    // In each of these the family's own product is the one that cannot be bought.
    for own in &missing[..4] {
        add(&shop.svc, &settings(20, &[&[own, &knife], &[&stone]])).await;
        assert!(shop.sets(own).await.is_empty(), "{own}");
    }
    let whole = settings(5, &[&[&knife], &[&stone]]);
    for (starts_at, ends_at, active) in [
        (None, Some("2020-01-01T00:00:00Z"), true),
        (Some("2999-01-01T00:00:00Z"), None, true),
        (None, None, false),
    ] {
        let not_now = SetSettings {
            starts_at: starts_at.map(Into::into),
            ends_at: ends_at.map(Into::into),
            active,
            ..whole.clone()
        };
        add(&shop.svc, &not_now).await;
    }
    let free = [shop.alone("free", 0).await, shop.alone("gift", 0).await];
    add(&shop.svc, &settings(50, &[&[&free[0]], &[&free[1]]])).await;
    assert!(shop.sets(&free[0]).await.is_empty(), "it takes nothing off");

    let every: Vec<&String> = missing.iter().chain([&stone]).collect();
    sqlx::query("UPDATE store.product_sets SET active = false")
        .execute(&pool)
        .await
        .unwrap();
    let id = add(&shop.svc, &settings(5, &[&[&knife], &every])).await;
    let view = shop.svc.get_family(knife.clone()).await.unwrap();
    let [set] = view.sets.as_slice() else {
        panic!("one set, not {:?}", view.sets)
    };
    assert_eq!((&set.id, parts(set)), (&id, vec![vec![&knife], vec![&stone]]));
    let answer = serde_json::to_string(&view).unwrap();
    for hidden in missing.iter().map(String::as_str).chain([MARK]) {
        assert!(!answer.contains(hidden), "{hidden} in {answer}");
    }

    let taken = vec![level("stone", 0, 2)];
    shop.svc.set_stock("feed".into(), taken, Vec::new()).await.unwrap();
    assert!(shop.sets(&knife).await.is_empty(), "the last stone is gone");
    let unknown = shop.svc.get_family("00000000-0000-4000-8000-000000000000".into()).await;
    assert_eq!(unknown.unwrap_err().status, Status::NotFound);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_set_in_two_currencies_is_offered_in_that_of_the_familys_first_product() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let mut ids = Vec::new();
    for (external_ref, group, currency) in [
        ("a", Some("g"), "PLN"),
        ("b", Some("g"), "EUR"),
        ("c", None, "PLN"),
        ("d", None, "EUR"),
    ] {
        let mut product = match group {
            Some(group) => in_group(external_ref, group, external_ref),
            None => decl(external_ref, 100),
        };
        product.offer.currency = currency.into();
        ids.push(shop.stock_of("feed", product, 1).await);
    }
    let (a, b, c, d) = (&ids[0], &ids[1], &ids[2], &ids[3]);
    add(&shop.svc, &settings(10, &[&[a, b], &[c, d]])).await;
    let (zloty, euro) = (("PLN", [vec![a], vec![c]]), ("EUR", [vec![b], vec![d]]));
    let first = if a < b { &zloty } else { &euro };
    for (of, (currency, want)) in [(a, first), (b, first), (c, &zloty), (d, &euro)] {
        let sets = shop.sets(of).await;
        assert_eq!((sets.len(), sets[0].currency.as_str()), (1, *currency));
        assert_eq!(parts(&sets[0]), want);
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn of_many_sets_the_three_of_the_highest_percentage_are_offered() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let knife = shop.alone("knife", 1_000).await;
    let stone = shop.alone("stone", 500).await;
    let sold_out = shop.stock_of("feed", decl("sold-out", 500), 0).await;
    let both_of = |percent| settings(percent, &[&[&knife], &[&stone]]);
    add(&shop.svc, &both_of(5)).await;
    let mut tied = [
        add(&shop.svc, &both_of(20)).await,
        add(&shop.svc, &both_of(20)).await,
        add(&shop.svc, &both_of(20)).await,
    ];
    let best = add(&shop.svc, &both_of(30)).await;
    // Of a higher percentage, but they cannot be bought.
    for _ in 0..3 {
        add(&shop.svc, &settings(50, &[&[&knife], &[&sold_out]])).await;
    }
    tied.sort();
    let want = [best, tied[0].clone(), tied[1].clone()];
    assert_eq!(want.len(), MAX_FAMILY_SETS);
    assert_eq!(shop.set_ids(&knife).await, want);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_family_that_fills_two_parts_has_the_set_once() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let (a, b, c) = (
        shop.member("a", "g").await,
        shop.member("b", "g").await,
        shop.member("c", "g").await,
    );
    let board = shop.alone("board", 700).await;
    let id = add(&shop.svc, &settings(10, &[&[&a, &b], &[&board], &[&c]])).await;
    let family = family_id(&pool, "feed", "g").await;
    for of in [&family, &a, &c, &board] {
        let sets = shop.sets(of).await;
        assert_eq!(sets.len(), 1);
        assert_eq!(
            (&sets[0].id, parts(&sets[0])),
            (&id, vec![sorted([&a, &b]), vec![&board], vec![&c]])
        );
    }
    drop_database(&shared, &database, pool).await;
}

/// Counts the statements sqlx logs on this thread.
struct Statements(Arc<Mutex<usize>>);

impl tracing::Subscriber for Statements {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        if event.metadata().target() == "sqlx::query" {
            *self.0.lock().unwrap() += 1;
        }
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[tokio::test]
async fn the_family_is_one_statement_however_many_sets_it_has() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let knife = shop.alone("knife", 1_000).await;
    let count = Arc::new(Mutex::new(0));
    let _here = tracing::subscriber::set_default(Statements(count.clone()));
    // With one dispatcher alive, tracing asks the thread that first meets a log line, which may be another
    // test's with no subscriber, and never enables that line here. With two it asks both of these.
    let _second = tracing::Dispatch::new(Statements(count.clone()));
    tracing::callsite::rebuild_interest_cache();
    for sets in 0..=MAX_FAMILY_SETS {
        *count.lock().unwrap() = 0;
        assert_eq!(shop.sets(&knife).await.len(), sets);
        assert_eq!(*count.lock().unwrap(), 1, "{sets} sets");
        let other = shop.member(&format!("other-{sets}"), &format!("g{sets}")).await;
        add(&shop.svc, &settings(10, &[&[&knife], &[&other]])).await;
    }
    drop_database(&shared, &database, pool).await;
}
