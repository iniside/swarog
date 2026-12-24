//! The rows of the search for parcel lockers in the input policy, cap and env cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, EnvCase, InputPolicy};

const QUERY: &str = "shipping::points::checked_query admits, trimmed, MIN_LOCKER_QUERY_CHARS..=MAX_LOCKER_QUERY_CHARS characters (at most four bytes each) before the source of lockers is asked; the text is never stored or logged. The \"shipping search lockers query\" CapCase drives Service::search_lockers ITSELF with one-byte characters and no source, so at the cap it answers Unavailable and over it Invalid";

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    vec![(
        InputKey {
            wire_method: "shipping.searchLockers".to_owned(),
            wire_field_name: "query".to_owned(),
            exposure: Exposure::External,
        },
        InputPolicy::Validated {
            cap: shippingapi::MAX_LOCKER_QUERY_CHARS,
            basis: QUERY,
        },
    )]
}

pub(crate) fn query_case() -> CapCase {
    CapCase {
        name: "shipping search lockers query",
        cap: shippingapi::MAX_LOCKER_QUERY_CHARS,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("shipping.searchLockers", "query")],
        probe: Arc::new(shipping::conformance::conformance_locker_query_rejected),
    }
}

pub(crate) fn provider_case() -> EnvCase {
    EnvCase {
        var: "SHIPPING_POINTS_PROVIDER",
        bad_value: "pigeon",
        expect: "is not a known source of parcel lockers",
    }
}
