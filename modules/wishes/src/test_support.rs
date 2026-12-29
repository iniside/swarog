//! The module over a test database and a scripted `store`, shared by the tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use lifecycle::{Context, Module};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;
use storeapi::{
    ApprovalState, ApprovalVerdict, AskedFamily, CartLine, CartQuote, CheckoutSession, CodeMatch, CompanyApproval,
    CompanyApprovalPage, CompanyOrder, CompanyOrderPage, CompanyPrice, CompanyQuote, DeliveryMethod, FamilyCard,
    FamilyFilter, FamilyPage, FamilySort, FamilyView, LocalText, Order, OrderPage, Orders, PaymentOption, ProductCheck,
    ProductPage, ProductView, ReceivedProduct, Storefront, WaitingApprovals,
};
use tokio::sync::oneshot;
use wishesapi::Wishlist;

use crate::{Service, WishesModule};

/// Stops one answer of the store between its reading and its return.
struct Hold {
    answered: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

/// A `store` that knows the families of its products, or answers `fails` instead.
#[derive(Default)]
pub(crate) struct FakeStore {
    /// The products of each family; one in none is unknown.
    pub(crate) families: Mutex<Vec<Vec<String>>>,
    /// Products a delivery method is sold as: `family_cards` leaves them out.
    pub(crate) no_goods: Mutex<Vec<String>>,
    /// The answers of `check_products` by product id; a product without one is unknown.
    pub(crate) checks: Mutex<HashMap<String, ProductCheck>>,
    pub(crate) fails: Mutex<Option<Status>>,
    /// A product that fails every call of `check_products` it is in.
    pub(crate) poison: Mutex<Option<String>>,
    /// The ids of each `check_products` call that was answered.
    pub(crate) checked: Mutex<Vec<Vec<String>>>,
    /// The answers of `get_family` by product id; a product without one is unknown.
    pub(crate) views: Mutex<HashMap<String, FamilyView>>,
    /// What `get_family` does instead of answering.
    pub(crate) view_away: Mutex<Option<Away>>,
    hold: Mutex<Option<Hold>>,
}

/// How a call of the store fails to answer.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Away {
    Refuses(Status),
    Silent,
}

impl FakeStore {
    /// The next answer about cards is read, told by the first channel, and held until the second.
    pub(crate) fn hold_next(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (answered, seen) = oneshot::channel();
        let (go, release) = oneshot::channel();
        *self.hold.lock().unwrap() = Some(Hold { answered, release });
        (seen, go)
    }

    pub(crate) fn sells(&self, product: &str, price: i64, available: i64) {
        self.sets(product, price, available, true);
    }

    pub(crate) fn sets(&self, product: &str, price: i64, available: i64, on_sale: bool) {
        let check = ProductCheck {
            product_id: product.into(),
            title: "A product".into(),
            source: "own".into(),
            price,
            currency: "PLN".into(),
            on_sale,
            available,
        };
        self.checks.lock().unwrap().insert(product.into(), check);
    }

    fn failure(&self) -> Result<(), Error> {
        let status = *self.fails.lock().unwrap();
        status.map_or(Ok(()), |s| Err(Error::new(s, "scripted answer")))
    }
}

/// The `accounts` that knows where a mail to each user goes, or answers `fails` instead.
#[derive(Default)]
pub(crate) struct FakeContacts {
    /// A user without an entry has no address.
    pub(crate) of: Mutex<HashMap<String, UserContact>>,
    pub(crate) fails: Mutex<Option<Status>>,
}

impl FakeContacts {
    pub(crate) fn sets(&self, user: &str, verified: bool, language: &str) {
        let contact = UserContact::Address {
            email: format!("{user}@mail.example"),
            verified,
            language: language.into(),
            guest: None,
        };
        self.of.lock().unwrap().insert(user.into(), contact);
    }
}

#[async_trait]
impl Contacts for FakeContacts {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        if let Some(status) = *self.fails.lock().unwrap() {
            return Err(Error::new(status, "scripted answer"));
        }
        let known = self.of.lock().unwrap().get(&user_id).cloned();
        Ok(known.unwrap_or(UserContact::NoAddress))
    }
}

#[async_trait]
impl Orders for FakeStore {
    async fn family_product_ids(&self, product_id: String) -> Result<Vec<String>, Error> {
        self.failure()?;
        let families = self.families.lock().unwrap();
        let family = families.iter().find(|f| f.contains(&product_id));
        Ok(family.cloned().unwrap_or_default())
    }

    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        unreachable!("no list asks this")
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<Order>, Error> {
        unreachable!("no list asks this")
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<ReceivedProduct>, Error> {
        unreachable!("no list asks this")
    }
}

fn card(id: String) -> FamilyCard {
    FamilyCard {
        id,
        source: "own".into(),
        name: "A product".into(),
        names: LocalText::default(),
        tagline: LocalText::default(),
        badge: LocalText::default(),
        tags: Vec::new(),
        category: None,
        image: None,
        rating: None,
        variants: Vec::new(),
    }
}

#[async_trait]
impl Storefront for FakeStore {
    async fn family_cards(&self, product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error> {
        self.failure()?;
        assert!(product_ids.len() <= storeapi::MAX_CARD_PRODUCTS);
        let answer = {
            let families = self.families.lock().unwrap();
            let no_goods = self.no_goods.lock().unwrap();
            let asked = families.iter().enumerate().filter_map(|(at, family)| {
                let product_ids: Vec<String> = family
                    .iter()
                    .filter(|id| product_ids.contains(id) && !no_goods.contains(id))
                    .cloned()
                    .collect();
                (!product_ids.is_empty()).then(|| AskedFamily {
                    product_ids,
                    card: card(format!("family-{at}")),
                })
            });
            asked.collect()
        };
        let hold = self.hold.lock().unwrap().take();
        if let Some(hold) = hold {
            let _ = hold.answered.send(());
            let _ = hold.release.await;
        }
        Ok(answer)
    }

    async fn list_products(&self, _cursor: String, _limit: i64) -> Result<ProductPage, Error> {
        unreachable!("no list asks this")
    }

    async fn get_product(&self, _product_id: String) -> Result<ProductView, Error> {
        unreachable!("no list asks this")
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
        unreachable!("no list asks this")
    }

    async fn get_family(&self, family_id: String) -> Result<FamilyView, Error> {
        self.failure()?;
        let away = *self.view_away.lock().unwrap();
        match away {
            Some(Away::Refuses(status)) => return Err(Error::new(status, "scripted answer")),
            Some(Away::Silent) => std::future::pending().await,
            None => {}
        }
        let known = self.views.lock().unwrap().get(&family_id).cloned();
        known.ok_or_else(|| Error::new(Status::NotFound, "no such product"))
    }

    async fn check_products(&self, product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error> {
        self.failure()?;
        assert!(product_ids.len() <= storeapi::MAX_CART_LINES);
        let poison = self.poison.lock().unwrap().clone();
        if poison.is_some_and(|id| product_ids.contains(&id)) {
            return Err(Error::internal("scripted poison"));
        }
        self.checked.lock().unwrap().push(product_ids.clone());
        let checks = self.checks.lock().unwrap();
        Ok(product_ids.iter().filter_map(|id| checks.get(id).cloned()).collect())
    }

    async fn products_by_code(&self, _codes: Vec<String>) -> Result<Vec<CodeMatch>, Error> {
        unreachable!("no list asks this")
    }

    async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error> {
        unreachable!("no list asks this")
    }

    async fn quote_cart(
        &self,
        _lines: Vec<CartLine>,
        _code: Option<String>,
        _delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        unreachable!("no list asks this")
    }

    async fn company_prices(
        &self,
        _identity: Identity,
        _company_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error> {
        unreachable!("no list asks this")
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
        unreachable!("no list asks this")
    }

    async fn list_payment_providers(&self) -> Result<Vec<PaymentOption>, Error> {
        unreachable!("no list asks this")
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
        unreachable!("no list asks this")
    }

    async fn begin_payment(
        &self,
        _identity: Identity,
        _order_id: String,
        _provider: String,
        _return_url: Option<String>,
        _method: Option<String>,
    ) -> Result<CheckoutSession, Error> {
        unreachable!("no list asks this")
    }

    async fn my_orders(&self, _identity: Identity, _cursor: String, _limit: i64) -> Result<OrderPage, Error> {
        unreachable!("no list asks this")
    }

    async fn get_my_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn company_orders(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyOrderPage, Error> {
        unreachable!("no list asks this")
    }

    async fn company_order(
        &self,
        _identity: Identity,
        _company_id: String,
        _order_id: String,
    ) -> Result<CompanyOrder, Error> {
        unreachable!("no list asks this")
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
        unreachable!("no list asks this")
    }

    async fn my_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no list asks this")
    }

    async fn my_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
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
        unreachable!("no list asks this")
    }

    async fn withdraw_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_state: Option<ApprovalState>,
        _seen_revision: i64,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _state: Option<ApprovalState>,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no list asks this")
    }

    async fn waiting_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
    ) -> Result<WaitingApprovals, Error> {
        unreachable!("no list asks this")
    }

    async fn company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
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
        unreachable!("no list asks this")
    }

    async fn put_card_on_order(
        &self,
        _identity: Identity,
        _order_id: String,
        _card_id: String,
    ) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn take_card_off_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn pay_order_with_card(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn cancel_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }
}

/// The module over a `store` that knows no product.
pub(crate) async fn wishlist(pool: &PgPool) -> Arc<dyn Wishlist> {
    wishlist_over(pool, Arc::default()).await
}

/// The module registered, migrated and wired over `pool` and `store`; the capability it provides.
pub(crate) async fn wishlist_over(pool: &PgPool, store: Arc<FakeStore>) -> Arc<dyn Wishlist> {
    asyncevents::Plane::new(pool.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    ctx.registry()
        .provide::<dyn Orders>(storeapi::orders_rpc::REGISTRY_KEY, store.clone());
    ctx.registry()
        .provide::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY, store);
    ctx.registry().provide::<dyn Contacts>(
        accountsapi::contacts_rpc::REGISTRY_KEY,
        Arc::new(FakeContacts::default()),
    );
    let m = WishesModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    assert_eq!(ctx.contributions(opsapi::SLOT).len(), 8);
    ctx.registry()
        .require::<dyn Wishlist>(wishesapi::wishlist_rpc::REGISTRY_KEY)
}

/// The module's service of a shop at `shop`, over the tables [`wishlist_over`] makes.
pub(crate) async fn alerts_over(pool: &PgPool, store: Arc<FakeStore>, shop: Option<&str>) -> Arc<Service> {
    wishlist_over(pool, store.clone()).await;
    let svc = Service::new(pool.clone(), shop.map(|shop| shop.parse().unwrap()));
    let _ = svc.storefront.set(store);
    Arc::new(svc)
}

pub(crate) async fn uuid(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Puts a product on the list as added `micros` microseconds after the start of 2026.
pub(crate) async fn plant(pool: &PgPool, user: &str, product: &str, micros: i64) {
    sqlx::query(
        "INSERT INTO wishes.items (user_id, product_id, added_at) \
         VALUES ($1, $2, timestamptz '2026-01-01T00:00:00Z' + $3 * interval '1 microsecond')",
    )
    .bind(user)
    .bind(product)
    .bind(micros)
    .execute(pool)
    .await
    .unwrap();
}

pub(crate) async fn products_of(wishlist: &Arc<dyn Wishlist>, user: &str) -> Vec<String> {
    let list = wishlist.my_list(Identity::user(user.to_string())).await.unwrap();
    list.items.into_iter().map(|wish| wish.product_id).collect()
}

/// An empty database, its name and a pool over it: a sweep takes every tombstone of its database, so a
/// test that says which ones it leaves needs its own. The caller ends with [`drop_database`].
pub(crate) async fn own_database(shared: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'wishes_test_' || replace(gen_random_uuid()::text, '-', '')")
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
