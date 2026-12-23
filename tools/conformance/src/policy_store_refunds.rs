//! Store partial refund and order problem rows of the input policy and cap cases (split from `policy.rs`, which only takes rows).

use std::sync::Arc;

use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, InputPolicy};

pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy| {
        (
            InputKey {
                wire_method: method.to_owned(),
                wire_field_name: field.to_owned(),
                exposure: Exposure::Wire,
            },
            policy,
        )
    };
    vec![
        row(
            "store.askPartialRefund",
            "key",
            InputPolicy::Validated {
                cap: storeapi::MAX_IDEMPOTENCY_KEY_BYTES,
                basis: "store::partial_refunds::check_request checks the key is 1..=MAX_IDEMPOTENCY_KEY_BYTES bytes before the one statement of the request. The \"store ask partial refund key\" CapCase drives Service::ask_partial_refund ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it the refusal RefundRefusal::Malformed, an Ok answer because every Err of this method means that the request may have been taken",
            },
        ),
        row(
            "store.askPartialRefund",
            "order_id",
            InputPolicy::Opaque {
                rationale: "an order id matched only by equality against store.orders.id; one naming no order answers PartialRefundAnswer::UnknownOrder and nothing is written, so only an existing order's own id is ever stored",
            },
        ),
        row(
            "store.findPartialRefund",
            "refund_id",
            InputPolicy::Opaque {
                rationale: "a refund id matched only by equality against store.partial_refunds.id; it is never stored, and an answer carries the matched row's own id",
            },
        ),
        row(
            "store.findPartialRefundByKey",
            "key",
            InputPolicy::Opaque {
                rationale: "a refund key matched only by equality against store.partial_refunds.request_key; it is never stored, and an answer carries the matched row's own key",
            },
        ),
        row(
            "store.chooseOnProblem",
            "choice",
            InputPolicy::Opaque {
                rationale: "a closed enum of three words that serde rejects any other value of; the store binds its own word for it",
            },
        ),
        row(
            "store.chooseOnProblem",
            "order_id",
            InputPolicy::Opaque {
                rationale: "an order id matched only by equality against store.orders.id together with its owner; one that matches no order answers ProblemAnswer::UnknownOrder and nothing is written, so only an existing order's own id is ever stored",
            },
        ),
        row(
            "store.chooseOnProblem",
            "user_id",
            InputPolicy::Opaque {
                rationale: "a user id matched only by equality against store.orders.user_id; one that does not own the order is answered as an unknown order, and it is never stored or echoed",
            },
        ),
    ]
}

pub(crate) fn cap_cases() -> Vec<CapCase> {
    vec![CapCase {
        name: "store ask partial refund key",
        cap: storeapi::MAX_IDEMPOTENCY_KEY_BYTES,
        exact: false,
        writer: None,
        credential: None,
        proves: &[("store.askPartialRefund", "key")],
        probe: Arc::new(store::conformance::conformance_partial_refund_key_rejected),
    }]
}
