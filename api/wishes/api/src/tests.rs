use opsapi::{AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn every_call_is_the_signed_in_users_and_is_replayed() {
    let ops = wishlist_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("wishes.addWish", "PUT", "/wishes/mine/{id}"),
            ("wishes.importWishes", "POST", "/wishes/mine/import"),
            ("wishes.myList", "GET", "/wishes/mine"),
            ("wishes.removeWish", "DELETE", "/wishes/mine/{id}"),
        ]
    );
    assert!(ops.iter().all(|op| op.auth == AuthReq::User));
    let wire = wishlist_rpc::wire_ops();
    assert!(wire.iter().all(|op| op.retry_mode == RetryMode::OnceAfterReconnect));
}

#[test]
fn the_alerts_are_the_users_own_but_a_mailed_link_stops_them_without_a_session() {
    let ops = alerts_rpc::describe().ops;
    let shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    assert_eq!(
        shown,
        [
            ("wishes.askAlert", "POST", "/wishes/alerts", AuthReq::User),
            ("wishes.myAlerts", "GET", "/wishes/alerts", AuthReq::User),
            ("wishes.stopAlert", "DELETE", "/wishes/alerts/{id}", AuthReq::User),
            ("wishes.stopAlertsByLink", "POST", "/wishes/alerts/stop", AuthReq::None),
        ]
    );
    let wire = alerts_rpc::wire_ops();
    assert!(wire.iter().all(|op| op.retry_mode == RetryMode::OnceAfterReconnect));
}

#[test]
fn wire_shape_of_the_alerts() {
    let alert = |kind, target, price: Option<i64>| Alert {
        id: "a".into(),
        product_id: "p".into(),
        kind,
        target,
        price,
        currency: price.map(|_| "PLN".into()),
        asked_at: "2026-01-02T03:04:05.000006Z".into(),
    };
    let alerts = MyAlerts {
        items: vec![
            alert(AlertKind::Price, Some(900), Some(1000)),
            alert(AlertKind::Stock, None, None),
        ],
        can_ask: true,
    };
    let wire = serde_json::to_value(&alerts).unwrap();
    let asked_at = "2026-01-02T03:04:05.000006Z";
    assert_eq!(
        wire,
        json!({"can_ask": true, "items": [
            {"id": "a", "product_id": "p", "kind": "price", "target": 900, "price": 1000, "currency": "PLN",
             "asked_at": asked_at},
            {"id": "a", "product_id": "p", "kind": "stock", "asked_at": asked_at},
        ]})
    );
    assert_eq!(serde_json::from_value::<MyAlerts>(wire).unwrap(), alerts);
}

#[test]
fn wire_shape_of_an_import() {
    let answer = ImportAnswer {
        did_not_fit: vec!["a".into()],
        unknown: Vec::new(),
    };
    let wire = serde_json::to_value(&answer).unwrap();
    assert_eq!(wire, json!({"did_not_fit": ["a"], "unknown": []}));
    assert_eq!(serde_json::from_value::<ImportAnswer>(wire).unwrap(), answer);
}

#[test]
fn wire_shape_of_a_list() {
    let list = MyList {
        items: vec![Wish {
            product_id: "p".into(),
            added_at: "2026-01-02T03:04:05.000006Z".into(),
        }],
    };
    let wire = serde_json::to_value(&list).unwrap();
    assert_eq!(
        wire,
        json!({"items": [{"product_id": "p", "added_at": "2026-01-02T03:04:05.000006Z"}]})
    );
    assert_eq!(serde_json::from_value::<MyList>(wire).unwrap(), list);
    assert_eq!(serde_json::to_value(MyList::default()).unwrap(), json!({"items": []}));
}
