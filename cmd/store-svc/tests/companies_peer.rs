//! The modules of store-svc against a live edge of `companies`: the question who may buy for a company goes over it,
//! and an older peer or none at all is never a "no" and does not make the process unready.

use std::sync::Arc;

use companiesapi::{Company, CompanyDirectory, CompanyName, CompanyRole, FoundCompany};
use lifecycle::{Context, ProcessWiring};
use opsapi::{Error, Identity, Status};
use storeapi::{CompanyPrice, Storefront, COMPANY_NOT_ALLOWED, COMPANY_NO_ANSWER};

const COMPANY: &str = "00000000-0000-4000-8000-00000000c001";

struct Companies;

#[async_trait::async_trait]
impl CompanyDirectory for Companies {
    async fn company_for_buyer(&self, user_id: String, company_id: String) -> Result<Option<Company>, Error> {
        Ok((user_id == "anna").then(|| Company {
            id: company_id,
            ..Company::default()
        }))
    }

    async fn company_by_number(&self, _: String) -> Result<Option<FoundCompany>, Error> {
        unreachable!("no buyer asks this")
    }

    async fn company_names(&self, _: Vec<String>) -> Result<Vec<CompanyName>, Error> {
        unreachable!("no buyer asks this")
    }

    async fn company_role(&self, _: String, _: String) -> Result<Option<CompanyRole>, Error> {
        unreachable!("no buyer asks this")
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

/// The storefront of the process whose `companies` is at `address`.
async fn storefront(pool: &sqlx::PgPool, address: String) -> Arc<dyn Storefront> {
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
    ctx.registry()
        .require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY)
}

async fn ask(store: &Arc<dyn Storefront>, user: &str) -> Result<Vec<CompanyPrice>, Error> {
    store
        .company_prices(Identity::user(user), COMPANY.into(), Vec::new())
        .await
}

fn assert_refused(answer: Result<Vec<CompanyPrice>, Error>, status: Status, word: &str) {
    let e = answer.unwrap_err();
    assert_eq!(e.status, status, "{}", e.msg);
    assert!(e.msg.starts_with(word), "{}", e.msg);
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_asks_its_companies_peer_who_may_buy() {
    let Some(pool) = testdb::test_pool().await else { return };
    let companies = peer(true);
    let store = storefront(&pool, companies.local_addr().to_string()).await;
    assert_eq!(ask(&store, "anna").await.unwrap(), []);
    assert_refused(ask(&store, "bob").await, Status::Forbidden, COMPANY_NOT_ALLOWED);

    let older = peer(false);
    let store = storefront(&pool, older.local_addr().to_string()).await;
    assert_refused(ask(&store, "anna").await, Status::Unavailable, COMPANY_NO_ANSWER);

    let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let store = storefront(&pool, nobody.to_string()).await;
    assert_refused(ask(&store, "anna").await, Status::Unavailable, COMPANY_NO_ANSWER);
    store.quote_cart(Vec::new(), None, None).await.unwrap_err();
    assert_eq!(store.check_products(Vec::new()).await.unwrap(), []);
}
