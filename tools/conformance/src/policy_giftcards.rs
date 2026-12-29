//! The giftcards entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const HISTORY_CALL: &str = "giftcards.cardHistory";
const ADD_CALL: &str = "giftcards.addCard";

const CURSOR_BASIS: &str = "giftcards::reading::decode_cursor checks MAX_CURSOR_BYTES as its first check after the empty cursor, and card_history calls it before the limit and any statement; what is left must be the decimal id of a movement as a page wrote it, else Invalid, and is only bound as the keyset parameter beside the caller's own id. The \"giftcards history cursor\" CapCase drives Cards::card_history itself and tells the two refusals apart by their message";

const CODE_BASIS: &str = "giftcards::adding::check_size refuses a code over MAX_CODE_BYTES as the first check of Cards::add_card, before accounts and the database; giftcards::code::Code::typed then admits only the letters of a code, whose SHA-256 digest is the bound parameter, and it is never stored, echoed or logged. The \"giftcards code\" CapCase drives Cards::add_card itself";

const CARD_RATIONALE: &str = "an opaque uuid: giftcards::reading::can_be_a_card admits only 36 bytes of hex digits and hyphens, and the op answers anything else as an unknown card, an empty page, before any statement; the value is only compared with the ids of the caller's cards, never stored or echoed";

/// The input policy of the operations of `Cards` that take a text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    };
    let card = InputPolicy::Opaque {
        rationale: CARD_RATIONALE,
    };
    let cursor = InputPolicy::Validated {
        cap: giftcardsapi::MAX_CURSOR_BYTES,
        basis: CURSOR_BASIS,
    };
    let code = InputPolicy::Validated {
        cap: giftcardsapi::MAX_CODE_BYTES,
        basis: CODE_BASIS,
    };
    vec![
        row(ADD_CALL, "code", code),
        row(HISTORY_CALL, "card_id", card),
        row(HISTORY_CALL, "cursor", cursor),
    ]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "giftcards",
        stances: vec![
            (Convention::EnvValidation, na("giftcards reads no environment variable")),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "giftcards history cursor",
                        cap: giftcardsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(HISTORY_CALL, "cursor")],
                        probe: Arc::new(giftcards::conformance::conformance_cursor_rejected),
                    },
                    CapCase {
                        name: "giftcards code",
                        cap: giftcardsapi::MAX_CODE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(ADD_CALL, "code")],
                        probe: Arc::new(giftcards::conformance::conformance_code_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "giftcards my_cards over a database that is away",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match giftcards::conformance::conformance_database_outage().await {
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
            (Convention::ArgonParity, na("giftcards performs no password hashing")),
        ],
    }
}
