use bus::HistoryPolicy;
use serde_json::json;

use crate::{golden_samples, Status, StatusChanged, STATUS_CHANGED};

#[test]
fn topic_is_version_1_retained_30_days() {
    let contract = *STATUS_CHANGED.contract();
    assert_eq!(contract.topic, "shipping.status_changed");
    assert_eq!(contract.version, 1);
    assert_eq!(contract.history, HistoryPolicy::MinRetention { days: 30 });
}

#[test]
fn golden_sample_covers_the_topic_and_round_trips() {
    let samples = golden_samples();
    let topics: Vec<(&str, u32)> = samples.iter().map(|(t, v, _)| (*t, *v)).collect();
    assert_eq!(topics, [("shipping.status_changed", 1)]);
    for (_, _, value) in samples {
        let parsed: StatusChanged = serde_json::from_value(value.clone()).expect("parses");
        assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
    }
}

#[test]
fn wire_shape() {
    let event = StatusChanged {
        order_id: "o".into(),
        user_id: "u".into(),
        status: Status::Delivered,
        tracking: String::new(),
    };
    assert_eq!(
        serde_json::to_value(&event).expect("serializes"),
        json!({"order_id": "o", "user_id": "u", "status": "delivered", "tracking": ""})
    );
    assert!(serde_json::from_value::<Status>(json!("lost")).is_err());
}

#[test]
fn payload_carries_no_address() {
    for (topic, _, value) in golden_samples() {
        let text = value.to_string();
        for word in [
            "address",
            "street",
            "city",
            "postal",
            "zip",
            "phone",
            "name",
            "recipient",
        ] {
            assert!(!text.contains(&format!("\"{word}")), "{topic} carries {word}: {text}");
        }
    }
}
