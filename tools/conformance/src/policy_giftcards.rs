//! The giftcards entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{Convention, Entry, InputPolicy};

const HISTORY_CALL: &str = "giftcards.cardHistory";

const CURSOR_RATIONALE: &str = "no page gives a cursor yet: giftcards refuses any text but the empty one as Invalid, and neither compares nor stores it";

const CARD_RATIONALE: &str = "never read: there is no card yet, so every id is answered alike with an empty page";

/// The input policy of the operations of `Cards` that take a text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |field: &str, rationale| {
        let key = InputKey {
            wire_method: HISTORY_CALL.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, InputPolicy::Opaque { rationale })
    };
    vec![row("card_id", CARD_RATIONALE), row("cursor", CURSOR_RATIONALE)]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "giftcards",
        stances: vec![
            (Convention::EnvValidation, na("giftcards reads no environment variable")),
            (
                Convention::InputByteCaps,
                na("giftcards takes only a card id and a cursor from a caller and keeps neither"),
            ),
            (
                Convention::InfraOutage503,
                na("giftcards asks no other module, and its operations read nothing"),
            ),
            (Convention::ArgonParity, na("giftcards performs no password hashing")),
        ],
    }
}
