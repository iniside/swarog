use bus::{AnyTx, Delivery, TxHandler};
use opsapi::{Identity, Status};
use testdb::test_pool;
use tokio::sync::Mutex;

use super::{plant_purged_user, PurgeSweepHandler};
use crate::test_support::{draft, kit, Kit};
use crate::tests::{forget, uuid};

/// A sweep takes every tombstone, and skips those another one holds.
static ONE_SWEEP: Mutex<()> = Mutex::const_new(());

impl Kit {
    async fn user_deleted(&self, user: &str) {
        let mut tx = self.pool.begin().await.unwrap();
        plant_purged_user(&mut tx, user).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn fired(&self, name: &str) {
        let mut tx = self.pool.begin().await.unwrap();
        let delivery = Delivery {
            event_id: "opinions-test",
            tx: AnyTx::new(&mut *tx),
        };
        let payload = serde_json::to_vec(&schedulerevents::Fired { name: name.into() }).unwrap();
        PurgeSweepHandler.call(delivery, payload).await.unwrap();
        tx.commit().await.unwrap();
    }

    /// Fires until the user is swept: tombstones left by other runs may take the first fires.
    async fn sweep(&self, user: &str) {
        for _ in 0..100 {
            self.fired(schedulerevents::schedule_names::USER_PURGE).await;
            if self.swept(user).await {
                return;
            }
        }
        panic!("the user was not swept");
    }

    async fn swept(&self, user: &str) -> bool {
        sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM opinions.purged_users WHERE user_id = $1")
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn rows_of(&self, review: &str) -> Vec<i64> {
        sqlx::query_scalar(
            "SELECT count(*) FROM opinions.reviews WHERE id = $1 \
             UNION ALL SELECT count(*) FROM opinions.review_versions WHERE review_id = $1 \
             UNION ALL SELECT count(*) FROM opinions.replies WHERE review_id = $1 \
             UNION ALL SELECT count(*) FROM opinions.review_checks WHERE review_id = $1",
        )
        .bind(review)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_users_reviews_are_not_read_and_the_sweep_takes_them_out_of_the_totals() {
    let Some(pool) = test_pool().await else { return };
    let _alone = ONE_SWEEP.lock().await;
    let k = kit(&pool).await;
    let (ann, product) = k.buyer().await;
    let bob = uuid(&pool).await;
    k.store.received.lock().unwrap().push((bob.clone(), product.clone()));
    for (user, stars) in [(&ann, 1), (&bob, 5)] {
        k.save(user, &product, draft(stars)).await.unwrap();
        k.publish(user).await;
    }
    k.execute("SELECT opinions.recount_product($1)", &product).await;
    k.save(&ann, &product, draft(2)).await.unwrap();
    let review = k.review_id(&ann).await;
    k.execute(
        "INSERT INTO opinions.replies (review_id, body) VALUES ($1, 'Thanks')",
        &review,
    )
    .await;
    assert_eq!(k.totals(&product).await, Some(([1, 0, 0, 0, 1], 1)));

    k.user_deleted(&ann).await;
    k.user_deleted(&ann).await;
    k.fired("another-schedule").await;
    assert_eq!(k.rows_of(&review).await, [1, 2, 1, 1], "only the purge fire sweeps");
    assert_eq!(k.mine(&ann, &product).await, None, "not read before the sweep either");
    let late = k.save(&ann, &product, draft(3)).await.unwrap_err();
    assert_eq!(late.status, Status::Forbidden);

    k.sweep(&ann).await;
    assert_eq!(k.rows_of(&review).await, [0; 4]);
    assert_eq!(k.changes(&ann).await, 0);
    assert_eq!(k.totals(&product).await, Some(([0, 0, 0, 0, 1], 2)));
    let sent = k.events(&product).await;
    let last = sent.last().unwrap();
    assert_eq!(
        (sent.len(), &last["stars_1"], &last["stars_5"]),
        (2, &0.into(), &1.into())
    );
    assert!(k.mine(&bob, &product).await.is_some());
    k.fired(schedulerevents::schedule_names::USER_PURGE).await;
    assert_eq!(k.totals(&product).await, Some(([0, 0, 0, 0, 1], 2)), "swept once");

    k.forget_product(&product).await;
    for user in [ann, bob] {
        forget(&pool, &user).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_deleted_after_store_answered_leaves_nothing_of_the_review_being_sent() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let (answered, release) = k.store.hold_next();
    let (author, who, id) = (k.author.clone(), Identity::user(user.clone()), product.clone());
    let save = tokio::spawn(async move { author.save_review(who, id, draft(5)).await });
    answered.await.unwrap();
    k.user_deleted(&user).await;
    release.send(()).unwrap();
    assert_eq!(save.await.unwrap().unwrap_err().status, Status::Forbidden);
    assert!(!k.has_review(&user).await);
    assert_eq!(k.changes(&user).await, 0);
    forget(&pool, &user).await;
}

/// Another writer holds the totals of the first product. A sweep that had locked those of the second one
/// already would wait in a circle with a writer that goes the other way.
#[tokio::test(flavor = "multi_thread")]
async fn a_sweep_of_several_users_locks_the_totals_in_the_order_of_the_products() {
    let Some(pool) = test_pool().await else { return };
    let _alone = ONE_SWEEP.lock().await;
    let k = kit(&pool).await;
    let mut products = [uuid(&pool).await, uuid(&pool).await];
    products.sort();
    let [first, second] = &products;
    let mut users = [uuid(&pool).await, uuid(&pool).await];
    users.sort();
    for (user, product) in [(&users[0], second), (&users[1], first)] {
        k.store.received.lock().unwrap().push((user.clone(), product.clone()));
        k.save(user, product, draft(5)).await.unwrap();
        k.publish(user).await;
        k.execute("SELECT opinions.recount_product($1)", product).await;
    }
    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM opinions.product_totals WHERE product_id = $1 FOR UPDATE")
        .bind(first)
        .execute(&mut *writer)
        .await
        .unwrap();
    for user in &users {
        k.user_deleted(user).await;
    }
    let sweep = async {
        for user in &users {
            k.sweep(user).await;
        }
    };
    let hold = async {
        k.wait_blocked_by(&mut writer).await;
        sqlx::query("SELECT 1 FROM opinions.product_totals WHERE product_id = $1 FOR UPDATE NOWAIT")
            .bind(second)
            .execute(&mut *writer)
            .await
            .expect("the sweep waits for the first product before it locks the second");
        writer.commit().await.unwrap();
    };
    tokio::join!(sweep, hold);
    for product in &products {
        assert_eq!(k.totals(product).await, Some(([0; 5], 2)));
        k.forget_product(product).await;
    }
    for user in &users {
        forget(&pool, user).await;
    }
}
