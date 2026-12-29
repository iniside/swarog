//! The loyalty entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const CURSOR_BASIS: &str = "loyalty::reading::decode_cursor checks MAX_CURSOR_BYTES as its first check after the empty cursor, and my_history calls it before the limit and any statement; what is left must be the decimal id of a movement as a page wrote it, else Invalid, and is only bound as the keyset parameter beside the caller's own id. The \"loyalty history cursor\" CapCase drives Points::my_history itself and tells the two refusals apart by their message";

const ORDER_RATIONALE: &str = "an opaque uuid: loyalty::reading::can_be_an_order admits only 36 bytes of hex digits and hyphens, and the op answers anything else as an unknown order before any statement; the value is only compared with the ids of the caller's orders, never stored or echoed";

/// The input policy of the operations of `Points` that take a text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    };
    let cursor = InputPolicy::Validated {
        cap: loyaltyapi::MAX_CURSOR_BYTES,
        basis: CURSOR_BASIS,
    };
    let order = InputPolicy::Opaque {
        rationale: ORDER_RATIONALE,
    };
    vec![
        row("loyalty.myHistory", "cursor", cursor),
        row("loyalty.orderPoints", "order_id", order),
    ]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "loyalty",
        stances: vec![
            (Convention::EnvValidation, na("loyalty reads no environment variable")),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "loyalty history cursor",
                        cap: loyaltyapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("loyalty.myHistory", "cursor")],
                        probe: Arc::new(loyalty::conformance::conformance_cursor_rejected),
                    },
                    CapCase {
                        name: "cp.invoke loyalty input value",
                        cap: loyalty::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("loyalty"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(loyalty::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "loyalty my_points over a database that is away",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match loyalty::conformance::conformance_database_outage().await {
                                Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(()) => OutageClass::Other("the call succeeded with the database away".into()),
                            }
                        })
                    }),
                }])),
            ),
            (Convention::ArgonParity, na("loyalty performs no password hashing")),
        ],
    }
}
