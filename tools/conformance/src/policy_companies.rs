//! The companies entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const ID_RATIONALE: &str = "an opaque uuid: companies::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers Ok(None), as for a company the user may not buy for, for anything else before any statement; a bound parameter, never stored or echoed";

const NUMBER_RATIONALE: &str = "a fixed shape: companies::tax_number::parse admits only ten ASCII digits with a right check digit among spaces and dashes and the op answers Ok(None), as for a number no company has, for anything else before any statement; the ten digits are only a bound parameter, never stored or echoed";

/// The input policy of the operations of `CompanyDirectory`; `Buyer` takes no text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, rationale| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::Wire,
        };
        (key, InputPolicy::Opaque { rationale })
    };
    vec![
        row("companies.companyByNumber", "tax_number", NUMBER_RATIONALE),
        row("companies.companyForBuyer", "company_id", ID_RATIONALE),
        row("companies.companyForBuyer", "user_id", ID_RATIONALE),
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
        module: "companies",
        stances: vec![
            (
                Convention::EnvValidation,
                na("companies reads no environment variable"),
            ),
            (
                Convention::InputByteCaps,
                na("companies takes only ids and a VAT number from a caller, admitted by their shape"),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "companies add_buyer over a Directory capability that answers Unavailable",
                    probe: Arc::new(|| {
                        Box::pin(async { outage(companies::conformance::conformance_accounts_outage().await) })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                na("companies performs no password hashing"),
            ),
        ],
    }
}
