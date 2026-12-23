//! The opinions entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const PRODUCT_RATIONALE: &str = "an opaque uuid: opinions::service::is_uuid_text admits only the 36-byte hyphenated hex shape and the op answers as for a product the caller has nothing with for anything else, before any statement; saveReview stores it only once store confirmed that very id as received";

const LANGUAGE_RATIONALE: &str = "a closed vocabulary: opinions::write::check admits exactly the values of opinionsapi::REVIEW_LANGUAGES and answers Invalid for anything else before store is asked";

const DRAFT_BASIS: &str = "opinions::write::check caps the trimmed value in Author::save_review before store is asked. The \"opinions save review …\" CapCase of the field drives the op ITSELF over a store that answers Unavailable, so at the cap it answers Unavailable and over it Invalid";

const CURSOR_RATIONALE: &str = "a fixed shape, not free text: opinions::public::decode admits only the empty string or at most MAX_REVIEW_CURSOR_BYTES bytes of the letter of the asked sort, two integers and a 36-byte hyphenated hex id, and answers Invalid for anything else before store is asked; the parts are only bound as keyset parameters, never stored or echoed";

const SORT_RATIONALE: &str = "a closed vocabulary, not free text: opinionsapi::ReviewSort is an enum, so the request decode refuses any other value";

const ASKED_PRODUCT_RATIONALE: &str = "an opaque uuid: opinions::service::is_uuid_text admits only the 36-byte hyphenated hex shape and the op answers NotFound for anything else before store is asked; the value is only a question to store and compared with product ids, never stored";

/// The input policy of `opinions.listReviews`, `opinions.myReview`, `opinions.saveReview` and `opinions.deleteReview`.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy: InputPolicy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    };
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let capped = |cap| InputPolicy::Validated {
        cap,
        basis: DRAFT_BASIS,
    };
    let save = "opinions.saveReview";
    let list = "opinions.listReviews";
    vec![
        row(list, "product_id", opaque(ASKED_PRODUCT_RATIONALE)),
        row(list, "sort", opaque(SORT_RATIONALE)),
        row(list, "cursor", opaque(CURSOR_RATIONALE)),
        row("opinions.myReview", "product_id", opaque(PRODUCT_RATIONALE)),
        row("opinions.deleteReview", "product_id", opaque(PRODUCT_RATIONALE)),
        row(save, "product_id", opaque(PRODUCT_RATIONALE)),
        row(save, "review.language", opaque(LANGUAGE_RATIONALE)),
        row(
            save,
            "review.signature",
            capped(opinionsapi::MAX_REVIEW_SIGNATURE_BYTES),
        ),
        row(save, "review.text", capped(opinionsapi::MAX_REVIEW_TEXT_BYTES)),
    ]
}

pub(crate) fn entry() -> Entry {
    Entry {
        module: "opinions",
        stances: vec![
            (Convention::EnvValidation, na("opinions reads no environment variable")),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "opinions save review text",
                        cap: opinionsapi::MAX_REVIEW_TEXT_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("opinions.saveReview", "review.text")],
                        probe: Arc::new(opinions::conformance::conformance_review_text_rejected),
                    },
                    CapCase {
                        name: "opinions save review signature",
                        cap: opinionsapi::MAX_REVIEW_SIGNATURE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("opinions.saveReview", "review.signature")],
                        probe: Arc::new(opinions::conformance::conformance_review_signature_rejected),
                    },
                    CapCase {
                        name: "cp.invoke opinions input value",
                        cap: opinions::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("opinions"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(opinions::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "opinions save_review over an Orders capability that answers Unavailable",
                    probe: Arc::new(|| {
                        Box::pin(async {
                            match opinions::conformance::conformance_orders_outage().await {
                                Err(error) if error.status.http() == 503 => OutageClass::Unavailable,
                                Err(error) => OutageClass::Other(format!(
                                    "unexpected error status {:?}: {}",
                                    error.status, error.msg
                                )),
                                Ok(()) => {
                                    OutageClass::Other("save_review succeeded with the Orders capability down".into())
                                }
                            }
                        })
                    }),
                }])),
            ),
            (Convention::ArgonParity, na("opinions performs no password hashing")),
        ],
    }
}
