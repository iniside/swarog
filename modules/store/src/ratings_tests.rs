use std::sync::{Arc, Mutex};

use bus::{AnyTx, Delivery, EventContract, HistoryPolicy, StartPosition, SubscriptionSpec, TxHandler};
use lifecycle::{Context, Module};
use opinionsevents::TotalsChanged;
use opsapi::Status;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use super::{rating, TOTALS_SUB};
use crate::families_tests::family_id;
use crate::family_reads_tests::{retire_everything, walk};
use crate::listing::Question;
use crate::listing_tests::{feed, in_category, refused, variant};
use crate::tests::{decl, id_of, unique, DB_LOCK};
use crate::{Service, StoreModule};

const UNRATED: [i64; 5] = [0; 5];

pub(crate) type Subscription = (SubscriptionSpec, String, Arc<dyn TxHandler>);

/// Keeps what the module subscribes, for a test to deliver to.
#[derive(Default)]
pub(crate) struct Subscribed(pub(crate) Mutex<Vec<Subscription>>);

#[async_trait::async_trait]
impl bus::Transport for Subscribed {
    async fn enqueue_tx(&self, _: AnyTx<'_>, _: &EventContract, _: &[u8]) -> Result<(), bus::Error> {
        Ok(())
    }

    fn subscribe_tx(
        &self,
        spec: SubscriptionSpec,
        topic: &str,
        _version: u32,
        _history: Option<HistoryPolicy>,
        handler: Arc<dyn TxHandler>,
    ) {
        self.0.lock().unwrap().push((spec, topic.to_owned(), handler));
    }
}

struct Shop {
    pool: PgPool,
    svc: Arc<Service>,
    source: String,
    on_totals: Arc<dyn TxHandler>,
}

impl Shop {
    /// The wired module with nothing on sale yet.
    async fn open(pool: &PgPool) -> Shop {
        let transport = Arc::new(Subscribed::default());
        let ctx = Context::with_db_and_transport(pool.clone(), transport.clone());
        let m = StoreModule::new();
        m.register(&ctx).unwrap();
        m.migrate(&ctx).await.unwrap();
        crate::company_prices::tests::provide(&ctx);
        m.init(&ctx).unwrap();
        retire_everything(pool).await;
        let subscribed = transport.0.lock().unwrap();
        let (spec, _, on_totals) = subscribed
            .iter()
            .find(|(_, topic, _)| topic == "opinions.totals_changed")
            .expect("store reads the totals");
        assert_eq!(spec.id, TOTALS_SUB.id);
        assert!(matches!(spec.start, StartPosition::Genesis));
        Shop {
            pool: pool.clone(),
            svc: m.svc(),
            source: unique("r"),
            on_totals: on_totals.clone(),
        }
    }

    async fn sell(&self, decls: Vec<ProductDecl>) {
        feed(&self.svc, &self.source, decls, &[]).await;
    }

    async fn deliver(&self, product_id: &str, revision: i64, stars: [i64; 5]) {
        let [stars_1, stars_2, stars_3, stars_4, stars_5] = stars;
        let event = TotalsChanged {
            product_id: product_id.to_owned(),
            revision,
            stars_1,
            stars_2,
            stars_3,
            stars_4,
            stars_5,
        };
        let mut tx = self.pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "test",
            tx: AnyTx::new(&mut *tx),
        };
        self.on_totals
            .call(delivery, serde_json::to_vec(&event).unwrap())
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    async fn rate(&self, external_ref: &str, revision: i64, stars: [i64; 5]) {
        let id = id_of(&self.pool, &self.source, external_ref).await;
        self.deliver(&id, revision, stars).await;
    }

    async fn page(&self, cursor: &str, limit: i64, filter: &FamilyFilter, sort: Option<FamilySort>) -> FamilyPage {
        self.svc
            .list_families(cursor.into(), limit, Some(filter.clone()), sort, None, Some(true))
            .await
            .unwrap()
    }

    /// The families by rating, every page of them.
    async fn by_rating(&self, filter: &FamilyFilter, limit: i64) -> Vec<String> {
        let (mut out, mut cursor) = (Vec::new(), String::new());
        loop {
            let page = self.page(&cursor, limit, filter, Some(FamilySort::Rating)).await;
            assert!(page.next_cursor.len() <= MAX_CURSOR_BYTES);
            out.extend(names(&page));
            if page.next_cursor.is_empty() {
                return out;
            }
            cursor = page.next_cursor;
        }
    }

    /// The one family's count and average, the same in the plain listing and under a question.
    async fn only_rating(&self) -> Option<(i64, i64)> {
        let plain = walk(&self.svc, 100).await;
        assert_eq!(plain.len(), 1);
        for sort in [FamilySort::PriceAsc, FamilySort::Rating] {
            let asked = self.page("", 100, &FamilyFilter::default(), Some(sort)).await;
            assert_eq!(asked.items, plain, "{sort:?}");
        }
        plain[0].rating.map(|r| (r.count, r.average_hundredths))
    }
}

fn names(page: &FamilyPage) -> Vec<String> {
    page.items.iter().map(|c| c.name.replace("Group ", "")).collect()
}

fn from_stars(stars: i64) -> FamilyFilter {
    FamilyFilter {
        stars_min: Some(stars),
        ..FamilyFilter::default()
    }
}

#[tokio::test]
async fn the_newest_totals_win_whatever_the_order_and_repetition_of_events() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    shop.sell(vec![variant("a", "a", "s", 100)]).await;
    assert_eq!(shop.only_rating().await, None, "nothing was sent yet");

    shop.rate("a", 2, [0, 0, 0, 1, 1]).await;
    assert_eq!(shop.only_rating().await, Some((2, 450)));
    shop.rate("a", 1, [1, 0, 0, 0, 0]).await;
    assert_eq!(shop.only_rating().await, Some((2, 450)), "an older one comes late");
    shop.rate("a", 2, [0, 0, 0, 1, 1]).await;
    assert_eq!(shop.only_rating().await, Some((2, 450)), "one comes twice");
    shop.rate("a", 4, UNRATED).await;
    assert_eq!(shop.only_rating().await, None, "the last review went away");
    shop.rate("a", 3, [0, 0, 0, 0, 3]).await;
    assert_eq!(shop.only_rating().await, None, "an older one after zero reviews");
    shop.rate("a", 5, [1, 1, 1, 1, 1]).await;
    assert_eq!(shop.only_rating().await, Some((5, 300)));
}

#[tokio::test]
async fn totals_that_come_before_their_product_wait_for_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    let id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
        .unwrap();
    shop.deliver(&id, 1, [0, 0, 0, 0, 2]).await;
    shop.sell(vec![variant("other", "other", "s", 100)]).await;
    assert_eq!(shop.only_rating().await, None);
    shop.svc.retire(shop.source.clone(), "other".into()).await.unwrap();

    sqlx::query(
        "INSERT INTO store.products (id, source, external_ref, kind, title, description) \
         VALUES ($1, $2, 'late', 'physical', 'Late', '')",
    )
    .bind(&id)
    .bind(&shop.source)
    .execute(&pool)
    .await
    .unwrap();
    shop.sell(vec![decl("late", 100)]).await;
    assert_eq!(id_of(&pool, &shop.source, "late").await, id);
    assert_eq!(shop.only_rating().await, Some((2, 500)));
}

#[tokio::test]
async fn a_family_adds_up_all_its_products_off_sale_or_not() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    let mut off_sale = variant("off", "g", "m", 100);
    off_sale.offer.active = false;
    shop.sell(vec![
        variant("on", "g", "s", 100),
        off_sale,
        variant("retired", "g", "l", 100),
        variant("unrated", "g", "xl", 100),
    ])
    .await;
    shop.svc.retire(shop.source.clone(), "retired".into()).await.unwrap();
    shop.rate("on", 1, [0, 0, 0, 0, 1]).await;
    shop.rate("off", 1, [1, 0, 0, 0, 0]).await;
    shop.rate("retired", 1, [0, 0, 0, 1, 0]).await;
    assert_eq!(shop.only_rating().await, Some((3, 333)), "(5 + 1 + 4) / 3");

    let on = id_of(&pool, &shop.source, "on").await;
    let family = shop.svc.family_product_ids(on.clone()).await.unwrap();
    let counted: i64 = sqlx::query_scalar(
        "SELECT sum(stars_1 + stars_2 + stars_3 + stars_4 + stars_5)::bigint \
           FROM store.review_totals WHERE product_id = ANY ($1)",
    )
    .bind(&family)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((family.len(), counted), (4, 3), "the products the product page counts");

    shop.sell(vec![decl("on", 100)]).await;
    shop.svc.retire(shop.source.clone(), "unrated".into()).await.unwrap();
    assert_eq!(
        shop.only_rating().await,
        Some((1, 500)),
        "a product that leaves takes its reviews along"
    );
    let alone = walk(&shop.svc, 100).await;
    assert_eq!(alone[0].id, on);
}

/// By rating: `best` 5.00 of 3, then `few` 5.00 of 1, `good` 4.50, `near` 3.995, which rounds to 4.00,
/// `poor` 1.00, and `none` and `gone` without a review.
async fn rated_shop(shop: &Shop) {
    let decls = ["poor", "gone", "good", "none", "few", "near", "best"];
    let decls = decls.iter().zip(1..).map(|(r, price)| variant(r, r, "s", price));
    shop.sell(decls.map(|d| in_category(d, "all")).collect()).await;
    for (r, stars) in [
        ("best", [0, 0, 0, 0, 3]),
        ("few", [0, 0, 0, 0, 1]),
        ("good", [0, 0, 0, 1, 1]),
        ("near", [0, 0, 1, 199, 0]),
        ("poor", [2, 0, 0, 0, 0]),
        ("gone", UNRATED),
    ] {
        shop.rate(r, 1, stars).await;
    }
}

async fn in_id_order(shop: &Shop, groups: [&str; 2]) -> Vec<String> {
    let mut ids = Vec::new();
    for g in groups {
        ids.push((family_id(&shop.pool, &shop.source, g).await, g.to_owned()));
    }
    ids.sort();
    ids.into_iter().map(|(_, g)| g).collect()
}

#[tokio::test]
async fn the_best_rated_come_first_and_the_unrated_last() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    rated_shop(&shop).await;
    let mut all: Vec<String> = ["best", "few", "good", "near", "poor"].map(str::to_owned).into();
    all.extend(in_id_order(&shop, ["none", "gone"]).await);
    for limit in [1, 2, 3, 100] {
        assert_eq!(shop.by_rating(&FamilyFilter::default(), limit).await, all, "by {limit}");
    }
    for (stars, shown) in [(5, 2), (4, 4), (3, 4), (2, 4), (1, 5)] {
        for limit in [1, 100] {
            assert_eq!(
                shop.by_rating(&from_stars(stars), limit).await,
                all[..shown],
                "from {stars} stars by {limit}"
            );
        }
    }
    let by_price = shop.page("", 100, &from_stars(4), Some(FamilySort::PriceAsc)).await;
    assert_eq!(names(&by_price), ["good", "few", "near", "best"]);

    shop.rate("few", 2, [0, 0, 0, 0, 3]).await;
    let tied = shop.by_rating(&from_stars(5), 1).await;
    assert_eq!(tied, in_id_order(&shop, ["best", "few"]).await, "equal ones go by id");
}

#[tokio::test]
async fn the_star_counts_ignore_their_own_filter_and_the_others_respect_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    rated_shop(&shop).await;
    let stars = |f: &FamilyFacets| -> Vec<(i64, i64)> { f.stars.iter().map(|s| (s.stars, s.families)).collect() };
    let every = [(5, 2), (4, 4), (3, 4), (2, 4), (1, 5)];

    let all = shop.page("", 1, &FamilyFilter::default(), None).await.facets.unwrap();
    assert_eq!((all.total, stars(&all)), (7, every.to_vec()));
    let best = shop.page("", 1, &from_stars(5), None).await.facets.unwrap();
    assert_eq!((best.total, stars(&best)), (2, every.to_vec()));
    assert_eq!(best.categories[0].families, 2);
    assert_eq!(best.axes[0].values[0].families, 2);
    assert_eq!((best.prices[0].min, best.prices[0].max), (5, 7));

    let mut cheap = from_stars(5);
    cheap.currency = Some("PLN".into());
    cheap.price_max = Some(3);
    let cheap = shop.page("", 1, &cheap, None).await;
    assert!(cheap.items.is_empty());
    assert_eq!(
        stars(&cheap.facets.unwrap()),
        [(4, 1), (3, 1), (2, 1), (1, 2)],
        "the price counts, and 5 stars nobody has are left out"
    );
}

#[tokio::test]
async fn a_walk_by_rating_goes_on_while_totals_change() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    rated_shop(&shop).await;
    let all = FamilyFilter::default();
    let by_rating = Some(FamilySort::Rating);
    let first = shop.page("", 3, &all, by_rating).await;
    assert_eq!(names(&first), ["best", "few", "good"]);

    // The family the cursor stands on moves to the end, one already shown drops behind it.
    shop.rate("good", 2, UNRATED).await;
    shop.rate("few", 2, [0, 1, 0, 0, 0]).await;
    let mut rest = Vec::new();
    let mut cursor = first.next_cursor;
    while !cursor.is_empty() {
        let page = shop.page(&cursor, 1, &all, by_rating).await;
        rest.extend(names(&page));
        cursor = page.next_cursor;
    }
    assert_eq!(rest[..3], ["near", "few", "poor"]);
    let mut unrated = rest[3..].to_vec();
    unrated.sort();
    assert_eq!(unrated, ["gone", "good", "none"], "those that did not change come once");
}

#[tokio::test]
async fn a_cursor_by_rating_is_good_for_its_own_question_only() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let shop = Shop::open(&pool).await;
    rated_shop(&shop).await;
    let by_rating = Some(FamilySort::Rating);
    let questions = [
        (FamilyFilter::default(), by_rating),
        (from_stars(4), by_rating),
        (from_stars(3), by_rating),
        (from_stars(4), None),
        (from_stars(4), Some(FamilySort::PriceAsc)),
    ];
    let mut cursors = Vec::new();
    for (filter, sort) in &questions {
        cursors.push(shop.page("", 1, filter, *sort).await.next_cursor);
    }
    let ask = |cursor: String, (filter, sort): &(FamilyFilter, Option<FamilySort>)| {
        shop.svc
            .list_families(cursor, 1, Some(filter.clone()), *sort, None, None)
    };
    for (asked, cursor) in cursors.iter().enumerate() {
        for (n, question) in questions.iter().enumerate() {
            let answer = ask(cursor.clone(), question).await;
            if n == asked {
                assert_eq!(answer.unwrap().items.len(), 1);
            } else {
                assert_eq!(refused(answer), Status::Invalid, "the cursor of {asked} asked with {n}");
            }
        }
    }
    let digest = cursors[0].split('.').next().unwrap();
    let id = "00000000-0000-4000-8000-000000000000";
    for forged in [
        format!("{digest}.rating.x.1.{id}"),
        format!("{digest}.rating.500.{id}"),
        format!("{digest}.rating.500.1.nobody"),
        format!("{digest}.id.{id}"),
        format!("{digest}.asc.PLN.1.{id}"),
    ] {
        let answer = ask(forged.clone(), &questions[0]).await;
        assert_eq!(refused(answer), Status::Invalid, "{forged}");
    }
}

#[test]
fn the_average_is_rounded_half_up_as_the_product_page_rounds_it() {
    let average = |count, stars| rating(Some(count), Some(stars)).map(|r| r.average_hundredths);
    assert_eq!(average(2, 9), Some(450));
    assert_eq!(average(3, 14), Some(467));
    assert_eq!(average(3, 10), Some(333));
    assert_eq!(average(200, 799), Some(400), "399.5");
    assert_eq!(average(0, 0), None);
    assert_eq!(rating(None, None), None);
}

#[test]
fn stars_outside_the_contract_are_refused() {
    for stars in [i64::MIN, -1, 0, MAX_STARS + 1, i64::MAX] {
        let answer = Question::new(Some(from_stars(stars)), None, None);
        assert_eq!(refused(answer), Status::Invalid, "{stars}");
    }
    for stars in 1..=MAX_STARS {
        assert!(Question::new(Some(from_stars(stars)), None, None).is_ok());
    }
}

/// The digest in a cursor is of this spelling, so a page open over an upgrade can go on.
#[test]
fn a_question_without_stars_is_spelled_as_before() {
    let question = Question::new(None, Some(FamilySort::PriceAsc), None).unwrap();
    assert!(!serde_json::to_string(&question).unwrap().contains("stars"));
}
