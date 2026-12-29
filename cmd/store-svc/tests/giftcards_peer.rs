//! The modules of store-svc against a live edge of `giftcards`: its answer comes over it, and an older peer or none at all
//! is an error, never "switched off", and stops neither the process nor the shop.

use std::sync::Arc;

use giftcardsapi::{AddedCard, Cards, HistoryPage, MyCards};
use lifecycle::{Context, ProcessWiring};
use opsapi::{Error, Identity, Status};
use storeapi::Storefront;

struct NoCards;

#[async_trait::async_trait]
impl Cards for NoCards {
    async fn my_cards(&self, _: Identity) -> Result<MyCards, Error> {
        Ok(MyCards { cards: Some(vec![]) })
    }

    async fn add_card(&self, _: Identity, _: String) -> Result<AddedCard, Error> {
        unreachable!("the store adds no card")
    }

    async fn card_history(&self, _: Identity, _: String, _: String, _: i64) -> Result<HistoryPage, Error> {
        unreachable!("the store reads no history")
    }
}

fn peer(knows_the_call: bool) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if knows_the_call {
        giftcardsrpc::cards_rpc::register_server(&mut server, Arc::new(NoCards));
    }
    let ca = edge::shared_dev_ca().unwrap();
    server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap()
}

/// What the process whose `giftcards` is at `address` hears from it, while it goes on selling.
async fn ask(pool: &sqlx::PgPool, address: String) -> Result<MyCards, Error> {
    let modules = store_svc::modules(&ProcessWiring::new().with_peer("giftcards", address));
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
    assert!(checks.iter().all(|check| check.name() != "stub:giftcards"));
    let shop = ctx
        .registry()
        .require::<dyn Storefront>(storeapi::storefront_rpc::REGISTRY_KEY);
    shop.list_products(String::new(), 1).await.unwrap();
    let cards = ctx
        .registry()
        .require::<dyn Cards>(giftcardsapi::cards_rpc::REGISTRY_KEY);
    cards.my_cards(Identity::user("anna")).await
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_sells_with_and_without_its_giftcards_peer() {
    let Some(pool) = testdb::test_pool().await else { return };
    let giftcards = peer(true);
    let answer = ask(&pool, giftcards.local_addr().to_string()).await;
    assert_eq!(answer.unwrap(), MyCards { cards: Some(vec![]) });

    let older = peer(false);
    let answer = ask(&pool, older.local_addr().to_string()).await;
    assert_eq!(answer.unwrap_err().status, Status::NotFound);

    let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let answer = ask(&pool, nobody.to_string()).await;
    assert_eq!(answer.unwrap_err().status, Status::Unavailable);
}
