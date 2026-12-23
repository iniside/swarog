//! The wishes entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{Convention, Entry, EnvCase, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const PRODUCT_RATIONALE: &str = "an opaque uuid: wishes::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers as for a product nobody has for anything else, before store is asked; addWish stores it only once store named its family";

const IMPORT_RATIONALE: &str = "opaque uuids, at most wishesapi::MAX_IMPORT_PRODUCTS per call: wishes::keep refuses a longer list as Invalid before store is asked, and an id wishes::service::uuid_key does not admit or store does not know is only named back to its caller, never stored";

const ALERT_PRODUCT_RATIONALE: &str = "an opaque uuid: wishes::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers as for an unknown product for anything else, before store is asked; it is stored only once store named the product";

const ALERT_KIND_RATIONALE: &str = "a closed set of names, wishesapi::AlertKind: decoding the arguments refuses any other text before the op runs, so no caller's bytes reach a statement";

const ALERT_RATIONALE: &str = "an opaque uuid: wishes::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers Ok, as for an alert the caller does not have, for anything else before any statement; a bound parameter, never echoed";

const STOP_TOKEN_RATIONALE: &str = "an opaque token: wishes::alerts::stop_digest admits exactly 43 base64url characters and the op answers as for an unknown token for anything else before any statement; only its SHA-256 digest is a bound parameter, and it is never echoed, logged or stored";

/// The input policy of the operations of `Wishlist` and `Alerts` that take a text.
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
        row("wishes.addWish", "product_id", PRODUCT_RATIONALE),
        row("wishes.askAlert", "kind", ALERT_KIND_RATIONALE),
        row("wishes.askAlert", "product_id", ALERT_PRODUCT_RATIONALE),
        row("wishes.importWishes", "product_ids", IMPORT_RATIONALE),
        row("wishes.removeWish", "product_id", PRODUCT_RATIONALE),
        row("wishes.stopAlert", "alert_id", ALERT_RATIONALE),
        row("wishes.stopAlertsByLink", "token", STOP_TOKEN_RATIONALE),
    ]
}

fn outage(answer: Result<(), opsapi::Error>) -> OutageClass {
    match answer {
        Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
        Err(error) => OutageClass::Other(format!("unexpected error status {:?}: {}", error.status, error.msg)),
        Ok(()) => OutageClass::Other("the call succeeded with its peer down".into()),
    }
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "wishes",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    EnvCase {
                        var: "WISHES_SHOP_BASE_URL",
                        bad_value: "shop.example/kovan/",
                        expect: "invalid WISHES_SHOP_BASE_URL: must be an absolute http or https URL",
                    },
                    EnvCase {
                        var: "WISHES_ALERT_READ_SECONDS",
                        bad_value: "0",
                        expect: "invalid WISHES_ALERT_READ_SECONDS",
                    },
                    EnvCase {
                        var: "WISHES_ALERT_DAYS",
                        bad_value: "a year",
                        expect: "invalid WISHES_ALERT_DAYS",
                    },
                    EnvCase {
                        var: "WISHES_ALERT_MAILS",
                        bad_value: "maybe",
                        expect: "invalid WISHES_ALERT_MAILS",
                    },
                    EnvCase {
                        var: "WISHES_ALERT_MAILS_PER_HOUR",
                        bad_value: "0",
                        expect: "invalid WISHES_ALERT_MAILS_PER_HOUR",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                na("wishes takes only product and alert ids and stop tokens from a caller, admitted by their shape"),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![
                    OutageCase {
                        name: "wishes add_wish over an Orders capability that answers Unavailable",
                        probe: Arc::new(|| {
                            Box::pin(async { outage(wishes::conformance::conformance_store_outage().await) })
                        }),
                    },
                    OutageCase {
                        name: "wishes alert mail over a Contacts capability that answers Unavailable",
                        probe: Arc::new(|| {
                            Box::pin(async { outage(wishes::conformance::conformance_accounts_outage().await) })
                        }),
                    },
                ])),
            ),
            (Convention::ArgonParity, na("wishes performs no password hashing")),
        ],
    }
}
