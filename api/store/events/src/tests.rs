use bus::HistoryPolicy;
use serde_json::json;

use crate::{
    CompanyApprovalChanged, CompanyApprovalState, Delivery, Line, LineExtra, OrderPaid, OrderRefunded,
    OrderShortOfStock, PartialRefundOutcome, PartialRefundSettled, RefundReason, COMPANY_APPROVAL_CHANGED, ORDER_PAID,
    ORDER_REFUNDED, ORDER_SHORT_OF_STOCK, PARTIAL_REFUND_SETTLED,
};

#[test]
fn every_topic_is_version_1_retained_30_days() {
    for (contract, topic) in [
        (*ORDER_PAID.contract(), "store.order_paid"),
        (*ORDER_REFUNDED.contract(), "store.order_refunded"),
        (*PARTIAL_REFUND_SETTLED.contract(), "store.partial_refund_settled"),
        (*ORDER_SHORT_OF_STOCK.contract(), "store.order_short_of_stock"),
        (*COMPANY_APPROVAL_CHANGED.contract(), "store.company_approval_changed"),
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
    assert_eq!(
        topics,
        [
            ("store.order_paid", 1),
            ("store.order_paid", 1),
            ("store.order_paid", 1),
            ("store.order_paid", 1),
            ("store.order_paid", 1),
            ("store.order_refunded", 1),
            ("store.partial_refund_settled", 1),
            ("store.partial_refund_settled", 1),
            ("store.partial_refund_settled", 1),
            ("store.order_short_of_stock", 1),
            ("store.company_approval_changed", 1)
        ]
    );
    for (topic, _, value) in samples {
        match topic {
            "store.order_paid" => {
                let parsed: OrderPaid = serde_json::from_value(value.clone()).expect("order_paid parses");
                assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
            }
            "store.partial_refund_settled" => {
                let parsed: PartialRefundSettled = serde_json::from_value(value.clone()).expect("settled parses");
                assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
            }
            "store.order_short_of_stock" => {
                assert_eq!(value, json!({"order_id": "order-1", "user_id": "user-1"}));
                let parsed: OrderShortOfStock = serde_json::from_value(value.clone()).expect("short parses");
                assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
            }
            "store.company_approval_changed" => {
                let wire = json!({"approval_id": "approval-1", "company_id": "company-1", "user_id": "user-1",
                                  "revision": 2, "state": "waiting"});
                assert_eq!(value, wire);
                let parsed: CompanyApprovalChanged = serde_json::from_value(value.clone()).expect("changed parses");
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
    let mut paid = OrderPaid {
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
            extras: Vec::new(),
        }],
        delivery: None,
        company_id: None,
    };
    let mut wire = json!({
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
    });
    let stored: OrderPaid = serde_json::from_value(wire.clone()).expect("an event without the delivery key parses");
    assert_eq!(stored, paid);
    wire["delivery"] = json!(null);
    assert_eq!(serde_json::to_value(&paid).expect("serializes"), wire);

    paid.total = 13;
    paid.delivery = Some(Delivery {
        key: "courier".into(),
        title: "Kurier".into(),
        price: 3,
        erp_ref: None,
    });
    wire["total"] = json!(13);
    wire["delivery"] = json!({"key": "courier", "title": "Kurier", "price": 3});
    let stored: OrderPaid = serde_json::from_value(wire.clone()).expect("a delivery without the erp_ref key parses");
    assert_eq!(stored, paid);
    wire["delivery"]["erp_ref"] = json!(null);
    assert_eq!(serde_json::to_value(&paid).expect("serializes"), wire);
    let stored: OrderPaid = serde_json::from_value(wire.clone()).expect("an event with a delivery parses");
    assert_eq!(stored, paid);

    paid.company_id = Some("c".into());
    wire["company_id"] = json!("c");
    assert_eq!(serde_json::to_value(&paid).expect("serializes"), wire);
    let stored: OrderPaid = serde_json::from_value(wire.clone()).expect("an event with a company parses");
    assert_eq!(stored, paid);

    paid.lines[0].extras = vec![LineExtra {
        key: "engraving".into(),
        unit_price: 4,
        erp_ref: None,
        has_text: true,
    }];
    wire["lines"][0]["extras"] = json!([{"key": "engraving", "unit_price": 4, "has_text": true}]);
    let stored: OrderPaid = serde_json::from_value(wire.clone()).expect("an extra without the erp_ref key parses");
    assert_eq!(stored, paid);
    wire["lines"][0]["extras"][0]["erp_ref"] = json!(null);
    assert_eq!(serde_json::to_value(&paid).expect("serializes"), wire);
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
fn partial_refund_outcomes_on_the_wire() {
    for (outcome, wire) in [
        (PartialRefundOutcome::Made, "made"),
        (PartialRefundOutcome::Failed, "failed"),
    ] {
        assert_eq!(serde_json::to_value(outcome).expect("serializes"), json!(wire));
    }
}

#[test]
fn a_share_on_a_gift_card_and_a_part_for_extras_are_told_only_when_there_is_one() {
    let samples = crate::golden_samples();
    let settled = samples
        .iter()
        .filter(|(topic, ..)| *topic == "store.partial_refund_settled");
    let [without, with, extras] = &settled.map(|(_, _, value)| value).collect::<Vec<_>>()[..] else {
        panic!("three samples of the event");
    };
    assert_eq!(without.get("card_share"), None, "as an older store writes it");
    let old: PartialRefundSettled = serde_json::from_value((*without).clone()).expect("settled parses");
    assert_eq!((old.card_share, old.extras_amount), (None, None));
    assert_eq!(without.get("extras_amount"), None);
    assert_eq!(with["card_share"], json!({"lines_amount": 999, "delivery_amount": 0}));
    let share = json!({"lines_amount": 2_999, "delivery_amount": 0, "extras_amount": 500});
    assert_eq!(
        (&extras["card_share"], &extras["extras_amount"]),
        (&share, &json!(2_500))
    );
}

#[test]
fn states_of_a_request_on_the_wire() {
    for (state, wire) in [
        (CompanyApprovalState::Waiting, "waiting"),
        (CompanyApprovalState::Approved, "approved"),
        (CompanyApprovalState::Rejected, "rejected"),
        (CompanyApprovalState::ChangesWanted, "changes_wanted"),
    ] {
        assert_eq!(serde_json::to_value(state).expect("serializes"), json!(wire));
    }
}

#[test]
fn payloads_carry_no_address() {
    for (topic, _, value) in crate::golden_samples() {
        let text = value.to_string();
        for word in ["address", "street", "city", "postal", "zip", "phone", "name", "email"] {
            assert!(!text.contains(&format!("\"{word}")), "{topic} carries {word}: {text}");
        }
    }
}
