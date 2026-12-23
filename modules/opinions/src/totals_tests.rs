use opinionsevents::TotalsChanged;
use testdb::test_pool;

use crate::moderate::{ReviewMove, SeenReview};
use crate::test_support::{draft, kit, Kit};
use crate::tests::{forget, uuid};

impl Kit {
    /// The payloads of the product's totals events, in the order they were appended.
    pub(crate) async fn events(&self, product: &str) -> Vec<serde_json::Value> {
        sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = $1 AND contract_version = 1 \
                AND payload->>'product_id' = $2 ORDER BY tie_breaker",
        )
        .bind(opinionsevents::TOTALS_CHANGED.topic())
        .bind(product)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn moved(&self, what: ReviewMove, review: &str, moves: i64, version: i64) {
        let seen = SeenReview {
            id: review,
            moves,
            version,
        };
        self.svc
            .move_review(what, &seen, what.text().map(|_| "words"))
            .await
            .unwrap();
    }

    /// The product has `count` events and the newest says what the totals row says.
    async fn sent(&self, product: &str, count: usize, stars: [i64; 5], what: &str) {
        let events = self.events(product).await;
        assert_eq!(events.len(), count, "{what}");
        let last: TotalsChanged = serde_json::from_value(events.last().unwrap().clone()).unwrap();
        let counts = [last.stars_1, last.stars_2, last.stars_3, last.stars_4, last.stars_5];
        assert_eq!((counts, last.revision), (stars, count as i64), "{what}");
        assert_eq!(self.totals(product).await, Some((stars, last.revision)), "{what}");
    }
}

fn keys(value: &serde_json::Value) -> Vec<&String> {
    value.as_object().unwrap().keys().collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_change_of_the_totals_sends_them_once_and_nothing_else_does() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    k.save(&user, &product, draft(5)).await.unwrap();
    assert!(k.events(&product).await.is_empty(), "a version that waits");
    let review = k.review_id(&user).await;

    k.moved(ReviewMove::Accept, &review, 0, 1).await;
    k.sent(&product, 1, [0, 0, 0, 0, 1], "accepted").await;
    k.moved(ReviewMove::Reply, &review, 1, 1).await;
    k.save(&user, &product, draft(1)).await.unwrap();
    k.moved(ReviewMove::Reject, &review, 2, 2).await;
    k.sent(
        &product,
        1,
        [0, 0, 0, 0, 1],
        "a reply, an edit that waits and its rejection",
    )
    .await;
    k.save(&user, &product, draft(2)).await.unwrap();
    k.moved(ReviewMove::Accept, &review, 3, 3).await;
    k.sent(&product, 2, [0, 1, 0, 0, 0], "an accepted edit").await;
    k.moved(ReviewMove::Hide, &review, 4, 3).await;
    k.sent(&product, 3, [0; 5], "hidden").await;
    k.moved(ReviewMove::Show, &review, 5, 3).await;
    k.sent(&product, 4, [0, 1, 0, 0, 0], "shown again").await;
    k.delete(&user, &product).await;
    k.sent(&product, 5, [0; 5], "deleted, the last one").await;
    k.delete(&user, &product).await;
    k.sent(&product, 5, [0; 5], "deleted twice").await;

    let (_, _, sample) = opinionsevents::golden_samples().remove(0);
    for event in k.events(&product).await {
        assert_eq!(
            keys(&event),
            keys(&sample),
            "the event is the contract's and names no person"
        );
    }
    k.forget_product(&product).await;
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_is_rolled_back_sends_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let product = uuid(&pool).await;
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT opinions.recount_product($1)")
        .bind(&product)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert!(k.events(&product).await.is_empty());
    assert_eq!(k.totals(&product).await, None);
}

/// Totals as a release that sends no event leaves them.
async fn changed_by_an_older_release(k: &Kit, product: &str) {
    k.execute(
        "INSERT INTO opinions.product_totals AS t (product_id, stars_4, revision) VALUES ($1, 2, 3) \
         ON CONFLICT (product_id) DO UPDATE SET revision = t.revision + 1",
        product,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn totals_from_before_the_event_are_sent_once_and_again_after_a_change_without_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let product = uuid(&pool).await;
    let only = std::slice::from_ref(&product);
    changed_by_an_older_release(&k, &product).await;
    assert!(k.events(&product).await.is_empty());

    assert_eq!(k.svc.send_unsent_totals(Some(only)).await.unwrap(), 1);
    let want = serde_json::json!({"product_id": product, "revision": 3,
        "stars_1": 0, "stars_2": 0, "stars_3": 0, "stars_4": 2, "stars_5": 0});
    assert_eq!(k.events(&product).await, [want]);
    assert_eq!(k.svc.send_unsent_totals(Some(only)).await.unwrap(), 0);

    changed_by_an_older_release(&k, &product).await;
    assert_eq!(k.svc.send_unsent_totals(Some(only)).await.unwrap(), 1);
    assert_eq!(k.events(&product).await[1]["revision"], 4);

    k.execute("SELECT opinions.recount_product($1)", &product).await;
    assert_eq!(
        k.svc.send_unsent_totals(Some(only)).await.unwrap(),
        0,
        "the change sent them"
    );
    assert_eq!(k.events(&product).await.len(), 3);
    k.forget_product(&product).await;
}

/// The change holds the row while the worker, which saw the old totals as not sent, waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_worker_that_waited_for_a_change_does_not_send_what_the_change_sent() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let product = uuid(&pool).await;
    changed_by_an_older_release(&k, &product).await;
    let mut change = pool.begin().await.unwrap();
    sqlx::query("SELECT opinions.recount_product($1)")
        .bind(&product)
        .execute(&mut *change)
        .await
        .unwrap();
    let (svc, only) = (k.svc.clone(), vec![product.clone()]);
    let worker = tokio::spawn(async move { svc.send_unsent_totals(Some(&only)).await });
    k.wait_blocked_by(&mut change).await;
    change.commit().await.unwrap();
    assert_eq!(worker.await.unwrap().unwrap(), 0);
    let sent = k.events(&product).await;
    assert_eq!(
        sent.iter().map(|e| e["revision"].as_i64()).collect::<Vec<_>>(),
        [Some(4)]
    );
    k.forget_product(&product).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_topic_is_recorded_as_kept_forever() {
    let Some(pool) = test_pool().await else { return };
    kit(&pool).await;
    let policy: String = sqlx::query_scalar(
        "SELECT policy FROM asyncevents.history_contracts WHERE topic = $1 AND contract_version = 1",
    )
    .bind(opinionsevents::TOTALS_CHANGED.topic())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(policy, "keep_forever");
}
