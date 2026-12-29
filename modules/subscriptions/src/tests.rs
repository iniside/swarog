use std::sync::Arc;

use opsapi::Status;
use paymentsapi::Providers;
use sqlx::PgPool;
use storeapi::Storefront;
use subscriptionsapi::{Offer, Offers, MAX_ASKED_PRODUCTS};
use testdb::test_pool;

use crate::fake_shop::FakeShop;
use crate::offers::{save_offer, Terms};
use crate::service::Service;

/// Runs the test over an empty database, dropped afterwards: the page lists every offer of its database, and a dev
/// server reads the shared one. No `FORCE`: it may not stop an autovacuum worker, which the server does itself.
pub(crate) async fn on_own_database(test: impl AsyncFnOnce(PgPool)) {
    let Some(shared) = test_pool().await else { return };
    let database: String =
        sqlx::query_scalar("SELECT 'subscriptions_test_' || replace(gen_random_uuid()::text, '-', '')")
            .fetch_one(&shared)
            .await
            .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let options = testdb::dsn().parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options.database(&database))
        .await
        .unwrap();
    test(own.clone()).await;
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
}

/// The module over an empty shop with an armed provider, open when it has the shop's address.
pub(crate) async fn service(pool: &PgPool, open: bool) -> (Arc<Service>, Arc<FakeShop>) {
    crate::schema::ddl(pool).run().await.unwrap();
    let mut svc = Service::new(pool.clone());
    svc.shop = open.then(|| "https://shop.example/kovan/".parse().unwrap());
    let shop = Arc::new(FakeShop::new());
    let _ = svc.storefront.set(shop.clone() as Arc<dyn Storefront>);
    let _ = svc.providers.set(shop.clone() as Arc<dyn Providers>);
    (Arc::new(svc), shop)
}

/// A new product on sale.
pub(crate) async fn product(pool: &PgPool, shop: &FakeShop, title: &str) -> String {
    let id: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap();
    shop.products.lock().unwrap().push((id.clone(), title.into(), true));
    id
}

fn put_off_sale(shop: &FakeShop, id: &str) {
    let mut products = shop.products.lock().unwrap();
    products.iter_mut().find(|p| p.0 == id).unwrap().2 = false;
}

async fn offer(pool: &PgPool, id: &str, active: bool) {
    let terms = Terms {
        active,
        discount_percent: 10,
        rhythms: vec![1, 3],
    };
    assert!(save_offer(pool, id, &terms, None, "ann").await.unwrap());
}

#[tokio::test]
async fn only_an_offer_of_a_product_on_sale_is_told_and_only_while_a_provider_is_armed() {
    on_own_database(async |pool| {
        let (svc, shop) = service(&pool, true).await;
        let [on, off, gone, bare] = [
            product(&pool, &shop, "On").await,
            product(&pool, &shop, "Off").await,
            product(&pool, &shop, "Gone").await,
            product(&pool, &shop, "Bare").await,
        ];
        for (id, active) in [(&on, true), (&off, false), (&gone, true)] {
            offer(&pool, id, active).await;
        }
        let ask = async || {
            let ids = [&on, &on, &off, &gone, &bare, "no-id", "nul\0"].map(str::to_owned);
            svc.list_offers(ids.to_vec()).await.unwrap()
        };
        let told = |id: &String| Offer {
            product_id: id.clone(),
            discount_percent: 10,
            rhythms: vec![1, 3],
        };
        let mut both = [told(&on), told(&gone)];
        both.sort_by(|a, b| a.product_id.cmp(&b.product_id));
        assert_eq!(ask().await, both);

        put_off_sale(&shop, &gone);
        assert_eq!(ask().await, [told(&on)]);
        *shop.armed.lock().unwrap() = Ok(false);
        assert_eq!(ask().await, []);
    })
    .await;
}

/// `NotFound` is what an older process answers.
#[tokio::test]
async fn a_module_that_does_not_answer_is_an_error_and_never_no_offer() {
    on_own_database(async |pool| {
        let (svc, shop) = service(&pool, true).await;
        let id = product(&pool, &shop, "Oil").await;
        offer(&pool, &id, true).await;
        for status in [Status::Unavailable, Status::NotFound, Status::Internal] {
            *shop.armed.lock().unwrap() = Err(status);
            let refused = svc.list_offers(vec![id.clone()]).await.unwrap_err();
            assert_eq!(refused.status, Status::Unavailable, "payments: {status:?}");
            *shop.armed.lock().unwrap() = Ok(true);

            *shop.store_fails.lock().unwrap() = Some(status);
            let refused = svc.list_offers(vec![id.clone()]).await.unwrap_err();
            assert_eq!(refused.status, Status::Unavailable, "store: {status:?}");
            *shop.store_fails.lock().unwrap() = None;
            assert_eq!(svc.list_offers(vec![id.clone()]).await.unwrap().len(), 1, "asked again");
        }
    })
    .await;
}

#[tokio::test]
async fn a_hundred_products_are_asked_about_in_two_calls_and_more_are_refused() {
    on_own_database(async |pool| {
        let (svc, shop) = service(&pool, true).await;
        let mut ids = Vec::new();
        for _ in 0..MAX_ASKED_PRODUCTS {
            let id = product(&pool, &shop, "Oil").await;
            offer(&pool, &id, true).await;
            ids.push(id);
        }
        let offers = svc.list_offers(ids.clone()).await.unwrap();
        assert_eq!(offers.len(), MAX_ASKED_PRODUCTS);
        assert_eq!(*shop.checked.lock().unwrap(), [50, 50]);
        ids.push(ids[0].clone());
        assert_eq!(svc.list_offers(ids).await.unwrap_err().status, Status::Invalid);
    })
    .await;
}

#[tokio::test]
async fn no_offer_is_told_while_nobody_can_start_and_nobody_is_asked() {
    on_own_database(async |pool| {
        let (svc, shop) = service(&pool, false).await;
        let id = product(&pool, &shop, "Oil").await;
        offer(&pool, &id, true).await;
        *shop.store_fails.lock().unwrap() = Some(Status::Unavailable);
        assert_eq!(svc.list_offers(vec![id]).await.unwrap(), []);
        assert!(shop.checked.lock().unwrap().is_empty());
        let too_many = vec![String::new(); MAX_ASKED_PRODUCTS + 1];
        assert_eq!(svc.list_offers(too_many).await.unwrap_err().status, Status::Invalid);
    })
    .await;
}
