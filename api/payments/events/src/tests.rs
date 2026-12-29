use bus::HistoryPolicy;
use serde_json::json;

use crate::{golden_samples, ChargeChanged, MethodChange, MethodChanged, CHARGE_CHANGED, METHOD_CHANGED};

#[test]
fn a_changed_method_is_told_in_ids_and_words_only() {
    let contract = *METHOD_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.method_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let [_, (topic, 1, sample)] = &golden_samples()[..] else {
        panic!("one sample per topic")
    };
    assert_eq!(*topic, contract.topic);
    let wire = json!({"method_id": "method-1", "user_id": "user-1", "change": "saved", "provider": "fake"});
    assert_eq!(*sample, wire);
    for change in ["saved", "removed", "expired", "renewed"] {
        let mut told = wire.clone();
        told["change"] = json!(change);
        let read: MethodChanged = serde_json::from_value(told.clone()).unwrap();
        assert_ne!(read.change, MethodChange::Other);
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }
}

#[test]
fn a_change_of_a_later_version_is_read() {
    let told = json!({"method_id": "m", "user_id": "u", "change": "of a later version", "provider": "fake"});
    let read: MethodChanged = serde_json::from_value(told).unwrap();
    assert_eq!((read.change, read.method_id.as_str()), (MethodChange::Other, "m"));
}

#[test]
fn a_changed_charge_names_its_caller_and_every_change_has_a_word() {
    let contract = *CHARGE_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.charge_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let (topic, _, sample) = &golden_samples()[0];
    assert_eq!(*topic, contract.topic);
    let wire = json!({
        "charge_id": "charge-1", "caller": "store", "key": "order-1", "user_id": "user-1", "change": "succeeded",
        "provider": "fake", "amount": 1299, "currency": "PLN",
    });
    assert_eq!(*sample, wire);
    for change in [
        "succeeded",
        "declined",
        "needs_customer",
        "cancelled",
        "not_made",
        "succeeded_late",
    ] {
        let mut told = wire.clone();
        told["change"] = json!(change);
        let read: ChargeChanged = serde_json::from_value(told.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }
}
