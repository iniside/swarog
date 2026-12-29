//! The subscriptions entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{Convention, Entry, InputPolicy};

const ASKED_PRODUCTS_RATIONALE: &str = "at most subscriptionsapi::MAX_ASKED_PRODUCTS per call: subscriptions refuses a longer list as Invalid, and the ids of a shorter one are neither compared nor stored, since no product can be offered yet";

/// The input policy of `subscriptions.listOffers`.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let key = InputKey {
        wire_method: "subscriptions.listOffers".to_owned(),
        wire_field_name: "product_ids".to_owned(),
        exposure: Exposure::External,
    };
    let policy = InputPolicy::Opaque {
        rationale: ASKED_PRODUCTS_RATIONALE,
    };
    vec![(key, policy)]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "subscriptions",
        stances: vec![
            (
                Convention::EnvValidation,
                na("subscriptions reads no environment variable"),
            ),
            (
                Convention::InputByteCaps,
                na("the one operation, subscriptions.listOffers, takes product ids and keeps none of them"),
            ),
            (
                Convention::InfraOutage503,
                na("subscriptions asks no other module, and its one operation reads nothing"),
            ),
            (
                Convention::ArgonParity,
                na("subscriptions performs no password hashing"),
            ),
        ],
    }
}
