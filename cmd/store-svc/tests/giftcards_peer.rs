//! The modules of store-svc against a live edge of `giftcards`: a card is held for an order, released, spent and
//! given its value back, whole or in part, over it. An older
//! peer or none at all is an error, never a refusal of the card, and stops neither the process nor the shop.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use giftcardsapi::{GiveBackAnswer, HoldAnswer, Holds, NewHold, ReleaseAnswer, SpendAnswer};
use lifecycle::{Context, Module, ProcessWiring};
use opsapi::{Error, Identity, Status};
use storeapi::{Order, OrderCardState, OrderState, Storefront, GIFT_CARD_NO_ANSWER};

const CARD: &str = "00000000-0000-4000-8000-00000000000a";

/// Holds 1000 of any card.
#[derive(Default)]
struct Cards {
    asked: Mutex<Vec<NewHold>>,
    released: Mutex<Vec<String>>,
    spent: Mutex<Vec<String>>,
    /// The card's key, the key of the return and its amount.
    returned: Mutex<Vec<(String, String, i64)>>,
}

impl Cards {
    /// The returns to one card, by the key of the return and the amount.
    fn of(&self, key: &str) -> Vec<(String, i64)> {
        let returned = self.returned.lock().unwrap();
        let of = returned.iter().filter(|(card, ..)| card == key);
        of.map(|(_, return_key, amount)| (return_key.clone(), *amount))
            .collect()
    }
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

    async fn spend(&self, key: String) -> Result<SpendAnswer, Error> {
        self.spent.lock().unwrap().push(key);
        Ok(SpendAnswer::Spent { amount: 1_000 })
    }

    async fn give_back(&self, key: String, return_key: String, amount: i64) -> Result<GiveBackAnswer, Error> {
        self.returned.lock().unwrap().push((key, return_key, amount));
        Ok(GiveBackAnswer::Returned)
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

struct Process {
    ctx: Context,
    store: Box<dyn Module>,
    shop: Arc<dyn Storefront>,
}

/// The process whose `giftcards` is at `address`, which sells whatever is there, and an unpaid order for `total`.
async fn shop_with_order(pool: &sqlx::PgPool, address: String, total: i64) -> (Process, String) {
    let mut modules = store_svc::modules(&ProcessWiring::new().with_peer("giftcards", address));
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    for module in &modules {
        module.register(&ctx).unwrap();
    }
    for module in modules.iter().filter(|module| module.name() == "store") {
        module.migrate(&ctx).await.unwrap();
    }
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
         SELECT id, 'anna', id, 'test', 'pending', 'PLN', $1, now() + interval '1 hour' \
           FROM (SELECT gen_random_uuid()::text AS id) i RETURNING id",
    )
    .bind(total)
    .fetch_one(pool)
    .await
    .unwrap();
    let store = modules.iter().position(|module| module.name() == "store").unwrap();
    let store = modules.swap_remove(store);
    (Process { ctx, store, shop }, order)
}

fn card_of(order: Order) -> (OrderCardState, Option<i64>, i64) {
    let card = order.card.unwrap();
    (card.state, card.amount, card.left_to_pay)
}

#[tokio::test(flavor = "multi_thread")]
async fn store_svc_holds_and_spends_a_card_over_the_edge_and_sells_without_its_giftcards_peer() {
    let Some(pool) = testdb::test_pool().await else { return };
    // Only `migrate` runs, so the address the plane would listen at is never used.
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
    plane.migrate().await.unwrap();
    let anna = || Identity::user("anna");
    let cards = Arc::new(Cards::default());
    let giftcards = peer(Some(cards.clone()));
    let address = giftcards.local_addr().to_string();
    let (Process { shop, .. }, order) = shop_with_order(&pool, address.clone(), 5_000).await;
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

    let (process, order) = shop_with_order(&pool, address.clone(), 1_000).await;
    let shop = &process.shop;
    shop.put_card_on_order(anna(), order.clone(), CARD.into())
        .await
        .unwrap();
    let paid = shop.pay_order_with_card(anna(), order.clone()).await.unwrap();
    assert_eq!(
        (paid.state, card_of(paid)),
        (OrderState::Paid, (OrderCardState::On, Some(1_000), 0))
    );
    assert!(cards.spent.lock().unwrap().is_empty(), "the worker tells it");
    let key = cards.asked.lock().unwrap().last().unwrap().key.clone();
    let queued: String = sqlx::query_scalar("SELECT store.queue_refund('giftcards', $1, false)")
        .bind(&key)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(queued, "queued");
    process.store.start(&process.ctx).await.unwrap();
    let told = async {
        while !cards.spent.lock().unwrap().contains(&key)
            || shop.get_my_order(anna(), order.clone()).await.unwrap().state != OrderState::Refunded
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), told).await.unwrap();
    process.store.stop(&process.ctx).await.unwrap();
    assert_eq!(cards.of(&key), [("whole".into(), 1_000)]);

    let (process, order) = shop_with_order(&pool, address, 1_000).await;
    let shop = &process.shop;
    shop.put_card_on_order(anna(), order.clone(), CARD.into())
        .await
        .unwrap();
    shop.pay_order_with_card(anna(), order.clone()).await.unwrap();
    let (outcome, part): (String, String) = sqlx::query_as(
        "SELECT outcome, refund_id FROM store.request_partial_refund($1, 'part-' || $1, '{}', '{}', 400, 0)",
    )
    .bind(&order)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(outcome, "asked");
    process.store.start(&process.ctx).await.unwrap();
    let told = async {
        while shop
            .get_my_order(anna(), order.clone())
            .await
            .unwrap()
            .refunded_in_parts
            != Some(400)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), told).await.unwrap();
    process.store.stop(&process.ctx).await.unwrap();
    let key = cards.asked.lock().unwrap().last().unwrap().key.clone();
    assert_eq!(cards.of(&key), [(part, 400)]);

    let older = peer(None);
    let nobody = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    for address in [older.local_addr().to_string(), nobody.to_string()] {
        let (Process { shop, .. }, order) = shop_with_order(&pool, address, 5_000).await;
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
