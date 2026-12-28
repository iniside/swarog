//! The companies entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, EnvCase, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const ID_RATIONALE: &str = "an opaque uuid: companies::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers Ok(None), as for a company the user may not buy for, for anything else before any statement; a bound parameter, never stored or echoed";

const NUMBER_RATIONALE: &str = "a fixed shape: companies::tax_number::parse admits only ten ASCII digits with a right check digit among spaces and dashes and the op answers Ok(None), as for a number no company has, for anything else before any statement; the ten digits are only a bound parameter, never stored or echoed";

const IDS_BASIS: &str = "companies::reads::names_of refuses a list over companiesapi::MAX_COMPANY_IDS before any statement; the cap bounds ITEM COUNT, like accounts.usersById's ids, and an id that is no uuid is dropped. The \"companies names by ids count\" CapCase drives CompanyDirectory::company_names ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const PEOPLE_ID_RATIONALE: &str = "an opaque uuid: companies::service::uuid_key admits only the 36-byte hyphenated hex shape and the op answers NotFound, as for a company the caller is not in, for anything else before any statement; a bound parameter, never stored or echoed";

const PERSON_ID_RATIONALE: &str = "an opaque uuid: companies::manager::keys admits only what companies::service::uuid_key does and answers NotFound, as for somebody who is not in the company, for anything else before any statement; a bound parameter that a change stores only beside a row of companies.buyers or companies.accountants with that very id, never echoed";

const ROLE_RATIONALE: &str = "a closed vocabulary, not free text: serde admits only the variants of companiesapi::CompanyRole and the op answers Invalid for anything else before any statement; stored as which table holds the person";

const CURRENCY_RATIONALE: &str = "a fixed shape: companies::manager::check_limit admits only three ASCII uppercase letters and the op answers Invalid, without repeating the text, for anything else before any statement";

const NAME_BASIS: &str = "companies::manager::check_name trims the name and refuses one over companiesapi::MAX_PERSON_NAME_BYTES as the first statement of Service::set_person, before any SQL. The \"companies person name\" CapCase drives Buyer::set_person_name ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const INVITATION_ID_RATIONALE: &str = "an opaque uuid: companies::invitations::withdraw admits only what companies::service::uuid_key does and answers NotFound, as for an invitation that is not open, for anything else before any statement; a bound parameter, never stored or echoed";

const LANGUAGE_RATIONALE: &str = "a closed vocabulary, not free text: serde admits only the variants of companiesapi::MailLanguage and the op answers Invalid for anything else before any statement; never stored, it only picks the text of the mail";

const TOKEN_RATIONALE: &str = "an opaque token: companies::accepting::digest admits exactly 43 base64url characters and the op answers NotFound, as for an unknown token, for anything else before any statement; only its SHA-256 digest is a bound parameter, and it is never echoed or logged";

const INVITED_NAME_BASIS: &str = "companies::invitations::check trims the name and refuses one over companiesapi::MAX_PERSON_NAME_BYTES as the first statement of Service::invite, before any SQL. The \"companies invited name\" CapCase drives Buyer::invite_person ITSELF on a service without a shop's address, so at the cap it answers Conflict and over it Invalid";

const INVITED_EMAIL_BASIS: &str = "companies::invitations::check caps the trimmed address at companiesapi::MAX_INVITED_EMAIL_BYTES before any SQL. emailaddress::is_email, after the cap, admits at most 318 bytes, so it refuses an address of the cap's length too: the \"companies invited email\" CapCase drives Buyer::invite_person ITSELF and counts only the cap's own refusal, which is given over the cap and not at it";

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
    let external = |method: &str, field: &str, policy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    };
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let name_policy = InputPolicy::Validated {
        cap: companiesapi::MAX_PERSON_NAME_BYTES,
        basis: NAME_BASIS,
    };
    let invited_name = InputPolicy::Validated {
        cap: companiesapi::MAX_PERSON_NAME_BYTES,
        basis: INVITED_NAME_BASIS,
    };
    let invited_email = InputPolicy::Validated {
        cap: companiesapi::MAX_INVITED_EMAIL_BYTES,
        basis: INVITED_EMAIL_BASIS,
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
    let mut rows = vec![
        row("companies.companyByNumber", "tax_number", NUMBER_RATIONALE),
        row("companies.companyForBuyer", "company_id", ID_RATIONALE),
        row("companies.companyForBuyer", "user_id", ID_RATIONALE),
        row("companies.companyRole", "company_id", ID_RATIONALE),
        row("companies.companyRole", "user_id", ID_RATIONALE),
        (ids, ids_policy),
        external("companies.acceptInvitation", "token", opaque(TOKEN_RATIONALE)),
        external("companies.lookAtInvitation", "token", opaque(TOKEN_RATIONALE)),
        external(
            "companies.companyInvitations",
            "company_id",
            opaque(PEOPLE_ID_RATIONALE),
        ),
        external("companies.companyPeople", "company_id", opaque(PEOPLE_ID_RATIONALE)),
        external("companies.invitePerson", "company_id", opaque(PEOPLE_ID_RATIONALE)),
        external("companies.invitePerson", "email", invited_email),
        external("companies.invitePerson", "language", opaque(LANGUAGE_RATIONALE)),
        external("companies.invitePerson", "name", invited_name),
        external(
            "companies.invitePerson",
            "order_limit.currency",
            opaque(CURRENCY_RATIONALE),
        ),
        external("companies.invitePerson", "role", opaque(ROLE_RATIONALE)),
        external("companies.setPersonLimit", "limit.currency", opaque(CURRENCY_RATIONALE)),
        external("companies.setPersonName", "name", name_policy),
        external("companies.setPersonRole", "role", opaque(ROLE_RATIONALE)),
        external(
            "companies.withdrawInvitation",
            "company_id",
            opaque(PEOPLE_ID_RATIONALE),
        ),
        external(
            "companies.withdrawInvitation",
            "invitation_id",
            opaque(INVITATION_ID_RATIONALE),
        ),
    ];
    for method in [
        "companies.clearPersonLimit",
        "companies.removePerson",
        "companies.setPersonLimit",
        "companies.setPersonName",
        "companies.setPersonRole",
    ] {
        rows.push(external(method, "company_id", opaque(PEOPLE_ID_RATIONALE)));
        rows.push(external(method, "user_id", opaque(PERSON_ID_RATIONALE)));
    }
    rows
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
                Stance::Applies(Fixture::EnvValidation(vec![
                    EnvCase {
                        var: "COMPANIES_SHOP_BASE_URL",
                        bad_value: "shop.example/kovan/",
                        expect: "invalid COMPANIES_SHOP_BASE_URL: must be an absolute http or https URL",
                    },
                    EnvCase {
                        var: "COMPANIES_INVITATION_MAILS_PER_HOUR",
                        bad_value: "0",
                        expect: "invalid COMPANIES_INVITATION_MAILS_PER_HOUR",
                    },
                    EnvCase {
                        var: "COMPANIES_APPROVAL_MAILS_PER_HOUR",
                        bad_value: "0",
                        expect: "invalid COMPANIES_APPROVAL_MAILS_PER_HOUR",
                    },
                ])),
            ),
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
                        name: "companies person name",
                        cap: companiesapi::MAX_PERSON_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("companies.setPersonName", "name")],
                        probe: Arc::new(companies::conformance::conformance_person_name_rejected),
                    },
                    CapCase {
                        name: "companies invited name",
                        cap: companiesapi::MAX_PERSON_NAME_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("companies.invitePerson", "name")],
                        probe: Arc::new(companies::conformance::conformance_invited_name_rejected),
                    },
                    CapCase {
                        name: "companies invited email",
                        cap: companiesapi::MAX_INVITED_EMAIL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("companies.invitePerson", "email")],
                        probe: Arc::new(companies::conformance::conformance_invited_email_rejected),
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
                Stance::Applies(Fixture::InfraOutage503(vec![
                    OutageCase {
                        name: "companies add_buyer over a Directory capability that answers Unavailable",
                        probe: Arc::new(|| {
                            Box::pin(async { outage(companies::conformance::conformance_accounts_outage().await) })
                        }),
                    },
                    OutageCase {
                        name: "companies accept_invitation over a Contacts capability that answers Unavailable",
                        probe: Arc::new(|| {
                            Box::pin(async { outage(companies::conformance::conformance_contacts_outage().await) })
                        }),
                    },
                ])),
            ),
            (Convention::ArgonParity, na("companies performs no password hashing")),
        ],
    }
}
