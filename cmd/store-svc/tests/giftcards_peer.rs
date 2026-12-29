//! The modules of store-svc against a live edge of `giftcards`: a card is held for an order and released over it. An older
//! peer or none at all is an error, never a refusal of the card, and stops neither the process nor the shop.

use std::sync::{Arc, Mutex};

use giftcardsapi::{GiveBackAnswer, HoldAnswer, Holds, NewHold, ReleaseAnswer, SpendAnswer};
use lifecycle::{Context, ProcessWiring};
use opsapi::{Error, Identity, Status};
use storeapi::{Order, OrderCardState, Storefront, GIFT_CARD_NO_ANSWER};

const CARD: &str = "00000000-0000-4000-8000-00000000000a";

/// Holds 1000 of any card.
#[derive(Default)]
struct Cards {
    asked: Mutex<Vec<NewHold>>,
    released: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Holds for Cards {
    async fn hold(&self, hold: NewHold) -> Result<HoldAnswer, Error> {
        self.asked.lock().unwrap().push(hold);
        Ok(HoldAnswer::Held {
            amount: 1_000,
            number: Some("GC-1".into()),
        })
    }

    async fn release(&self, key: String) -> Result<ReleaseAnswer, Error> {
        self.released.lock().unwrap().push(key);
        Ok(ReleaseAnswer::Released)
    }

    async fn spend(&self, _: String) -> Result<SpendAnswer, Error> {
        unreachable!("no order is paid here")
    }

    async fn give_back(&self, _: String, _: String, _: i64) -> Result<GiveBackAnswer, Error> {
        unreachable!("no order is paid here")
    }
}

fn peer(cards: Option<Arc<Cards>>) -> edge::RunningServer {
    let mut server = edge::Server::new();
    if let Some(cards) = cards {
        giftcardsrpc::holds_rpc::register_server(&mut server, cards);
    }
    let ca = edge::shared_dev_ca().unwrap();
    server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap()
}

/// The shop of the process whose `giftcards` is at `address`, which sells whatever is there, and an unpaid order for 5000.
async fn shop_with_order(pool: &sqlx::PgPool, address: String) -> (Arc<dyn Storefront>, String) {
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
    let order = sqlx::query_scalar(
        "INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
         SELECT id, 'anna', id, 'test', 'pending', 'PLN', 5000, now() + interval '1 hour' \
           FROM (SELECT gen_random_uuid()::text AS id) i RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    (shop, order)
}

fn card_of(order: Order) -> (OrderCardState, Option<i64>, i64) {
    let card = order.card.unwrap();
    (card.state, card.amount, card.left_to_pay)
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_holds_a_card_over_the_edge_and_sells_without_its_giftcards_peer() {
    let Some(pool) = testdb::test_pool().await else { return };
    let anna = || Identity::user("anna");
    let cards = Arc::new(Cards::default());
    let giftcards = peer(Some(cards.clone()));
    let (shop, order) = shop_with_order(&pool, giftcards.local_addr().to_string()).await;
    let with_card = shop
        .put_card_on_order(anna(), order.clone(), CARD.into())
        .await
        .unwrap();
    assert_eq!(card_of(with_card), (OrderCardState::On, Some(1_000), 4_000));
    let asked = cards.asked.lock().unwrap().clone();
    let [hold] = &asked[..] else { panic!("{asked:?}") };
    assert_eq!(
        (hold.user_id.as_str(), hold.order_id.as_ref(), hold.at_most),
        ("anna", Some(&order), 5_000)
    );
    assert_eq!(shop.take_card_off_order(anna(), order).await.unwrap().card, None);
    assert_eq!(*cards.released.lock().unwrap(), [hold.key.as_str()]);

    let older = peer(None);
    let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    for address in [older.local_addr().to_string(), nobody.to_string()] {
        let (shop, order) = shop_with_order(&pool, address).await;
        let away = shop
            .put_card_on_order(anna(), order.clone(), CARD.into())
            .await
            .unwrap_err();
        assert_eq!(
            (away.status, away.msg.split(':').next()),
            (Status::Unavailable, Some(GIFT_CARD_NO_ANSWER))
        );
        let still = shop.get_my_order(anna(), order.clone()).await.unwrap();
        assert_eq!(card_of(still), (OrderCardState::Adding, None, 5_000));
        assert_eq!(shop.take_card_off_order(anna(), order).await.unwrap().card, None);
    }
}
