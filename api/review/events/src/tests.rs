use bus::{EventContract, HistoryPolicy};
use serde::de::{self, Deserialize, Deserializer, Visitor};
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

/// A deserializer that answers nothing and records the field names a struct asks for, so a
/// test learns every field serde knows without a sample having to carry it.
struct FieldNames<'a>(&'a mut Vec<&'static str>);

impl<'de> Deserializer<'de> for FieldNames<'_> {
    type Error = de::value::Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
        Err(de::Error::custom("not a struct"))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        _: V,
    ) -> Result<V::Value, Self::Error> {
        self.0.extend_from_slice(fields);
        Err(de::Error::custom("fields recorded"))
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
        option unit unit_struct newtype_struct seq tuple tuple_struct map enum identifier
        ignored_any
    }
}

fn field_names<'de, T: Deserialize<'de>>() -> BTreeSet<&'static str> {
    let mut fields = Vec::new();
    let _ = T::deserialize(FieldNames(&mut fields));
    assert!(
        !fields.is_empty(),
        "{} is not a plain struct",
        std::any::type_name::<T>()
    );
    fields.into_iter().collect()
}

/// Every field of each payload struct, as serde names it on the wire.
fn struct_fields(topic: &str) -> BTreeSet<&'static str> {
    match topic {
        "review.opened" => field_names::<crate::Opened>(),
        "review.updated" => field_names::<crate::Updated>(),
        "review.commented" => field_names::<crate::Commented>(),
        "review.reviewed" => field_names::<crate::Reviewed>(),
        "review.closed" => field_names::<crate::Closed>(),
        "review.reopened" => field_names::<crate::Reopened>(),
        "review.merged" => field_names::<crate::Merged>(),
        other => panic!("{other} has no payload struct here"),
    }
}

#[test]
fn a_retained_payload_without_the_additive_fields_parses_with_defaults() {
    for (topic, _, mut value) in crate::golden_samples() {
        let object = value.as_object_mut().expect("payload is an object");
        match topic {
            "review.commented" => {
                for key in ["draft", "reviewer_ids", "mentioned_ids", "side", "review_id"] {
                    object.remove(key).expect("sampled");
                }
                let parsed: crate::Commented = serde_json::from_value(value).expect("old commented parses");
                assert_eq!(
                    (parsed.draft, parsed.reviewer_ids.len(), parsed.mentioned_ids.len()),
                    (0, 0, 0)
                );
                assert_eq!((parsed.side.as_str(), parsed.review_id.as_str()), ("", ""));
            }
            "review.merged" => {
                for key in [
                    "merged_by_id",
                    "merged_by_handle",
                    "description",
                    "source_branch",
                    "into_default_branch",
                    "merge_revision",
                ] {
                    object.remove(key).expect("sampled");
                }
                let parsed: crate::Merged = serde_json::from_value(value).expect("old merged parses");
                assert!(!parsed.into_default_branch, "an old merge closes nothing");
                assert_eq!((parsed.merged_by_id, parsed.merged_by_handle.as_str()), (None, ""));
                assert_eq!(
                    (
                        parsed.description.as_str(),
                        parsed.source_branch.as_str(),
                        parsed.merge_revision.as_str()
                    ),
                    ("", "", "")
                );
            }
            "review.opened" | "review.updated" => {
                object.remove("description").expect("sampled");
                if topic == "review.opened" {
                    let parsed: crate::Opened = serde_json::from_value(value).expect("old opened parses");
                    assert_eq!(parsed.description, "");
                } else {
                    let parsed: crate::Updated = serde_json::from_value(value).expect("old updated parses");
                    assert_eq!(parsed.description, "");
                }
            }
            "review.reviewed" => {
                for key in ["mentioned_ids", "review_id", "comment_count", "reviewer_ids"] {
                    object.remove(key).expect("sampled");
                }
                let parsed: crate::Reviewed = serde_json::from_value(value).expect("old reviewed parses");
                assert!(parsed.mentioned_ids.is_empty() && parsed.reviewer_ids.is_empty());
                assert_eq!((parsed.review_id.as_str(), parsed.comment_count), ("", 0));
            }
            _ => {}
        }
    }
}

/// A field the sample omits (a `skip_serializing_if` sampled as its skipped value) never
/// reaches the golden, so every struct field must be a key of its sample.
#[test]
fn golden_samples_carry_every_struct_field() {
    for (topic, _, value) in crate::golden_samples() {
        let keys: BTreeSet<&str> = value
            .as_object()
            .expect("payload is an object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, struct_fields(topic), "{topic}");
    }
}

#[test]
fn golden_samples_cover_every_topic_with_every_field_set() {
    let defined: BTreeSet<(&str, u32)> = contracts().iter().map(|c| (c.topic, c.version)).collect();
    let sampled: BTreeSet<(&str, u32)> = crate::golden_samples().iter().map(|(t, v, _)| (*t, *v)).collect();
    assert_eq!(sampled, defined);
    for (topic, _, value) in crate::golden_samples() {
        // The Option-None sample of `review.merged` leaves its merger unset on purpose.
        let no_merger = topic == "review.merged" && value["merged_by_id"].is_null();
        for (key, field) in value.as_object().expect("payload is an object") {
            if no_merger && (key == "merged_by_id" || key == "merged_by_handle") {
                continue;
            }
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
