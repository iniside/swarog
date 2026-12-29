//! The giftcards entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, EnvCase, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const HISTORY_CALL: &str = "giftcards.cardHistory";
const ADD_CALL: &str = "giftcards.addCard";
const HOLD_CALL: &str = "giftcards.hold";
const RELEASE_CALL: &str = "giftcards.release";
const SPEND_CALL: &str = "giftcards.spend";
const GIVE_BACK_CALL: &str = "giftcards.giveBack";

const BUY_CALL: &str = "giftcards.buyCard";
const PURCHASE_CALL: &str = "giftcards.purchase";
const PURCHASES_CALL: &str = "giftcards.myPurchases";
const SEND_AGAIN_CALL: &str = "giftcards.sendAgain";

const PURCHASE_BASIS: &str = "giftcards::selling::checked refuses a recipient_email, recipient_name, message or return_url over its cap as the first checks of Sales::buy_card, before accounts, payments and the database; the address must then be one email address, the name only letters, spaces, hyphens, apostrophes and the full stops of initials, and the message without links, addresses and control or invisible characters (giftcards::buyers_words), and both are only bound parameters and plain text of one mail. The \"giftcards purchase\" CapCases drive Sales::buy_card itself";

const PURCHASES_CURSOR_BASIS: &str = "giftcards::reading::decode_cursor, as for giftcards.cardHistory: Sales::my_purchases calls it before the limit and any statement. The \"giftcards purchases cursor\" CapCase drives Sales::my_purchases itself";

const SEND_AGAIN_BASIS: &str = "giftcards::selling::recipient, as for giftcards.buyCard: Sales::send_again calls it before any statement, and what is left must be one email address; it is a bound parameter and the address of one mail, never logged. The \"giftcards send again recipient_email\" CapCase drives Sales::send_again itself";

const KEY_RATIONALE: &str = "an opaque uuid: giftcards::selling::checked admits only 36 bytes of hex digits and hyphens and answers Invalid for anything else before any statement; the value is a bound parameter kept with the purchase and compared with the keys of the caller's own";

const PURCHASE_ID_RATIONALE: &str = "an opaque uuid: Sales::purchase and Sales::send_again answer any id giftcards::reading::can_be_a_card does not admit as an unknown purchase before any statement; the value is only compared with the ids of the caller's purchases, never stored or echoed";

const PURCHASE_CURRENCY_RATIONALE: &str = "a closed set: giftcards::selling::sells admits only the currency of the offer, and begin_purchase stores no new purchase of another one; the value is a bound parameter and never echoed";

const DAY_RATIONALE: &str = "a fixed shape, not free text: giftcards::selling::checked admits only 10 bytes of digits and hyphens, and begin_purchase compares it with the written days of the offer, so nothing else is stored";

const PURCHASE_LANGUAGE_RATIONALE: &str = "a closed set, not free text: giftcards::selling::checked admits only pl and en and answers Invalid for anything else before any statement";

const CURSOR_BASIS: &str = "giftcards::reading::decode_cursor checks MAX_CURSOR_BYTES as its first check after the empty cursor, and card_history calls it before the limit and any statement; what is left must be the decimal id of a movement as a page wrote it, else Invalid, and is only bound as the keyset parameter beside the caller's own id. The \"giftcards history cursor\" CapCase drives Cards::card_history itself and tells the two refusals apart by their message";

const CODE_BASIS: &str = "giftcards::adding::check_size refuses a code over MAX_CODE_BYTES as the first check of Cards::add_card, before accounts and the database; giftcards::code::Code::typed then admits only the letters of a code, whose SHA-256 digest is the bound parameter, and it is never stored, echoed or logged. The \"giftcards code\" CapCase drives Cards::add_card itself";

const CARD_RATIONALE: &str = "an opaque uuid: giftcards::reading::can_be_a_card admits only 36 bytes of hex digits and hyphens, and the op answers anything else as an unknown card, an empty page, before any statement; the value is only compared with the ids of the caller's cards, never stored or echoed";

const HOLD_KEY_BASIS: &str = "giftcards::holding::check_name refuses a key that is empty, over MAX_HOLD_KEY_BYTES or not ASCII without spaces as the first check of every call of Holds, before the database. The \"giftcards hold key\" CapCase drives all four calls against a pool that cannot connect, so at the cap they answer Unavailable and over it Invalid";

const ORDER_ID_BASIS: &str = "giftcards::holding::check refuses an order_id over MAX_ORDER_ID_BYTES or not ASCII without spaces before the database. The \"giftcards order id\" CapCase drives Holds::hold itself against a pool that cannot connect";

const RETURN_KEY_BASIS: &str = "giftcards::holding::check_name refuses a return_key over MAX_RETURN_KEY_BYTES or not ASCII without spaces before the database. The \"giftcards return key\" CapCase drives Holds::give_back itself against a pool that cannot connect";

const HELD_CARD_RATIONALE: &str = "an opaque uuid: giftcards::reading::can_be_a_card admits only 36 bytes of hex digits and hyphens, and Holds::hold answers NoSuchCard for anything else before any statement";

const HOLD_CURRENCY_RATIONALE: &str = "a fixed shape, not free text: giftcards::holding::check admits exactly three ASCII capital letters and answers Invalid for anything else before any statement";

const HOLD_USER_RATIONALE: &str = "the person a trusted caller names: only compared with the owner of the card, never stored or echoed; anybody but the owner is answered NoSuchCard";

/// The input policy of the operations of `Cards`, `Holds` and `Sales` that take a text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let exposed = |method: &str, field: &str, exposure, policy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure,
        };
        (key, policy)
    };
    let row = |method, field, policy| exposed(method, field, Exposure::External, policy);
    let wire = |method, field, policy| exposed(method, field, Exposure::Wire, policy);
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let hold_key = || InputPolicy::Validated {
        cap: giftcardsapi::MAX_HOLD_KEY_BYTES,
        basis: HOLD_KEY_BASIS,
    };
    let order_id = InputPolicy::Validated {
        cap: giftcardsapi::MAX_ORDER_ID_BYTES,
        basis: ORDER_ID_BASIS,
    };
    let return_key = InputPolicy::Validated {
        cap: giftcardsapi::MAX_RETURN_KEY_BYTES,
        basis: RETURN_KEY_BASIS,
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
    let purchase = |cap| InputPolicy::Validated {
        cap,
        basis: PURCHASE_BASIS,
    };
    let purchases_cursor = InputPolicy::Validated {
        cap: giftcardsapi::MAX_CURSOR_BYTES,
        basis: PURCHASES_CURSOR_BASIS,
    };
    vec![
        row(BUY_CALL, "idempotency_key", opaque(KEY_RATIONALE)),
        row(BUY_CALL, "purchase.currency", opaque(PURCHASE_CURRENCY_RATIONALE)),
        row(BUY_CALL, "purchase.day", opaque(DAY_RATIONALE)),
        row(BUY_CALL, "purchase.language", opaque(PURCHASE_LANGUAGE_RATIONALE)),
        row(BUY_CALL, "purchase.message", purchase(giftcardsapi::MAX_MESSAGE_BYTES)),
        row(
            BUY_CALL,
            "purchase.recipient_email",
            purchase(giftcardsapi::MAX_RECIPIENT_EMAIL_BYTES),
        ),
        row(
            BUY_CALL,
            "purchase.recipient_name",
            purchase(giftcardsapi::MAX_RECIPIENT_NAME_BYTES),
        ),
        row(
            BUY_CALL,
            "purchase.return_url",
            purchase(paymentsapi::MAX_RETURN_URL_BYTES),
        ),
        row(PURCHASES_CALL, "cursor", purchases_cursor),
        row(PURCHASE_CALL, "purchase_id", opaque(PURCHASE_ID_RATIONALE)),
        row(SEND_AGAIN_CALL, "purchase_id", opaque(PURCHASE_ID_RATIONALE)),
        row(
            SEND_AGAIN_CALL,
            "recipient_email",
            InputPolicy::Validated {
                cap: giftcardsapi::MAX_RECIPIENT_EMAIL_BYTES,
                basis: SEND_AGAIN_BASIS,
            },
        ),
        row(ADD_CALL, "code", code),
        row(HISTORY_CALL, "card_id", card),
        row(HISTORY_CALL, "cursor", cursor),
        wire(GIVE_BACK_CALL, "key", hold_key()),
        wire(GIVE_BACK_CALL, "return_key", return_key),
        wire(HOLD_CALL, "hold.card_id", opaque(HELD_CARD_RATIONALE)),
        wire(HOLD_CALL, "hold.currency", opaque(HOLD_CURRENCY_RATIONALE)),
        wire(HOLD_CALL, "hold.key", hold_key()),
        wire(HOLD_CALL, "hold.order_id", order_id),
        wire(HOLD_CALL, "hold.user_id", opaque(HOLD_USER_RATIONALE)),
        wire(RELEASE_CALL, "key", hold_key()),
        wire(SPEND_CALL, "key", hold_key()),
    ]
}

fn purchase_cap(
    name: &'static str,
    field: &'static str,
    cap: usize,
    proves: &'static [(&'static str, &'static str)],
) -> CapCase {
    CapCase {
        name,
        cap,
        exact: false,
        writer: None,
        credential: None,
        proves,
        probe: Arc::new(move |len| giftcards::conformance::conformance_purchase_text_rejected(field, len)),
    }
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "giftcards",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![EnvCase {
                    var: "GIFTCARDS_SHOP_BASE_URL",
                    bad_value: "shop.example/kovan/",
                    expect: "invalid GIFTCARDS_SHOP_BASE_URL: must be an absolute http or https URL",
                }])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "cp.invoke giftcards input value",
                        cap: giftcards::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("giftcards"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(giftcards::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "giftcards history cursor",
                        cap: giftcardsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(HISTORY_CALL, "cursor")],
                        probe: Arc::new(giftcards::conformance::conformance_cursor_rejected),
                    },
                    purchase_cap(
                        "giftcards purchase recipient_email",
                        "recipient_email",
                        giftcardsapi::MAX_RECIPIENT_EMAIL_BYTES,
                        &[(BUY_CALL, "purchase.recipient_email")],
                    ),
                    purchase_cap(
                        "giftcards purchase recipient_name",
                        "recipient_name",
                        giftcardsapi::MAX_RECIPIENT_NAME_BYTES,
                        &[(BUY_CALL, "purchase.recipient_name")],
                    ),
                    purchase_cap(
                        "giftcards purchase message",
                        "message",
                        giftcardsapi::MAX_MESSAGE_BYTES,
                        &[(BUY_CALL, "purchase.message")],
                    ),
                    purchase_cap(
                        "giftcards purchase return_url",
                        "return_url",
                        paymentsapi::MAX_RETURN_URL_BYTES,
                        &[(BUY_CALL, "purchase.return_url")],
                    ),
                    CapCase {
                        name: "giftcards send again recipient_email",
                        cap: giftcardsapi::MAX_RECIPIENT_EMAIL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(SEND_AGAIN_CALL, "recipient_email")],
                        probe: Arc::new(giftcards::conformance::conformance_send_again_email_rejected),
                    },
                    CapCase {
                        name: "giftcards purchases cursor",
                        cap: giftcardsapi::MAX_CURSOR_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(PURCHASES_CALL, "cursor")],
                        probe: Arc::new(giftcards::conformance::conformance_purchases_cursor_rejected),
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
                    CapCase {
                        name: "giftcards hold key",
                        cap: giftcardsapi::MAX_HOLD_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[
                            (HOLD_CALL, "hold.key"),
                            (RELEASE_CALL, "key"),
                            (SPEND_CALL, "key"),
                            (GIVE_BACK_CALL, "key"),
                        ],
                        probe: Arc::new(giftcards::conformance::conformance_hold_key_rejected),
                    },
                    CapCase {
                        name: "giftcards order id",
                        cap: giftcardsapi::MAX_ORDER_ID_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(HOLD_CALL, "hold.order_id")],
                        probe: Arc::new(giftcards::conformance::conformance_order_id_rejected),
                    },
                    CapCase {
                        name: "giftcards return key",
                        cap: giftcardsapi::MAX_RETURN_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[(GIVE_BACK_CALL, "return_key")],
                        probe: Arc::new(giftcards::conformance::conformance_return_key_rejected),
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
