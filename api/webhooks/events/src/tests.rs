use bus::{EventContract, HistoryPolicy};
use serde::de::DeserializeOwned;
use serde::Serialize;
use std::fmt::Debug;

use crate::{
    golden_samples, sample_dispatch_requested, sample_source_declared, DispatchRequested, SourceDeclared,
    DISPATCH_REQUESTED, MAX_DATA_BYTES, MAX_LOGGED_BODY_BYTES, SOURCE_DECLARED,
};

#[test]
fn two_topics_version_1_retained_30_days() {
    let contracts: Vec<EventContract> = vec![*SOURCE_DECLARED.contract(), *DISPATCH_REQUESTED.contract()];
    let topics: Vec<&str> = contracts.iter().map(|c| c.topic).collect();
    assert_eq!(topics, ["webhooks.source_declared", "webhooks.dispatch_requested"]);
    for c in contracts {
        assert_eq!(c.version, 1, "{}", c.topic);
        assert_eq!(c.history, HistoryPolicy::MinRetention { days: 30 }, "{}", c.topic);
    }
}

#[test]
fn size_caps_are_pinned() {
    assert_eq!(MAX_DATA_BYTES, 65_536);
    assert_eq!(MAX_LOGGED_BODY_BYTES, 20_480);
}

fn round_trips_with_unknown_field<T: Serialize + DeserializeOwned + PartialEq + Debug>(sample: T) {
    let mut json = serde_json::to_value(&sample).expect("serializes");
    assert_eq!(serde_json::from_value::<T>(json.clone()).expect("decodes"), sample);
    json.as_object_mut()
        .expect("a struct is an object")
        .insert("added_later".to_string(), serde_json::json!(true));
    assert_eq!(
        serde_json::from_value::<T>(json).expect("an unknown field is tolerated"),
        sample
    );
}

#[test]
fn source_declared_round_trips_and_tolerates_unknown_fields() {
    round_trips_with_unknown_field::<SourceDeclared>(sample_source_declared());
}

#[test]
fn dispatch_requested_round_trips_and_tolerates_unknown_fields() {
    round_trips_with_unknown_field::<DispatchRequested>(sample_dispatch_requested());
}

#[test]
fn golden_samples_cover_both_topics_with_their_wire_keys() {
    let samples = golden_samples();
    let topics: Vec<(&str, u32)> = samples.iter().map(|(t, v, _)| (*t, *v)).collect();
    assert_eq!(
        topics,
        [("webhooks.source_declared", 1), ("webhooks.dispatch_requested", 1)]
    );
    let keys = |v: &serde_json::Value| -> Vec<String> {
        let mut k: Vec<String> = v.as_object().expect("object").keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(&samples[0].2),
        ["declared_version", "event_types", "kind", "manage_actions", "source"]
    );
    assert_eq!(
        keys(&samples[0].2["event_types"][0]),
        ["description", "name", "read_action", "version"]
    );
    assert_eq!(
        keys(&samples[1].2),
        [
            "data",
            "event_type",
            "event_version",
            "kind",
            "occurred_at",
            "resource",
            "source"
        ]
    );
}
