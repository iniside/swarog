//! Shipping return and problem choice rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy, OutageCase, OutageClass};

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy| {
        (
            InputKey {
                wire_method: method.to_owned(),
                wire_field_name: field.to_owned(),
                exposure: Exposure::External,
            },
            policy,
        )
    };
    let id = || InputPolicy::Opaque {
        rationale: super::SHIPPING_UUID_RATIONALE,
    };
    vec![
        row(
            "shipping.askReturn",
            "order_id",
            InputPolicy::Opaque {
                rationale: "an opaque uuid: shipping::service::is_uuid_text admits only the 36-byte hyphenated hex shape and the op answers NotFound for anything else before store is asked; it is stored only after store has answered an order of the caller with that very id",
            },
        ),
        row(
            "shipping.askReturn",
            "request.note",
            InputPolicy::Validated {
                cap: shippingapi::MAX_RETURN_NOTE_BYTES,
                basis: "shipping::returns::checked_note caps the trimmed note in Service::ask_return before store is asked. The \"shipping return note\" CapCase drives ask_return ITSELF without a store, so at the cap it answers Internal and over it Invalid",
            },
        ),
        row(
            "shipping.askReturn",
            "request.reason",
            InputPolicy::Opaque {
                rationale: "a closed set, not free text: shippingapi::ReturnReason is an enum the request decoder parses, and shipping stores its own spelling of the variant",
            },
        ),
        row(
            "shipping.chooseOnProblem",
            "choice",
            InputPolicy::Opaque {
                rationale: "a closed set, not free text: shippingapi::ProblemChoice is an enum the request decoder parses, and shipping passes store the variant of store's own enum",
            },
        ),
        row(
            "shipping.chooseOnProblem",
            "order_id",
            InputPolicy::Opaque {
                rationale: "an opaque uuid: shipping::service::is_uuid_text admits only the 36-byte hyphenated hex shape and the op answers NotFound for anything else before any statement and before store is asked; shipping only binds it as a lookup parameter and store matches it by equality",
            },
        ),
        row("shipping.myReturns", "order_id", id()),
        row("shipping.withdrawReturn", "return_id", id()),
    ]
}

pub(crate) fn note_case() -> CapCase {
    CapCase {
        name: "shipping return note",
        cap: shippingapi::MAX_RETURN_NOTE_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("shipping.askReturn", "request.note")],
        probe: Arc::new(shipping::conformance::conformance_return_note_rejected),
    }
}

pub(crate) fn outage_case() -> OutageCase {
    OutageCase {
        name: "shipping ask_return over an Orders capability that answers Unavailable",
        probe: Arc::new(|| {
            Box::pin(async {
                match shipping::conformance::conformance_return_orders_outage().await {
                    Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                    Err(error) => {
                        OutageClass::Other(format!("unexpected error status {:?}: {}", error.status, error.msg))
                    }
                    Ok(()) => OutageClass::Other("ask_return succeeded with the Orders capability down".into()),
                }
            })
        }),
    }
}
