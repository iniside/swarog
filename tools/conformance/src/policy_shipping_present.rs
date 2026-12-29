//! The rows of an order's present in the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

const MESSAGE: &str = "shipping::present::checked_present admits, trimmed, at most MAX_PRESENT_MESSAGE_CHARS characters (at most four bytes each) in Service::set_address before the store is asked; no event, log or refusal carries the text. The \"shipping present message\" CapCase drives Service::set_address ITSELF without a store and with one-byte characters, so at the cap it answers Internal and over it Invalid";

const DAY: &str = "a fixed shape, not free text: shipping::present::checked_present admits only ten bytes of digits and hyphens before the store is asked, and shipping::present::keep_present only a day of the next MAX_PRESENT_WISH_DAYS or the one stored; the column is a date";

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    [
        (
            "present.message",
            InputPolicy::Validated {
                cap: shippingapi::MAX_PRESENT_MESSAGE_CHARS,
                basis: MESSAGE,
            },
        ),
        ("present.wished_day", InputPolicy::Opaque { rationale: DAY }),
    ]
    .into_iter()
    .map(|(field, policy)| {
        let key = InputKey {
            wire_method: "shipping.setAddress".to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    })
    .collect()
}

pub(crate) fn message_case() -> CapCase {
    CapCase {
        name: "shipping present message",
        cap: shippingapi::MAX_PRESENT_MESSAGE_CHARS,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("shipping.setAddress", "present.message")],
        probe: Arc::new(shipping::conformance::conformance_present_message_rejected),
    }
}
