use bus::HistoryPolicy;
use serde_json::json;

use crate::{Line, OrderPaid, OrderRefunded, RefundReason, ORDER_PAID, ORDER_REFUNDED};

#[test]
fn both_topics_are_version_1_retained_30_days() {
    for (contract, topic) in [
        (*ORDER_PAID.contract(), "store.order_paid"),
        (*ORDER_REFUNDED.contract(), "store.order_refunded"),
    ] {
        assert_eq!(contract.topic, topic);
        assert_eq!(contract.version, 1, "{topic}");
        assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 }, "{topic}");
    }
}

#[test]
fn golden_samples_cover_every_topic_and_round_trip() {
    let samples = crate::golden_samples();
    let topics: Vec<(&str, u32)> = samples.iter().map(|(t, v, _)| (*t, *v)).collect();
    assert_eq!(topics, [("store.order_paid", 1), ("store.order_refunded", 1)]);
    for (topic, _, value) in samples {
        match topic {
            "store.order_paid" => {
                let parsed: OrderPaid = serde_json::from_value(value.clone()).expect("order_paid parses");
                assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
            }
            _ => {
                let parsed: OrderRefunded = serde_json::from_value(value.clone()).expect("order_refunded parses");
                assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
            }
        }
    }
}

#[test]
fn order_paid_wire_shape() {
    let paid = OrderPaid {
        order_id: "o".into(),
        user_id: "u".into(),
        currency: "PLN".into(),
        total: 10,
        lines: vec![Line {
            index: 1,
            product_id: "p".into(),
            kind: "physical".into(),
            source: "own".into(),
            external_ref: "r".into(),
            quantity: 2,
            unit_price: 5,
        }],
    };
    assert_eq!(
        serde_json::to_value(&paid).expect("serializes"),
        json!({
            "order_id": "o",
            "user_id": "u",
            "currency": "PLN",
            "total": 10,
            "lines": [{
                "index": 1,
                "product_id": "p",
                "kind": "physical",
                "source": "own",
                "external_ref": "r",
                "quantity": 2,
                "unit_price": 5
            }]
        })
    );
}

#[test]
fn refund_reasons_on_the_wire() {
    assert_eq!(
        serde_json::to_value(RefundReason::Refund).expect("serializes"),
        json!("refund")
    );
    assert_eq!(
        serde_json::to_value(RefundReason::Chargeback).expect("serializes"),
        json!("chargeback")
    );
    assert!(serde_json::from_value::<RefundReason>(json!("dispute")).is_err());
}

#[test]
fn payloads_carry_no_address() {
    for (topic, _, value) in crate::golden_samples() {
        let text = value.to_string();
        for word in ["address", "street", "city", "postal", "zip", "phone", "name"] {
            assert!(!text.contains(&format!("\"{word}")), "{topic} carries {word}: {text}");
        }
    }
}
