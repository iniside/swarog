//! The module over a scripted `store`, shared by the tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opinionsapi::{Author, MyReview, ReviewDraft, SentVersion};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{Orders, ReceivedProduct};
use tokio::sync::oneshot;

use crate::tests::{author_over, uuid};
use crate::Service;

/// Stops one answer of the store between its reading and its return.
pub(crate) struct Hold {
    answered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

/// A `store` that knows who received what and whose an order is, or answers `fails` instead.
#[derive(Default)]
pub(crate) struct FakeStore {
    pub(crate) received: Mutex<Vec<(String, String)>>,
    pub(crate) owners: Mutex<HashMap<String, String>>,
    pub(crate) fails: Mutex<Option<Status>>,
    /// The orders and products it fails about.
    pub(crate) broken: Mutex<HashMap<String, Status>>,
    hold: Mutex<Option<Hold>>,
}

impl FakeStore {
    /// The next answer about received products is read, told by the first channel, and held until the second.
    pub(crate) fn hold_next(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (answered, seen) = oneshot::channel();
        let (go, release) = oneshot::channel();
        *self.hold.lock().unwrap() = Some(Hold { answered, release });
        (seen, go)
    }

    fn failure(&self, id: &str) -> Result<(), Error> {
        let status = self
            .fails
            .lock()
            .unwrap()
            .or(self.broken.lock().unwrap().get(id).copied());
        status.map_or(Ok(()), |s| Err(Error::new(s, "scripted answer")))
    }
}

#[async_trait]
impl Orders for FakeStore {
    async fn order_owner(&self, order_id: String) -> Result<Option<String>, Error> {
        self.failure(&order_id)?;
        Ok(self.owners.lock().unwrap().get(&order_id).cloned())
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<storeapi::Order>, Error> {
        unreachable!("no review asks this")
    }

    async fn received_products(
        &self,
        user_id: String,
        product_ids: Vec<String>,
    ) -> Result<Vec<ReceivedProduct>, Error> {
        for id in &product_ids {
            self.failure(id)?;
        }
        let answer = {
            let received = self.received.lock().unwrap();
            product_ids
                .into_iter()
                .map(|product_id| ReceivedProduct {
                    received: received.contains(&(user_id.clone(), product_id.clone())),
                    product_id,
                })
                .collect()
        };
        let hold = self.hold.lock().unwrap().take();
        if let Some(hold) = hold {
            let _ = hold.answered.send(());
            let _ = hold.release.await;
        }
        Ok(answer)
    }

    async fn family_product_ids(&self, _product_id: String) -> Result<Vec<String>, Error> {
        unreachable!("no review asks this")
    }
}

pub(crate) struct Kit {
    pub(crate) pool: PgPool,
    pub(crate) svc: Arc<Service>,
    pub(crate) author: Arc<dyn Author>,
    pub(crate) store: Arc<FakeStore>,
}

pub(crate) async fn kit(pool: &PgPool) -> Kit {
    kit_over(pool, Arc::new(FakeStore::default())).await
}

/// Another process of the module beside the same `store`.
pub(crate) async fn kit_over(pool: &PgPool, store: Arc<FakeStore>) -> Kit {
    let (svc, author) = author_over(pool, store.clone()).await;
    Kit {
        pool: pool.clone(),
        svc,
        author,
        store,
    }
}

impl Kit {
    /// A new user who received a new product.
    pub(crate) async fn buyer(&self) -> (String, String) {
        let pair = (uuid(&self.pool).await, uuid(&self.pool).await);
        self.store.received.lock().unwrap().push(pair.clone());
        pair
    }

    pub(crate) async fn save(&self, user: &str, product: &str, review: ReviewDraft) -> Result<SentVersion, Error> {
        self.author
            .save_review(Identity::user(user), product.into(), review)
            .await
    }

    pub(crate) async fn mine(&self, user: &str, product: &str) -> Option<MyReview> {
        self.author
            .my_review(Identity::user(user), product.into())
            .await
            .unwrap()
    }

    pub(crate) async fn delete(&self, user: &str, product: &str) {
        self.author
            .delete_review(Identity::user(user), product.into())
            .await
            .unwrap();
    }

    pub(crate) async fn execute(&self, sql: &'static str, id: &str) {
        sqlx::query(sql).bind(id).execute(&self.pool).await.unwrap();
    }

    pub(crate) async fn publish(&self, user: &str) {
        self.execute(
            "DELETE FROM opinions.review_versions v USING opinions.reviews r \
              WHERE r.id = v.review_id AND r.user_id = $1 AND v.state = 'published'",
            user,
        )
        .await;
        self.execute(
            "UPDATE opinions.review_versions v SET state = 'published', decided_at = now() \
               FROM opinions.reviews r WHERE r.id = v.review_id AND r.user_id = $1",
            user,
        )
        .await;
    }

    pub(crate) async fn review_id(&self, user: &str) -> String {
        sqlx::query_scalar("SELECT id FROM opinions.reviews WHERE user_id = $1")
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub(crate) async fn changes(&self, user: &str) -> i32 {
        sqlx::query_scalar("SELECT COALESCE((SELECT changes FROM opinions.daily_changes WHERE user_id = $1), 0)")
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub(crate) async fn has_review(&self, user: &str) -> bool {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM opinions.reviews WHERE user_id = $1)")
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// The token and the attempts of the check of the user's one review.
    pub(crate) async fn check(&self, user: &str) -> (String, i32) {
        sqlx::query_as(
            "SELECT c.token, c.attempts FROM opinions.review_checks c \
               JOIN opinions.reviews r ON r.id = c.review_id WHERE r.user_id = $1",
        )
        .bind(user)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// The published reviews per star, one to five, and the revision.
    pub(crate) async fn totals(&self, product: &str) -> Option<([i64; 5], i64)> {
        type Row = (i64, i64, i64, i64, i64, i64);
        let row: Option<Row> = sqlx::query_as(
            "SELECT stars_1, stars_2, stars_3, stars_4, stars_5, revision FROM opinions.product_totals WHERE product_id = $1",
        )
        .bind(product)
        .fetch_optional(&self.pool)
        .await
        .unwrap();
        row.map(|(a, b, c, d, e, revision)| ([a, b, c, d, e], revision))
    }

    /// Waits until `calls` transactions are parked on the user's lock; `ended` tells that one ran past it.
    pub(crate) async fn wait_parked(&self, user: &str, calls: i64, ended: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let parked: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted \
                  AND ((classid::bigint << 32) | objid::bigint) = hashtextextended('opinions.user/' || $1, 0)",
            )
            .bind(user)
            .fetch_one(&self.pool)
            .await
            .unwrap();
            if parked >= calls {
                return;
            }
            assert!(!ended(), "a call ran past the held user lock");
            assert!(Instant::now() < deadline, "the calls never parked on the user lock");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits until another transaction waits for a lock that `holder` has.
    pub(crate) async fn wait_blocked_by(&self, holder: &mut sqlx::PgConnection) {
        let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
            .fetch_one(holder)
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY (pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&self.pool)
            .await
            .unwrap();
            if blocked {
                return;
            }
            assert!(Instant::now() < deadline, "nothing waits for the held lock");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Two sends of one user held at their lock together, then let go.
    pub(crate) async fn two_at_once(&self, user: &str, product: &str) -> Vec<Result<SentVersion, Error>> {
        let mut gate = self.pool.begin().await.unwrap();
        sqlx::query("SELECT opinions.lock_user($1)")
            .bind(user)
            .execute(&mut *gate)
            .await
            .unwrap();
        let racers: Vec<_> = (1..=2)
            .map(|stars| {
                let (author, user, product) = (self.author.clone(), Identity::user(user), product.to_owned());
                tokio::spawn(async move { author.save_review(user, product, draft(stars)).await })
            })
            .collect();
        self.wait_parked(user, 2, || racers.iter().any(|r| r.is_finished()))
            .await;
        gate.commit().await.unwrap();
        let mut answers = Vec::new();
        for racer in racers {
            answers.push(racer.await.unwrap());
        }
        answers
    }
}

pub(crate) fn draft(stars: i64) -> ReviewDraft {
    ReviewDraft {
        stars,
        text: format!("text {stars}"),
        signature: "Ann".into(),
        language: "pl".into(),
    }
}
