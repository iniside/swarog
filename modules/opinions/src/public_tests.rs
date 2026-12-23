use std::collections::BTreeMap;

use opinionsapi::{
    PublicReview, ReviewPage, ReviewSort, ReviewTotals, Reviews, DEFAULT_REVIEW_PAGE_LIMIT, MAX_REVIEW_CURSOR_BYTES,
    MAX_REVIEW_PAGE_LIMIT,
};
use opsapi::{Error, Status};
use testdb::test_pool;

use crate::purge::plant_purged_user;
use crate::test_support::{drop_database, kit, own_database, Kit};
use crate::tests::{forget, uuid};

const SORTS: [ReviewSort; 3] = [ReviewSort::Newest, ReviewSort::Highest, ReviewSort::Lowest];

/// A family of the scripted store and the users who wrote about it.
struct Shelf {
    k: Kit,
    users: Vec<String>,
}

impl Shelf {
    /// A family of `n` products, all on sale.
    async fn family(&self, n: usize) -> Vec<String> {
        let mut family = Vec::new();
        for _ in 0..n {
            family.push(uuid(&self.k.pool).await);
        }
        self.k.store.families.lock().unwrap().push(family.clone());
        family
    }

    /// A review of a new user sent at that second, in this state; its id.
    async fn plant(&mut self, product: &str, stars: i16, second: i32, state: &str) -> String {
        let user = uuid(&self.k.pool).await;
        self.users.push(user.clone());
        sqlx::query_scalar(
            "WITH r AS (INSERT INTO opinions.reviews (user_id, product_id, verified) VALUES ($1, $2, true) RETURNING id) \
             INSERT INTO opinions.review_versions \
               (review_id, version, state, stars, body, signature, language, reason, sent_at, decided_at) \
             SELECT id, 1, $3, $4, 'text ' || $5, 'Ann', 'en', CASE WHEN $3 = 'rejected' THEN 'why' END, \
                    '2026-01-02T03:04:00Z'::timestamptz + make_interval(secs => $5), \
                    CASE WHEN $3 <> 'waiting' THEN now() END \
               FROM r RETURNING review_id",
        )
        .bind(&user)
        .bind(product)
        .bind(state)
        .bind(stars)
        .bind(second)
        .fetch_one(&self.k.pool)
        .await
        .unwrap()
    }

    async fn public(&mut self, product: &str, stars: i16, second: i32) -> String {
        self.plant(product, stars, second, "published").await
    }

    async fn hide(&self, review: &str) {
        self.k
            .execute(
                "UPDATE opinions.reviews SET hidden_at = now(), hidden_reason = 'why' WHERE id = $1",
                review,
            )
            .await;
    }

    async fn page(&self, product: &str, sort: ReviewSort, cursor: &str, limit: i64) -> Result<ReviewPage, Error> {
        self.k
            .svc
            .list_reviews(product.into(), Some(sort), cursor.into(), limit)
            .await
    }

    async fn first(&self, product: &str) -> ReviewPage {
        self.page(product, ReviewSort::Newest, "", 0).await.unwrap()
    }

    async fn clean(self) {
        for user in &self.users {
            forget(&self.k.pool, user).await;
        }
    }
}

async fn shelf(pool: &sqlx::PgPool) -> Shelf {
    Shelf {
        k: kit(pool).await,
        users: Vec::new(),
    }
}

fn ids(page: &ReviewPage) -> Vec<&str> {
    page.items.iter().map(|i| i.id.as_str()).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_visitor_reads_the_public_reviews_of_the_whole_family_and_no_others() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let mut s = shelf(&pool).await;
    let family = s.family(3).await;
    let [oak, walnut, retired] = &family[..] else {
        unreachable!()
    };
    let foreign = s.family(1).await.remove(0);
    s.k.store.off_sale.lock().unwrap().insert(retired.clone());

    let first = s.public(oak, 5, 1).await;
    let second = s.public(walnut, 4, 2).await;
    let third = s.public(retired, 5, 3).await;
    s.public(&foreign, 1, 4).await;
    s.plant(oak, 1, 5, "waiting").await;
    s.plant(oak, 1, 6, "rejected").await;
    let hidden = s.public(oak, 1, 7).await;
    s.hide(&hidden).await;
    s.public(oak, 1, 8).await;
    let mut conn = pool.acquire().await.unwrap();
    plant_purged_user(&mut conn, s.users.last().unwrap()).await.unwrap();
    s.k.execute(
        "INSERT INTO opinions.replies (review_id, body) VALUES ($1, 'Thanks')",
        &first,
    )
    .await;
    s.k.execute("UPDATE opinions.reviews SET verified = false WHERE id = $1", &second)
        .await;

    let review = |id: &str, product: Option<&String>, stars, second: i32| PublicReview {
        id: id.into(),
        product_id: product.cloned(),
        stars,
        text: format!("text {second}"),
        signature: "Ann".into(),
        language: "en".into(),
        sent_at: format!("2026-01-02T03:04:0{second}.000000Z"),
        verified: true,
        reply: None,
    };
    let mut want = ReviewPage {
        totals: ReviewTotals {
            count: 3,
            average_hundredths: Some(467),
            stars_4: 1,
            stars_5: 2,
            ..ReviewTotals::default()
        },
        items: vec![
            review(&third, None, 5, 3),
            PublicReview {
                verified: false,
                ..review(&second, Some(walnut), 4, 2)
            },
            PublicReview {
                reply: Some("Thanks".into()),
                ..review(&first, Some(oak), 5, 1)
            },
        ],
        next_cursor: String::new(),
    };
    for product in [oak, walnut] {
        assert_eq!(s.first(product).await, want);
    }
    assert_eq!(s.first(&oak.to_uppercase()).await, want);
    let wire = serde_json::to_string(&s.page(oak, ReviewSort::Newest, "", 1).await.unwrap()).unwrap();
    assert!(!wire.contains(retired.as_str()), "{wire}");
    for user in &s.users {
        assert!(!wire.contains(user.as_str()), "{wire}");
    }

    want.items[0].product_id = Some(retired.clone());
    assert_eq!(
        s.first(retired).await,
        want,
        "the product asked about is known to the page"
    );

    for (sort, order) in [
        (ReviewSort::Newest, [&third, &second, &first]),
        (ReviewSort::Highest, [&third, &first, &second]),
        (ReviewSort::Lowest, [&second, &third, &first]),
    ] {
        assert_eq!(ids(&s.page(oak, sort, "", 0).await.unwrap()), order, "{sort:?}");
    }
    drop(conn);
    drop_database(&shared, &database, pool).await;
}

/// Between the pages the last review shown is hidden, one shown before is deleted, one not shown yet is
/// hidden and new ones come on both sides of the place reached.
#[tokio::test(flavor = "multi_thread")]
async fn a_walk_shows_each_review_that_stays_once_while_others_come_and_go() {
    let Some(pool) = test_pool().await else { return };
    let mut s = shelf(&pool).await;
    for sort in SORTS {
        let family = s.family(2).await;
        let mut placed = Vec::new();
        for n in 0..9 {
            let id = s.public(&family[n % 2], 1 + (n % 3) as i16, 10 + (n / 3) as i32).await;
            placed.push(id);
        }
        let order = s.page(&family[0], sort, "", 0).await.unwrap();
        let order: Vec<String> = ids(&order).into_iter().map(String::from).collect();
        assert_eq!(order.len(), 9);

        let mut seen: BTreeMap<String, usize> = BTreeMap::new();
        let (mut cursor, mut pages) = (String::new(), 0);
        loop {
            let page = s.page(&family[1], sort, &cursor, 2).await.unwrap();
            for id in ids(&page) {
                *seen.entry(id.into()).or_default() += 1;
            }
            pages += 1;
            if pages == 2 {
                s.hide(&order[3]).await;
                s.k.execute("DELETE FROM opinions.reviews WHERE id = $1", &order[0])
                    .await;
                s.hide(&order[6]).await;
                for (stars, second) in [(3, 59), (1, 59), (3, 1), (1, 1)] {
                    s.public(&family[0], stars, second).await;
                }
            }
            cursor = page.next_cursor;
            if cursor.is_empty() {
                break;
            }
            assert!(pages < 20, "the walk does not end");
        }
        for (at, id) in order.iter().enumerate() {
            let want = if at == 6 { None } else { Some(&1) };
            assert_eq!(seen.get(id), want, "{sort:?}: review {at}");
        }
        assert!(seen.values().all(|times| *times == 1), "{sort:?}");
    }
    s.clean().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_products_reviews_follow_it_to_another_family() {
    let Some(pool) = test_pool().await else { return };
    let mut s = shelf(&pool).await;
    let from = s.family(2).await;
    let to = s.family(1).await;
    let (stays, moves) = (s.public(&from[0], 1, 1).await, s.public(&from[1], 5, 2).await);
    assert_eq!(ids(&s.first(&from[0]).await), [&moves, &stays]);
    let empty = s.first(&to[0]).await;
    assert_eq!((empty.totals, empty.items), (ReviewTotals::default(), Vec::new()));

    *s.k.store.families.lock().unwrap() = vec![vec![from[0].clone()], vec![from[1].clone(), to[0].clone()]];
    let old = s.first(&from[0]).await;
    assert_eq!(
        (ids(&old), old.totals.stars_1, old.totals.count),
        (vec![stays.as_str()], 1, 1)
    );
    let new = s.first(&to[0]).await;
    assert_eq!(
        (ids(&new), new.totals.stars_5, new.totals.count),
        (vec![moves.as_str()], 1, 1)
    );
    s.clean().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_that_is_away_or_too_old_is_an_error_and_never_an_empty_page() {
    let Some(pool) = test_pool().await else { return };
    let mut s = shelf(&pool).await;
    let family = s.family(2).await;
    s.public(&family[1], 5, 1).await;
    let status = |answer: Result<ReviewPage, Error>| answer.unwrap_err().status;
    for fault in [Status::Unavailable, Status::NotFound, Status::Internal] {
        *s.k.store.fails.lock().unwrap() = Some(fault);
        let answer = s.page(&family[0], ReviewSort::Newest, "", 0).await;
        assert_eq!(status(answer), Status::Unavailable, "{fault:?}");
        *s.k.store.fails.lock().unwrap() = None;

        *s.k.store.check_fails.lock().unwrap() = Some(fault);
        let answer = s.page(&family[0], ReviewSort::Newest, "", 0).await;
        assert_eq!(status(answer), Status::Unavailable, "{fault:?}: what is on sale");
        *s.k.store.check_fails.lock().unwrap() = None;
    }
    for product in [uuid(&pool).await.as_str(), "p1", ""] {
        let answer = s.page(product, ReviewSort::Newest, "", 0).await;
        assert_eq!(status(answer), Status::NotFound, "{product:?}");
    }
    s.clean().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_is_bounded_and_a_foreign_cursor_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let mut s = shelf(&pool).await;
    let product = s.family(1).await.remove(0);
    for second in 0..=MAX_REVIEW_PAGE_LIMIT {
        s.public(&product, 3, second as i32).await;
    }
    for (limit, want) in [
        (0, DEFAULT_REVIEW_PAGE_LIMIT),
        (1, 1),
        (i64::MAX, MAX_REVIEW_PAGE_LIMIT),
    ] {
        let page = s.page(&product, ReviewSort::Newest, "", limit).await.unwrap();
        assert_eq!(page.items.len() as i64, want);
        assert!(!page.next_cursor.is_empty() && page.next_cursor.len() <= MAX_REVIEW_CURSOR_BYTES);
        assert_eq!(
            page.totals.count,
            MAX_REVIEW_PAGE_LIMIT + 1,
            "the totals are not of the page"
        );
    }
    let absent =
        s.k.svc
            .list_reviews(product.clone(), None, String::new(), 1)
            .await
            .unwrap();
    assert_eq!(absent, s.page(&product, ReviewSort::Newest, "", 1).await.unwrap());

    let good = absent.next_cursor;
    let refused = |answer: Result<ReviewPage, Error>, what: &str| {
        assert_eq!(answer.unwrap_err().status, Status::Invalid, "{what}");
    };
    refused(s.page(&product, ReviewSort::Newest, "", -1).await, "a negative limit");
    refused(s.page(&product, ReviewSort::Highest, &good, 1).await, "another order");
    let long = format!("n.0.{}1.{}", "0".repeat(MAX_REVIEW_CURSOR_BYTES), uuid(&pool).await);
    for bad in [
        "n",
        "n.0.1.x",
        "n.x.1.00000000-0000-4000-8000-000000000001",
        &format!("{good}.1"),
        &long,
    ] {
        refused(s.page(&product, ReviewSort::Newest, bad, 1).await, bad);
    }
    s.clean().await;
}
