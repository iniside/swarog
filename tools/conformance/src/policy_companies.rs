//! The companies entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const ID_RATIONALE: &str = "an opaque uuid: companies::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers Ok(None), as for a company the user may not buy for, for anything else before any statement; a bound parameter, never stored or echoed";

const NUMBER_RATIONALE: &str = "a fixed shape: companies::tax_number::parse admits only ten ASCII digits with a right check digit among spaces and dashes and the op answers Ok(None), as for a number no company has, for anything else before any statement; the ten digits are only a bound parameter, never stored or echoed";

const IDS_BASIS: &str = "companies::reads::names_of refuses a list over companiesapi::MAX_COMPANY_IDS before any statement; the cap bounds ITEM COUNT, like accounts.usersById's ids, and an id that is no uuid is dropped. The \"companies names by ids count\" CapCase drives CompanyDirectory::company_names ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const PEOPLE_ID_RATIONALE: &str = "an opaque uuid: companies::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers NotFound, as for a company the caller is not in, for anything else before any statement; a bound parameter, never stored or echoed";

/// The input policy of the companies operations that take text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, rationale| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::Wire,
        };
        (key, InputPolicy::Opaque { rationale })
    };
    let people_id = InputKey {
        wire_method: "companies.companyPeople".to_owned(),
        wire_field_name: "company_id".to_owned(),
        exposure: Exposure::External,
    };
    let people_id_policy = InputPolicy::Opaque {
        rationale: PEOPLE_ID_RATIONALE,
    };
    let ids = InputKey {
        wire_method: "companies.companyNames".to_owned(),
        wire_field_name: "company_ids".to_owned(),
        exposure: Exposure::Wire,
    };
    let ids_policy = InputPolicy::Validated {
        cap: companiesapi::MAX_COMPANY_IDS,
        basis: IDS_BASIS,
    };
    vec![
        row("companies.companyByNumber", "tax_number", NUMBER_RATIONALE),
        row("companies.companyForBuyer", "company_id", ID_RATIONALE),
        row("companies.companyForBuyer", "user_id", ID_RATIONALE),
        row("companies.companyRole", "company_id", ID_RATIONALE),
        row("companies.companyRole", "user_id", ID_RATIONALE),
        (ids, ids_policy),
        (people_id, people_id_policy),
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
            (Convention::EnvValidation, na("companies reads no environment variable")),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "companies names by ids count",
                        cap: companiesapi::MAX_COMPANY_IDS,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("companies.companyNames", "company_ids")],
                        probe: Arc::new(companies::conformance::conformance_company_ids_rejected),
                    },
                    CapCase {
                        name: "companies form name",
                        cap: companiesapi::MAX_COMPANY_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(companies::conformance::conformance_name_rejected),
                    },
                    CapCase {
                        name: "companies form address lines",
                        cap: companiesapi::MAX_COMPANY_LINE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(companies::conformance::conformance_address_line_rejected),
                    },
                    CapCase {
                        name: "companies form postal code",
                        cap: companiesapi::MAX_COMPANY_POSTAL_CODE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(companies::conformance::conformance_postal_code_rejected),
                    },
                    CapCase {
                        name: "companies form city",
                        cap: companiesapi::MAX_COMPANY_CITY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[],
                        probe: Arc::new(companies::conformance::conformance_city_rejected),
                    },
                    CapCase {
                        name: "cp.invoke companies input value",
                        cap: companies::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("companies"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(companies::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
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
            (Convention::ArgonParity, na("companies performs no password hashing")),
        ],
    }
}
