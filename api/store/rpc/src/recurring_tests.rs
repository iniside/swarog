//! The orders of a subscription through the client `remote_factories()` provides, over a live edge.

use std::sync::Arc;

use lifecycle::Context;
use opsapi::{Caller, Error, Status};
use serde_json::json;
use storeapi::*;

struct Recurring;

fn opened(key: &str) -> Order {
    serde_json::from_value(json!({
        "id": key, "user_id": "u", "source": "erp", "state": "pending", "currency": "PLN", "total": 100, "lines": [],
        "attention": [], "created_at": "2026-12-29T00:00:00Z", "recurring": {"percent": 10, "list_price": 111},
    }))
    .unwrap()
}

#[async_trait::async_trait]
impl RecurringOrders for Recurring {
    async fn recurring_price(&self, _: RecurringCart) -> Result<RecurringPriceAnswer, Error> {
        Ok(RecurringPriceAnswer::Refused(RecurringRefusal::TotalTooSmall {
            least: 200,
        }))
    }

    async fn open_recurring_order(
        &self,
        user_id: String,
        key: String,
        cart: RecurringCart,
        most_total: i64,
    ) -> Result<RecurringOrderAnswer, Error> {
        assert_eq!((user_id.as_str(), cart), ("u", asked()));
        Ok(if most_total < 100 {
            RecurringOrderAnswer::Refused(RecurringRefusal::TotalHigher { total: 100 })
        } else {
            RecurringOrderAnswer::Order(Box::new(opened(&key)))
        })
    }

    async fn charge_recurring_order(&self, _: String, method_id: String) -> Result<RecurringCharge, Error> {
        Ok(match method_id.as_str() {
            "declined" => RecurringCharge::GivenUp {
                declined: Some(ChargeDecline::NoFunds),
            },
            "removed" => RecurringCharge::Refused(ChargeRefusal::NoSuchMethod),
            _ => RecurringCharge::ByHand,
        })
    }

    async fn give_up_recurring_order(&self, _: String) -> Result<RecurringGiveUp, Error> {
        Ok(RecurringGiveUp::Closing)
    }
}

fn asked() -> RecurringCart {
    RecurringCart {
        product_id: "p".into(),
        quantity: 2,
        discount_percent: 10,
        delivery_method: "courier".into(),
    }
}

/// The client of a peer that serves these calls, or of an older one that does not know them.
async fn over_edge(knows_them: bool) -> (Arc<dyn RecurringOrders>, edge::RunningServer) {
    let ca = edge::DevCA::generate().unwrap();
    let mut server = edge::Server::new();
    if knows_them {
        crate::recurring_orders_rpc::register_server(&mut server, Arc::new(Recurring));
    }
    let running = server.listen("127.0.0.1:0".parse().unwrap(), &ca).unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(running.local_addr(), &ca).await.unwrap());
    let ctx = Context::new();
    for factory in crate::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let client = ctx
        .registry()
        .try_require::<dyn RecurringOrders>(storeapi::recurring_orders_rpc::REGISTRY_KEY)
        .expect("remote_factories provides store.recurring_orders");
    (client, running)
}

#[tokio::test]
async fn every_answer_about_a_recurring_order_comes_back_as_an_ok() {
    let (client, running) = over_edge(true).await;
    assert_eq!(
        client.recurring_price(asked()).await.unwrap(),
        RecurringPriceAnswer::Refused(RecurringRefusal::TotalTooSmall { least: 200 })
    );
    let open = |most| client.open_recurring_order("u".into(), "k".into(), asked(), most);
    assert_eq!(
        open(100).await.unwrap(),
        RecurringOrderAnswer::Order(Box::new(opened("k")))
    );
    assert_eq!(
        open(99).await.unwrap(),
        RecurringOrderAnswer::Refused(RecurringRefusal::TotalHigher { total: 100 })
    );
    for (method, told) in [
        ("m", RecurringCharge::ByHand),
        ("removed", RecurringCharge::Refused(ChargeRefusal::NoSuchMethod)),
        (
            "declined",
            RecurringCharge::GivenUp {
                declined: Some(ChargeDecline::NoFunds),
            },
        ),
    ] {
        let charged = client.charge_recurring_order("k".into(), method.into()).await;
        assert_eq!(charged.unwrap(), told);
    }
    assert_eq!(
        client.give_up_recurring_order("k".into()).await.unwrap(),
        RecurringGiveUp::Closing
    );
    running.close();
}

#[tokio::test]
async fn an_older_store_answers_these_calls_with_not_found() {
    let (client, running) = over_edge(false).await;
    let price = client.recurring_price(asked()).await.unwrap_err();
    let open = client.open_recurring_order("u".into(), "k".into(), asked(), 100).await;
    let charged = client.charge_recurring_order("k".into(), "m".into()).await.unwrap_err();
    let given_up = client.give_up_recurring_order("k".into()).await.unwrap_err();
    for said in [price, open.unwrap_err(), charged, given_up] {
        assert_eq!(said.status, Status::NotFound);
    }
    running.close();
}
