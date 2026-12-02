use bus::{EventContract, HistoryPolicy};
use std::collections::BTreeSet;

fn contracts() -> Vec<EventContract> {
    vec![
        *crate::OPENED.contract(),
        *crate::UPDATED.contract(),
        *crate::COMMENTED.contract(),
        *crate::REVIEWED.contract(),
        *crate::CLOSED.contract(),
        *crate::REOPENED.contract(),
        *crate::MERGED.contract(),
    ]
}

#[test]
fn seven_topics_version_1_retained_30_days() {
    let topics: BTreeSet<&str> = contracts().iter().map(|c| c.topic).collect();
    let expected: BTreeSet<&str> = [
        "review.opened",
        "review.updated",
        "review.commented",
        "review.reviewed",
        "review.closed",
        "review.reopened",
        "review.merged",
    ]
    .into_iter()
    .collect();
    assert_eq!(topics, expected);
    for c in contracts() {
        assert_eq!(c.version, 1, "{}", c.topic);
        assert_eq!(c.history, HistoryPolicy::MinRetention { days: 30 }, "{}", c.topic);
    }
}

#[test]
fn golden_samples_cover_every_topic_with_every_field_set() {
    let defined: BTreeSet<(&str, u32)> = contracts().iter().map(|c| (c.topic, c.version)).collect();
    let sampled: BTreeSet<(&str, u32)> = crate::golden_samples().iter().map(|(t, v, _)| (*t, *v)).collect();
    assert_eq!(sampled, defined);
    for (topic, _, value) in crate::golden_samples() {
        for (key, field) in value.as_object().expect("payload is an object") {
            let empty = match field {
                serde_json::Value::String(s) => s.is_empty(),
                serde_json::Value::Array(a) => a.is_empty(),
                serde_json::Value::Number(n) => n.as_i64() == Some(0) && key != "draft",
                serde_json::Value::Bool(b) => !b,
                serde_json::Value::Null => true,
                serde_json::Value::Object(o) => o.is_empty(),
            };
            assert!(!empty, "{topic}.{key} is not populated");
        }
    }
}
