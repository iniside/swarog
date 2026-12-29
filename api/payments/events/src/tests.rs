use bus::HistoryPolicy;
use serde_json::json;

use crate::{golden_samples, MethodChanged, METHOD_CHANGED};

#[test]
fn a_changed_method_is_told_in_ids_and_words_only() {
    let contract = *METHOD_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("payments.method_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
    let [(topic, 1, sample)] = &golden_samples()[..] else {
        panic!("one sample per topic")
    };
    assert_eq!(*topic, contract.topic);
    let wire = json!({"method_id": "method-1", "user_id": "user-1", "change": "saved", "provider": "fake"});
    assert_eq!(*sample, wire);
    for change in ["saved", "removed", "expired"] {
        let mut told = wire.clone();
        told["change"] = json!(change);
        let read: MethodChanged = serde_json::from_value(told.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }
}
