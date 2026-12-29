//! The modules of store-svc against a live edge of `companies`: the questions who may buy for a company,
//! who may see its orders and who decides about a request go over it, and an older peer or none at all is never a "no" and does not make the process unready.

use std::sync::Arc;

use companiesapi::{Company, CompanyDirectory, CompanyName, CompanyRole, FoundCompany, OrderLimit};
use lifecycle::{Context, ProcessWiring};
use opsapi::{Error, Identity, Status};
use storeapi::{
    ApprovalState, ApprovalVerdict, CartLine, CatalogFeed, CompanyOrderPage, CompanyPrice, Offer, PriceSource,
    ProductDecl, ProductKind, ProductTexts, Storefront, COMPANY_APPROVALS_NOT_ALLOWED, COMPANY_APPROVAL_NOT_NEEDED,
    COMPANY_NOT_ALLOWED, COMPANY_NO_ANSWER, COMPANY_ORDERS_NOT_ALLOWED, COMPANY_OVER_LIMIT,
};

const COMPANY: &str = "00000000-0000-4000-8000-00000000c001";

/// `anna` and `mary` may buy, `anna` up to 999 net. Without a limit the field is absent on the wire, as an older
/// `companies` leaves it out.
struct Companies;

#[async_trait::async_trait]
impl CompanyDirectory for Companies {
    async fn company_for_buyer(&self, user_id: String, company_id: String) -> Result<Option<Company>, Error> {
        let limit = || OrderLimit {
            amount: 999,
            currency: "PLN".into(),
        };
        Ok(["anna", "mary"].contains(&user_id.as_str()).then(|| Company {
            id: company_id,
            order_limit: (user_id == "anna").then(limit),
            ..Company::default()
        }))
    }

    async fn company_by_number(&self, _: String) -> Result<Option<FoundCompany>, Error> {
        unreachable!("no buyer asks this")
    }

    async fn company_names(&self, _: Vec<String>) -> Result<Vec<CompanyName>, Error> {
        unreachable!("no buyer asks this")
    }

    async fn company_role(&self, user_id: String, _: String) -> Result<Option<CompanyRole>, Error> {
        Ok(match user_id.as_str() {
            "anna" => Some(CompanyRole::Buyer),
            "adam" => Some(CompanyRole::Accountant),
            "mary" => Some(CompanyRole::Manager),
            _ => None,
        })
    }
}

fn peer(knows_the_call: bool) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if knows_the_call {
        companiesrpc::company_directory_rpc::register_server(&mut server, Arc::new(Companies));
    }
    let ca = edge::shared_dev_ca().unwrap();
    server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap()
}

/// The process whose `companies` is at `address`.
async fn process(pool: &sqlx::PgPool, address: String) -> Context {
    let modules = store_svc::modules(&ProcessWiring::new().with_peer("companies", address));
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    for module in &modules {
        module.register(&ctx).unwrap();
    }
    let store = modules.iter().find(|module| module.name() == "store").unwrap();
    store.migrate(&ctx).await.unwrap();
    for module in &modules {
        module.init(&ctx).unwrap();
    }
    let checks = ctx.contributions::<httpmw::ReadyCheck>(httpmw::READINESS_SLOT);
    assert!(checks.iter().all(|check| check.name() != "stub:companies"));
    ctx
}

async fn storefront(pool: &sqlx::PgPool, address: String) -> Arc<dyn Storefront> {
    process(pool, address)
        .await
        .registry()
        .require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY)
}

async fn ask(store: &Arc<dyn Storefront>, user: &str) -> Result<Vec<CompanyPrice>, Error> {
    store
        .company_prices(Identity::user(user), COMPANY.into(), Vec::new())
        .await
}

async fn orders(store: &Arc<dyn Storefront>, user: &str) -> Result<CompanyOrderPage, Error> {
    store
        .company_orders(Identity::user(user), COMPANY.into(), String::new(), 0)
        .await
}

fn assert_refused<T: std::fmt::Debug>(answer: Result<T, Error>, status: Status, word: &str) {
    let e = answer.unwrap_err();
    assert_eq!(e.status, status, "{}", e.msg);
    assert!(e.msg.starts_with(word), "{}", e.msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_asks_its_companies_peer_who_may_buy_and_who_sees_the_orders() {
    let Some(pool) = testdb::test_pool().await else { return };
    let companies = peer(true);
    let store = storefront(&pool, companies.local_addr().to_string()).await;
    assert_eq!(ask(&store, "anna").await.unwrap(), []);
    assert_refused(ask(&store, "bob").await, Status::Forbidden, COMPANY_NOT_ALLOWED);
    orders(&store, "adam").await.unwrap();
    for user in ["anna", "bob"] {
        assert_refused(
            orders(&store, user).await,
            Status::Forbidden,
            COMPANY_ORDERS_NOT_ALLOWED,
        );
    }

    let older = peer(false);
    let store = storefront(&pool, older.local_addr().to_string()).await;
    assert_refused(ask(&store, "anna").await, Status::Unavailable, COMPANY_NO_ANSWER);
    assert_refused(orders(&store, "adam").await, Status::Unavailable, COMPANY_NO_ANSWER);

    let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let store = storefront(&pool, nobody.to_string()).await;
    assert_refused(ask(&store, "anna").await, Status::Unavailable, COMPANY_NO_ANSWER);
    assert_refused(orders(&store, "adam").await, Status::Unavailable, COMPANY_NO_ANSWER);
    store.quote_cart(Vec::new(), None, None).await.unwrap_err();
    assert_eq!(store.check_products(Vec::new()).await.unwrap(), []);
}

/// An empty database, its name and a pool over it: the declared product meets no other test.
async fn own_database(shared: &sqlx::PgPool) -> (String, sqlx::PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'store_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let options = testdb::dsn().parse::<sqlx::postgres::PgConnectOptions>().unwrap();
    let own = sqlx::PgPool::connect_with(options.database(&database)).await.unwrap();
    (database, own)
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_judges_the_limit_its_companies_peer_answers() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let (database, pool) = own_database(&shared).await;
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    let companies = peer(true);
    let ctx = process(&pool, companies.local_addr().to_string()).await;
    let feed = ctx
        .registry()
        .require::<dyn CatalogFeed>(storeapi::catalog_feed_rpc::REGISTRY_KEY);
    let pan = ProductDecl {
        external_ref: "pan".into(),
        kind: ProductKind::Physical,
        title: "Pan".into(),
        description: String::new(),
        offer: Offer {
            price: 1_230,
            price_source: PriceSource::Fiat,
            currency: "PLN".into(),
            available_from: None,
            available_until: None,
            active: true,
        },
        group: None,
        axes: Vec::new(),
        category: None,
        vat_rate_bp: Some(2_300),
        texts: ProductTexts::default(),
    };
    feed.upsert_products("feed".into(), vec![pan]).await.unwrap();
    let product_id: String = sqlx::query_scalar("SELECT id FROM store.products")
        .fetch_one(&pool)
        .await
        .unwrap();
    let store = ctx
        .registry()
        .require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY);
    let ask = |user: &str, shown_total| {
        let line = CartLine {
            product_id: product_id.clone(),
            quantity: 1,
            extras: Vec::new(),
        };
        let (who, company) = (Identity::user(user), COMPANY.into());
        store.ask_company_approval(who, company, vec![line], "k".into(), None, shown_total, None, None)
    };
    let quote = |user: &str| {
        let line = CartLine {
            product_id: product_id.clone(),
            quantity: 1,
            extras: Vec::new(),
        };
        store.quote_company_cart(Identity::user(user), COMPANY.into(), vec![line], None, None, None)
    };

    let over = quote("anna").await.unwrap();
    assert_eq!(over.vat.unwrap().net, 1_000);
    let obstacle = over.obstacle.unwrap();
    let limit = obstacle.limit.unwrap();
    assert_eq!(obstacle.reason, COMPANY_OVER_LIMIT);
    assert_eq!((limit.amount, limit.currency.as_str()), (999, "PLN"));
    assert_eq!(quote("mary").await.unwrap().obstacle, None);

    let sent = ask("anna", 1_230).await.unwrap();
    assert_eq!((sent.limit.amount, sent.net_total), (999, 1_000));
    let mine = store.my_company_approvals(Identity::user("anna"), COMPANY.into(), String::new(), 0);
    assert_eq!(mine.await.unwrap().items, std::slice::from_ref(&sent));
    let decide = |user: &str| {
        let verdict = Some(ApprovalVerdict::Approved);
        store.decide_company_approval(Identity::user(user), COMPANY.into(), sent.id.clone(), 1, verdict, None)
    };
    for user in ["anna", "adam"] {
        assert_refused(decide(user).await, Status::Forbidden, COMPANY_APPROVALS_NOT_ALLOWED);
    }
    let waiting = store.waiting_company_approvals(Identity::user("adam"), COMPANY.into());
    assert_eq!(waiting.await.unwrap().count, 1);
    let decided = decide("mary").await.unwrap();
    assert_eq!(decided.state, ApprovalState::Approved);
    assert_eq!(decided.decision.unwrap().decided_by.as_deref(), Some("mary"));
    assert_refused(ask("mary", 1_230).await, Status::Conflict, COMPANY_APPROVAL_NOT_NEEDED);
    assert_refused(ask("bob", 1_230).await, Status::Forbidden, COMPANY_NOT_ALLOWED);

    pool.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
}
