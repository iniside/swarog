//! `opinionsevents` — the published event vocabulary of the opinions domain, emitted in the
//! transaction that changes the public reviews.
//!
//! **Opinions events name no person**: no user, order, review, text or signature. The topic is kept
//! forever, so nothing that has to be deleted may be in it.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`; anything else is a new
//! version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// The public reviews of one product counted per star, all zero when none is left. `revision` grows with
/// every change of the product's totals and never restarts. Events of one product can arrive out of order
/// and more than once with the same revision: a consumer keeps the one with the highest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TotalsChanged {
    pub product_id: String,
    pub revision: i64,
    pub stars_1: i64,
    pub stars_2: i64,
    pub stars_3: i64,
    pub stars_4: i64,
    pub stars_5: i64,
}

pub static TOTALS_CHANGED: LazyLock<EventType<TotalsChanged>> =
    LazyLock::new(|| define("opinions.totals_changed", 1, HistoryPolicy::KeepForever));

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![(
        "opinions.totals_changed",
        1,
        serde_json::to_value(TotalsChanged {
            product_id: "product-1".to_string(),
            revision: 7,
            stars_1: 1,
            stars_2: 0,
            stars_3: 2,
            stars_4: 3,
            stars_5: 4,
        })
        .expect("TotalsChanged serializes to json"),
    )]
}

#[cfg(test)]
mod tests;
