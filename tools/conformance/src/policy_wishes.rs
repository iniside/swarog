//! The wishes entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const PRODUCT_RATIONALE: &str = "an opaque uuid: wishes::service::product_key admits only the 36-byte hyphenated hex shape and the op answers as for a product nobody has for anything else, before store is asked; addWish stores it only once store named its family";

const IMPORT_RATIONALE: &str = "opaque uuids, at most wishesapi::MAX_IMPORT_PRODUCTS per call: wishes::keep refuses a longer list as Invalid before store is asked, and an id wishes::service::product_key does not admit or store does not know is only named back to its caller, never stored";

/// The input policy of `wishes.addWish`, `wishes.removeWish` and `wishes.importWishes`.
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
        row("wishes.importWishes", "product_ids", IMPORT_RATIONALE),
        row("wishes.removeWish", "product_id", PRODUCT_RATIONALE),
    ]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "wishes",
        stances: vec![
            (Convention::EnvValidation, na("wishes reads no environment variable")),
            (
                Convention::InputByteCaps,
                na("wishes takes only product ids from a caller, admitted by their shape"),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "wishes add_wish over an Orders capability that answers Unavailable",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match wishes::conformance::conformance_store_outage().await {
                                Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(()) => OutageClass::Other("add_wish succeeded with the store down".into()),
                            }
                        })
                    }),
                }])),
            ),
            (Convention::ArgonParity, na("wishes performs no password hashing")),
        ],
    }
}
