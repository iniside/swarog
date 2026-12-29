//! The module over a scripted `store`, shared by the tests.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use opinionsapi::{Author, MyReview, ReviewDraft, SentVersion};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{
    ApprovalState, ApprovalVerdict, AskedFamily, CartLine, CartQuote, CheckoutSession, CodeMatch, CompanyApproval,
    CompanyApprovalPage, CompanyOrder, CompanyOrderPage, CompanyPrice, CompanyQuote, DeliveryMethod, FamilyFilter,
    FamilyPage, FamilySort, FamilyView, Order, OrderPage, Orders, PaymentOption, ProductCheck, ProductPage,
    ProductView, ReceivedProduct, Storefront, WaitingApprovals,
};
use tokio::sync::oneshot;

use crate::tests::{author_over, uuid};
use crate::Service;

/// Stops one answer of the store between its reading and its return.
pub(crate) struct Hold {
    answered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

/// A `store` that knows who received what, whose an order is and the families of its products, or answers `fails` instead.
#[derive(Default)]
pub(crate) struct FakeStore {
    pub(crate) received: Mutex<Vec<(String, String)>>,
    pub(crate) owners: Mutex<HashMap<String, String>>,
    /// The products of each family; one in none is unknown.
    pub(crate) families: Mutex<Vec<Vec<String>>>,
    pub(crate) off_sale: Mutex<HashSet<String>>,
    /// `check_products` alone fails.
    pub(crate) check_fails: Mutex<Option<Status>>,
    /// `check_products` alone never answers.
    pub(crate) check_silent: Mutex<bool>,
    /// The ids of each `check_products` call.
    pub(crate) checked: Mutex<Vec<Vec<String>>>,
    /// A product with no title here is titled "A product".
    pub(crate) titles: Mutex<HashMap<String, String>>,
    /// Products `check_products` leaves out.
    pub(crate) unlisted: Mutex<HashSet<String>>,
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

    async fn family_product_ids(&self, product_id: String) -> Result<Vec<String>, Error> {
        self.failure(&product_id)?;
        let families = self.families.lock().unwrap();
        Ok(families
            .iter()
            .find(|f| f.contains(&product_id))
            .cloned()
            .unwrap_or_default())
    }
}

#[async_trait]
impl Storefront for FakeStore {
    async fn check_products(&self, product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error> {
        self.checked.lock().unwrap().push(product_ids.clone());
        if *self.check_silent.lock().unwrap() {
            return std::future::pending().await;
        }
        if let Some(status) = *self.check_fails.lock().unwrap() {
            return Err(Error::new(status, "scripted answer"));
        }
        assert!(product_ids.len() <= storeapi::MAX_CART_LINES);
        let off_sale = self.off_sale.lock().unwrap();
        let titles = self.titles.lock().unwrap();
        let unlisted = self.unlisted.lock().unwrap();
        Ok(product_ids
            .into_iter()
            .filter(|id| !unlisted.contains(id))
            .map(|product_id| ProductCheck {
                title: titles.get(&product_id).cloned().unwrap_or_else(|| "A product".into()),
                source: String::new(),
                price: 1,
                currency: "PLN".into(),
                on_sale: !off_sale.contains(&product_id),
                available: 0,
                product_id,
            })
            .collect())
    }

    async fn list_products(&self, _cursor: String, _limit: i64) -> Result<ProductPage, Error> {
        unreachable!("no review asks this")
    }

    async fn get_product(&self, _product_id: String) -> Result<ProductView, Error> {
        unreachable!("no review asks this")
    }

    async fn list_families(
        &self,
        _cursor: String,
        _limit: i64,
        _filter: Option<FamilyFilter>,
        _sort: Option<FamilySort>,
        _query: Option<String>,
        _facets: Option<bool>,
    ) -> Result<FamilyPage, Error> {
        unreachable!("no review asks this")
    }

    async fn get_family(&self, _family_id: String) -> Result<FamilyView, Error> {
        unreachable!("no review asks this")
    }

    async fn family_cards(&self, _product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error> {
        unreachable!("no review asks this")
    }

    async fn products_by_code(&self, _codes: Vec<String>) -> Result<Vec<CodeMatch>, Error> {
        unreachable!("no review asks this")
    }

    async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error> {
        unreachable!("no review asks this")
    }

    async fn quote_cart(
        &self,
        _lines: Vec<CartLine>,
        _code: Option<String>,
        _delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        unreachable!("no review asks this")
    }

    async fn company_prices(
        &self,
        _identity: Identity,
        _company_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error> {
        unreachable!("no review asks this")
    }

    async fn quote_company_cart(
        &self,
        _identity: Identity,
        _company_id: String,
        _lines: Vec<CartLine>,
        _code: Option<String>,
        _delivery_method: Option<String>,
        _approval_id: Option<String>,
    ) -> Result<CompanyQuote, Error> {
        unreachable!("no review asks this")
    }

    async fn list_payment_providers(&self) -> Result<Vec<PaymentOption>, Error> {
        unreachable!("no review asks this")
    }

    async fn start_checkout(
        &self,
        _identity: Identity,
        _lines: Vec<CartLine>,
        _idempotency_key: String,
        _delivery_method: Option<String>,
        _shown_total: Option<i64>,
        _code: Option<String>,
        _company_id: Option<String>,
        _approval_id: Option<String>,
    ) -> Result<Order, Error> {
        unreachable!("no review asks this")
    }

    async fn begin_payment(
        &self,
        _identity: Identity,
        _order_id: String,
        _provider: String,
        _return_url: Option<String>,
        _method: Option<String>,
    ) -> Result<CheckoutSession, Error> {
        unreachable!("no review asks this")
    }

    async fn my_orders(&self, _identity: Identity, _cursor: String, _limit: i64) -> Result<OrderPage, Error> {
        unreachable!("no review asks this")
    }

    async fn get_my_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no review asks this")
    }

    async fn company_orders(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyOrderPage, Error> {
        unreachable!("no review asks this")
    }

    async fn company_order(
        &self,
        _identity: Identity,
        _company_id: String,
        _order_id: String,
    ) -> Result<CompanyOrder, Error> {
        unreachable!("no review asks this")
    }

    async fn ask_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _lines: Vec<CartLine>,
        _idempotency_key: String,
        _delivery_method: Option<String>,
        _shown_total: i64,
        _code: Option<String>,
        _note: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no review asks this")
    }

    async fn my_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no review asks this")
    }

    async fn my_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no review asks this")
    }

    async fn revise_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_state: Option<ApprovalState>,
        _seen_revision: i64,
        _lines: Vec<CartLine>,
        _idempotency_key: String,
        _delivery_method: Option<String>,
        _shown_total: i64,
        _code: Option<String>,
        _note: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no review asks this")
    }

    async fn withdraw_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_state: Option<ApprovalState>,
        _seen_revision: i64,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no review asks this")
    }

    async fn company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _state: Option<ApprovalState>,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no review asks this")
    }

    async fn waiting_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
    ) -> Result<WaitingApprovals, Error> {
        unreachable!("no review asks this")
    }

    async fn company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no review asks this")
    }

    async fn decide_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_revision: i64,
        _verdict: Option<ApprovalVerdict>,
        _comment: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no review asks this")
    }

    async fn put_card_on_order(
        &self,
        _identity: Identity,
        _order_id: String,
        _card_id: String,
    ) -> Result<Order, Error> {
        unreachable!("no review asks this")
    }

    async fn take_card_off_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no review asks this")
    }

    async fn pay_order_with_card(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no review asks this")
    }

    async fn cancel_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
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
    let (svc, author) = author_over(pool, store.clone(), store.clone()).await;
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

    /// Takes away the totals of the product and their events.
    pub(crate) async fn forget_product(&self, product: &str) {
        self.execute("DELETE FROM opinions.product_totals WHERE product_id = $1", product)
            .await;
        self.execute("DELETE FROM opinions.sent_totals WHERE product_id = $1", product)
            .await;
        asyncevents::testing::cleanup_events(&self.pool, "product_id", product)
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

/// An empty database, its name and a pool over it: a sweep takes every tombstone of its database, so a
/// test that plants one or fires the sweep needs its own. The caller ends with [`drop_database`].
pub(crate) async fn own_database(shared: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'opinions_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap();
    (database, own)
}

/// No `FORCE`: the server then stops an autovacuum worker in the database itself, which `FORCE` may not
/// do without superuser.
pub(crate) async fn drop_database(shared: &PgPool, database: &str, own: PgPool) {
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
}
