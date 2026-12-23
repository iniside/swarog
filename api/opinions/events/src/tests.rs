use bus::HistoryPolicy;
use serde_json::json;

use crate::{golden_samples, TotalsChanged, TOTALS_CHANGED};

#[test]
fn topic_is_version_1_and_kept_forever() {
    let contract = *TOTALS_CHANGED.contract();
    assert_eq!((contract.topic, contract.version), ("opinions.totals_changed", 1));
    assert_eq!(contract.history, HistoryPolicy::KeepForever);
}

/// The whole wire shape, so a field about a person cannot join it unseen.
#[test]
fn golden_sample_is_the_product_its_counts_and_the_revision_and_round_trips() {
    let samples = golden_samples();
    assert_eq!(samples.len(), 1);
    let (topic, version, value) = samples[0].clone();
    assert_eq!((topic, version), ("opinions.totals_changed", 1));
    assert_eq!(
        value,
        json!({"product_id": "product-1", "revision": 7,
               "stars_1": 1, "stars_2": 0, "stars_3": 2, "stars_4": 3, "stars_5": 4})
    );
    let parsed: TotalsChanged = serde_json::from_value(value.clone()).expect("parses");
    assert_eq!(serde_json::to_value(parsed).expect("serializes"), value);
}
