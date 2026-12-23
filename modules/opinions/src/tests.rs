use std::sync::Arc;

use async_trait::async_trait;
use lifecycle::{Context, Module};
use opinionsapi::{Author, MyReview, ReviewVersion, SentState, SentVersion};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{Orders, Storefront};
use testdb::test_pool;

use crate::test_support::FakeStore;
use crate::OpinionsModule;

struct NoStore;

#[async_trait]
impl Orders for NoStore {
    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        Err(Error::new(Status::Unavailable, "store offline"))
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<storeapi::Order>, Error> {
        Err(Error::new(Status::Unavailable, "store offline"))
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<storeapi::ReceivedProduct>, Error> {
        Err(Error::new(Status::Unavailable, "store offline"))
    }

    async fn family_product_ids(&self, _product_id: String) -> Result<Vec<String>, Error> {
        Err(Error::new(Status::Unavailable, "store offline"))
    }
}

async fn author(pool: &PgPool) -> Arc<dyn Author> {
    author_over(pool, Arc::new(NoStore), Arc::new(FakeStore::default()))
        .await
        .1
}

/// The module registered, migrated and wired over this `store`, its workers not started; its service and
/// the capability it provides.
pub(crate) async fn author_over(
    pool: &PgPool,
    orders: Arc<dyn Orders>,
    storefront: Arc<dyn Storefront>,
) -> (Arc<crate::Service>, Arc<dyn Author>) {
    asyncevents::Plane::new(pool.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    ctx.registry()
        .provide::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY, orders);
    ctx.registry()
        .provide::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY, storefront);
    let m = OpinionsModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    assert_eq!(ctx.contributions(opsapi::SLOT).len(), 4);
    let author = ctx
        .registry()
        .require::<dyn Author>(opinionsapi::author_rpc::REGISTRY_KEY);
    (m.svc(), author)
}

pub(crate) async fn uuid(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn plant_review(pool: &PgPool, user: &str, product: &str) -> String {
    sqlx::query_scalar(
        "INSERT INTO opinions.reviews (user_id, product_id, verified) VALUES ($1, $2, true) RETURNING id",
    )
    .bind(user)
    .bind(product)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A version whose text and signature name its number, with one star per number.
async fn plant_version(
    pool: &PgPool,
    review: &str,
    version: i64,
    state: &str,
    reason: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO opinions.review_versions \
           (review_id, version, state, stars, body, signature, language, reason, sent_at, decided_at) \
         VALUES ($1, $2, $3, $2::smallint, 'text ' || $2, 'name ' || $2, 'pl', $4, '2026-01-02T03:04:05.000006Z', \
                 CASE WHEN $3 <> 'waiting' THEN now() END)",
    )
    .bind(review)
    .bind(version)
    .bind(state)
    .bind(reason)
    .execute(pool)
    .await
    .map(|_| ())
}

fn content(version: i64) -> ReviewVersion {
    ReviewVersion {
        version,
        stars: version,
        text: format!("text {version}"),
        signature: format!("name {version}"),
        language: "pl".into(),
        sent_at: "2026-01-02T03:04:05.000006Z".into(),
    }
}

pub(crate) async fn forget(pool: &PgPool, user: &str) {
    for table in ["reviews", "daily_changes", "purged_users"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM opinions.{table} WHERE user_id = $1"
        )))
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn my_review_shows_the_published_version_beside_the_one_that_waits_or_was_rejected() {
    let Some(pool) = test_pool().await else { return };
    let author = author(&pool).await;
    let (user, product) = (uuid(&pool).await, uuid(&pool).await);
    let mine = || author.my_review(Identity::user(user.clone()), product.clone());
    assert_eq!(mine().await.unwrap(), None);

    let review = plant_review(&pool, &user, &product).await;
    plant_version(&pool, &review, 1, "waiting", None).await.unwrap();
    let mut want = MyReview {
        product_id: product.clone(),
        published: None,
        sent: Some(SentVersion {
            state: SentState::Waiting,
            reason: None,
            content: content(1),
        }),
        hidden: false,
        hidden_reason: None,
        verified: true,
        reply: None,
    };
    assert_eq!(mine().await.unwrap(), Some(want.clone()));

    sqlx::query("UPDATE opinions.review_versions SET state = 'published', decided_at = now() WHERE review_id = $1")
        .bind(&review)
        .execute(&pool)
        .await
        .unwrap();
    want.published = Some(content(1));
    want.sent = None;
    assert_eq!(mine().await.unwrap(), Some(want.clone()));

    plant_version(&pool, &review, 2, "rejected", Some("names a courier"))
        .await
        .unwrap();
    want.sent = Some(SentVersion {
        state: SentState::Rejected,
        reason: Some("names a courier".into()),
        content: content(2),
    });
    assert_eq!(mine().await.unwrap(), Some(want.clone()));

    sqlx::query("INSERT INTO opinions.replies (review_id, body) VALUES ($1, 'Thank you')")
        .bind(&review)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE opinions.reviews SET verified = false, hidden_at = now(), hidden_reason = 'spam' WHERE id = $1",
    )
    .bind(&review)
    .execute(&pool)
    .await
    .unwrap();
    want.reply = Some("Thank you".into());
    want.hidden = true;
    want.hidden_reason = Some("spam".into());
    want.verified = false;
    assert_eq!(mine().await.unwrap(), Some(want));

    let other_user = Identity::user(uuid(&pool).await);
    assert_eq!(author.my_review(other_user, product.clone()).await.unwrap(), None);
    let other_product = uuid(&pool).await;
    let me = Identity::user(user.clone());
    assert_eq!(author.my_review(me, other_product).await.unwrap(), None);
    forget(&pool, &user).await;
}

/// The pool cannot connect, so an answer shows that no statement ran.
#[tokio::test]
async fn a_malformed_product_id_is_no_review_and_a_dead_database_is_an_error() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap();
    let svc = crate::Service::new(pool);
    let user = Identity::user("u".to_string());
    for id in ["", "p1", "00000000-0000-4000-8000-00000000000g"] {
        assert_eq!(svc.my_review(user.clone(), id.into()).await.unwrap(), None, "{id:?}");
    }
    let id = "00000000-0000-4000-8000-000000000001".to_string();
    let err = svc.my_review(user, id).await.unwrap_err();
    assert_eq!(err.status, Status::Internal);
}

#[tokio::test]
async fn the_tables_hold_one_review_per_user_and_product_and_one_version_beside_the_published_one() {
    let Some(pool) = test_pool().await else { return };
    author(&pool).await;
    let (user, product) = (uuid(&pool).await, uuid(&pool).await);
    let review = plant_review(&pool, &user, &product).await;
    let violated = |r: Result<(), sqlx::Error>| match r {
        Err(sqlx::Error::Database(e)) => e.constraint().unwrap_or_default().to_owned(),
        other => panic!("expected a constraint violation, got {other:?}"),
    };

    let twice = sqlx::query("INSERT INTO opinions.reviews (user_id, product_id, verified) VALUES ($1, $2, true)")
        .bind(&user)
        .bind(&product)
        .execute(&pool)
        .await
        .map(|_| ());
    assert_eq!(violated(twice), "reviews_user_product_key");

    plant_version(&pool, &review, 1, "published", None).await.unwrap();
    let second = plant_version(&pool, &review, 2, "published", None).await;
    assert_eq!(violated(second), "review_versions_published_idx");
    let mute = plant_version(&pool, &review, 2, "rejected", None).await;
    assert_eq!(violated(mute), "review_versions_reason_check");
    plant_version(&pool, &review, 2, "waiting", None).await.unwrap();
    let third = plant_version(&pool, &review, 3, "rejected", Some("r")).await;
    assert_eq!(violated(third), "review_versions_sent_idx");

    sqlx::query("INSERT INTO opinions.review_checks (review_id) VALUES ($1)")
        .bind(&review)
        .execute(&pool)
        .await
        .unwrap();
    forget(&pool, &user).await;
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM opinions.review_versions WHERE review_id = $1) \
              + (SELECT count(*) FROM opinions.review_checks WHERE review_id = $1)",
    )
    .bind(&review)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0, "deleting a review leaves neither its versions nor its check");
}
