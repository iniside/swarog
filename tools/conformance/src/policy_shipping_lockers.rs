//! The rows of parcel lockers, the search and the code an order takes, in the input policy, cap and env cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, EnvCase, InputPolicy};

const QUERY: &str = "shipping::points::checked_query admits, trimmed, MIN_LOCKER_QUERY_CHARS..=MAX_LOCKER_QUERY_CHARS characters (at most four bytes each) before the source of lockers is asked; the text is never stored or logged. The \"shipping search lockers query\" CapCase drives Service::search_lockers ITSELF with one-byte characters and no source, so at the cap it answers Unavailable and over it Invalid";

const CODE: &str = "shipping::order_locker::checked_code caps the code, its spaces left out, in Service::set_address before the store or the source of lockers is asked and before the transaction opens; only the code the source answers is stored. The \"shipping set address locker code\" CapCase drives Service::set_address ITSELF without a store, so at the cap it answers Internal and over it Invalid";

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    [
        (
            "shipping.searchLockers",
            "query",
            shippingapi::MAX_LOCKER_QUERY_CHARS,
            QUERY,
        ),
        (
            "shipping.setAddress",
            "locker_code",
            shippingapi::MAX_LOCKER_CODE_BYTES,
            CODE,
        ),
    ]
    .into_iter()
    .map(|(method, field, cap, basis)| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, InputPolicy::Validated { cap, basis })
    })
    .collect()
}

pub(crate) fn code_case() -> CapCase {
    CapCase {
        name: "shipping set address locker code",
        cap: shippingapi::MAX_LOCKER_CODE_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("shipping.setAddress", "locker_code")],
        probe: Arc::new(shipping::conformance::conformance_address_locker_code_rejected),
    }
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
