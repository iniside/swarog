use opsapi::{AuthReq, RetryMode};
use serde_json::json;

use crate::*;

#[test]
fn every_call_is_a_replayed_read_of_the_signed_in_caller() {
    let ops = points_rpc::describe().ops;
    let mut shown: Vec<_> = ops
        .iter()
        .map(|op| (op.method.as_str(), op.verb.as_str(), op.path.as_str(), op.auth))
        .collect();
    shown.sort_by_key(|op| op.0);
    let expected = [
        ("loyalty.myHistory", "POST", "/loyalty/mine/history", AuthReq::User),
        ("loyalty.myPoints", "GET", "/loyalty/mine", AuthReq::User),
        ("loyalty.orderPoints", "GET", "/loyalty/orders/{id}", AuthReq::User),
    ];
    assert_eq!(shown, expected);
    for op in points_rpc::wire_ops() {
        assert_eq!(op.retry_mode, RetryMode::OnceAfterReconnect, "{}", op.method);
    }
}

#[test]
fn switched_off_is_null_and_a_standing_has_these_names() {
    assert_eq!(
        serde_json::to_value(MyPoints::default()).unwrap(),
        json!({"standing": null})
    );
    assert_eq!(
        serde_json::to_value(OrderAnswer::default()).unwrap(),
        json!({"points": null})
    );
    let waiting = |points, day: Option<&str>| WaitingPoints {
        points,
        usable_from: day.map(Into::into),
    };
    let standing = Standing {
        balance: -5,
        waiting: vec![waiting(10, Some("2027-01-30")), waiting(20, None)],
        days_after_delivery: 30,
        levels: vec![Level {
            name: LevelName {
                pl: "Czeladnik".into(),
                en: "Apprentice".into(),
            },
            from_points: 0,
            points_per_100_zl: 125,
        }],
        level: 0,
        year_points: 30,
        to_next_level: None,
    };
    let shown = json!({
        "balance": -5,
        "waiting": [{"points": 10, "usable_from": "2027-01-30"}, {"points": 20}],
        "days_after_delivery": 30,
        "levels": [{
            "name": {"pl": "Czeladnik", "en": "Apprentice"},
            "from_points": 0,
            "points_per_100_zl": 125,
        }],
        "level": 0,
        "year_points": 30,
    });
    assert_eq!(serde_json::to_value(&standing).unwrap(), shown);
    assert_eq!(serde_json::from_value::<Standing>(shown).unwrap(), standing);
}

/// A movement of a later process, with a kind and a field this one does not know.
#[test]
fn a_movement_of_a_newer_process_is_still_read() {
    let newer = json!({"id": "1", "at": "2027-01-01T00:00:00Z", "kind": "birthday", "points": 5, "more": 1});
    let movement: Movement = serde_json::from_value(newer).unwrap();
    assert_eq!((movement.kind, movement.order_id), (MovementKind::Other, None));
}
