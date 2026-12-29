//! The loyalty entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{Convention, Entry, InputPolicy};

const CURSOR_RATIONALE: &str = "no page gives a cursor yet: loyalty refuses any text but the empty one as Invalid, and neither compares nor stores it";

const ORDER_RATIONALE: &str = "never read: points are switched off, so every order is answered alike";

/// The input policy of the operations of `Points` that take a text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, rationale| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, InputPolicy::Opaque { rationale })
    };
    vec![
        row("loyalty.myHistory", "cursor", CURSOR_RATIONALE),
        row("loyalty.orderPoints", "order_id", ORDER_RATIONALE),
    ]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "loyalty",
        stances: vec![
            (Convention::EnvValidation, na("loyalty reads no environment variable")),
            (
                Convention::InputByteCaps,
                na("loyalty takes only a cursor and an order id from a caller and keeps neither"),
            ),
            (
                Convention::InfraOutage503,
                na("loyalty asks no other module, and its operations read nothing"),
            ),
            (Convention::ArgonParity, na("loyalty performs no password hashing")),
        ],
    }
}
