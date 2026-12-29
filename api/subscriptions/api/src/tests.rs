use opsapi::{AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn the_offers_are_a_replayed_read_anybody_may_make() {
    let ops = offers_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    let path = "/subscriptions/offers/list";
    assert_eq!(shown, [("subscriptions.listOffers", "POST", path, AuthReq::None)]);
    let wire = offers_rpc::wire_ops();
    let modes: Vec<_> = wire.iter().map(|op| (op.method, op.retry_mode)).collect();
    assert_eq!(modes, [("subscriptions.listOffers", RetryMode::OnceAfterReconnect)]);
}

#[test]
fn an_offer_has_these_names_on_the_wire() {
    let offer = Offer {
        product_id: "p".into(),
        discount_percent: 10,
        rhythms: vec![1, 3],
    };
    let shown = json!({"product_id": "p", "discount_percent": 10, "rhythms": [1, 3]});
    assert_eq!(serde_json::to_value(offer).unwrap(), shown);
}
