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
fn only_the_text_is_told_without_a_sign_in_and_every_call_can_be_repeated() {
    let ops = subscribing_rpc::describe().ops;
    let mut shown: Vec<_> = ops
        .iter()
        .map(|op| (op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    shown.sort_by_key(|(_, path, _)| *path);
    let expected = [
        ("POST", "/subscriptions", AuthReq::User),
        ("GET", "/subscriptions/consents/{language}", AuthReq::None),
        ("POST", "/subscriptions/price", AuthReq::User),
    ];
    assert_eq!(shown, expected);
    for op in subscribing_rpc::wire_ops() {
        assert_eq!(op.retry_mode, RetryMode::OnceAfterReconnect, "{}", op.method);
    }
}

#[test]
fn only_the_person_manages_and_every_call_can_be_repeated() {
    let ops = keeping_rpc::describe().ops;
    assert_eq!(ops.len(), 7);
    for op in ops {
        assert!(op.path.starts_with("/subscriptions/mine"), "{}", op.path);
        assert_eq!(op.auth, AuthReq::User, "{}", op.method);
    }
    for op in keeping_rpc::wire_ops() {
        assert_eq!(op.retry_mode, RetryMode::OnceAfterReconnect, "{}", op.method);
    }
}

/// An older process leaves both out: its total is not known to hold, and no day is offered.
#[test]
fn a_subscription_of_an_older_process_is_read() {
    let kept = json!({
        "subscription": {"id": "s", "state": "active", "product_id": "p", "quantity": 1, "rhythm_months": 1,
            "discount_percent": 10, "delivery_method": "courier", "told_total": 100, "currency": "PLN"},
        "version": 1, "created_at": "", "state_since": "", "next_number": 2, "next_skipped": false, "skipped": 0,
        "rhythm_days": [],
    });
    let kept: KeptSubscription = serde_json::from_value(kept).unwrap();
    assert_eq!((kept.told_total_holds, kept.nearest_day), (false, None));
    assert_eq!((kept.take_up_until_day, kept.next_try_day), (None, None));
}

/// The change goes to the database as it is written here, where a `null` would empty a wish.
#[test]
fn a_change_names_only_what_is_to_be_different() {
    let change = SubscriptionChange {
        quantity: Some(3),
        ..Default::default()
    };
    assert_eq!(serde_json::to_value(change).unwrap(), json!({"quantity": 3}));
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
