//! The payments entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, EnvCase, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const LANGUAGE_RATIONALE: &str = "a closed vocabulary: payments::consent::current admits only pl and en and the op answers Invalid for anything else before any statement and any other call";

const CONSENT_VERSION_RATIONALE: &str = "compared with the one version payments::consent holds: the op answers Conflict for anything else before any statement and any other call, so only that constant is ever stored";

const SAVING_ID_RATIONALE: &str = "an opaque uuid: payments::methods::is_uuid admits only the 36-byte shape of hex digits and hyphens and the op answers NotFound, as for a saving of somebody else, for anything else before any statement; a bound parameter, echoed only when it names a saving of the caller";

const RETURN_URL_BASIS: &str = "payments::savings refuses an address over paymentsapi::MAX_RETURN_URL_BYTES as the first statement of Savings::start, before accounts and the database are asked. The \"payments return url\" CapCase drives Methods::start_saving ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const CHARGE_PERSON_RATIONALE: &str = "the person and the method a trusted caller names: payments.make_charge_once goes on only when a kept method has this id and this owner, so only ids payments already holds are ever stored; anything else answers NoSuchMethod";

const CHARGE_CURRENCY_RATIONALE: &str = "a fixed shape, not free text: payments::charges::check admits exactly three ASCII capital letters as a part of the first statement of Charging::charge and answers Invalid for anything else";

const CHARGE_LOOKUP_RATIONALE: &str = "a lookup by a trusted caller: only bound as a parameter of one lookup of the charge that is read or cancelled, never stored or echoed; a word no charge was made with finds none";

const CHARGE_BASIS: &str = "payments::charges::check caps it as the first statement of Charging::charge, before the database is asked. Its CapCase drives Charges::charge ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const METHOD_ID_RATIONALE: &str = "an opaque uuid: payments::methods::is_uuid admits only the 36-byte shape of hex digits and hyphens and the call answers as for a method nobody has for anything else before any statement; a bound lookup parameter that is never stored";

/// The input policy of the payments operations that take text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, exposure, policy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure,
        };
        (key, policy)
    };
    let external = |method, field, policy| row(method, field, Exposure::External, policy);
    let wire = |method, field, policy| row(method, field, Exposure::Wire, policy);
    let charge = |cap| InputPolicy::Validated {
        cap,
        basis: CHARGE_BASIS,
    };
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let return_url = InputPolicy::Validated {
        cap: paymentsapi::MAX_RETURN_URL_BYTES,
        basis: RETURN_URL_BASIS,
    };
    vec![
        wire("payments.cancelCharge", "caller", opaque(CHARGE_LOOKUP_RATIONALE)),
        wire("payments.cancelCharge", "key", opaque(CHARGE_LOOKUP_RATIONALE)),
        wire(
            "payments.charge",
            "charge.caller",
            charge(paymentsapi::MAX_CALLER_BYTES),
        ),
        wire("payments.charge", "charge.currency", opaque(CHARGE_CURRENCY_RATIONALE)),
        wire(
            "payments.charge",
            "charge.key",
            charge(paymentsapi::MAX_CHARGE_KEY_BYTES),
        ),
        wire("payments.charge", "charge.method_id", opaque(CHARGE_PERSON_RATIONALE)),
        wire(
            "payments.charge",
            "charge.statement",
            charge(paymentsapi::MAX_STATEMENT_BYTES),
        ),
        wire("payments.charge", "charge.user_id", opaque(CHARGE_PERSON_RATIONALE)),
        wire("payments.chargeByKey", "caller", opaque(CHARGE_LOOKUP_RATIONALE)),
        wire("payments.chargeByKey", "key", opaque(CHARGE_LOOKUP_RATIONALE)),
        external("payments.removeMethod", "method_id", opaque(METHOD_ID_RATIONALE)),
        row(
            "payments.savedMethod",
            "method_id",
            Exposure::Wire,
            opaque(METHOD_ID_RATIONALE),
        ),
        external("payments.saving", "saving_id", opaque(SAVING_ID_RATIONALE)),
        external("payments.savingConsent", "language", opaque(LANGUAGE_RATIONALE)),
        external(
            "payments.startSaving",
            "consent_version",
            opaque(CONSENT_VERSION_RATIONALE),
        ),
        external("payments.startSaving", "language", opaque(LANGUAGE_RATIONALE)),
        external("payments.startSaving", "return_url", return_url),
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
        module: "payments",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![EnvCase {
                    var: "PAYMENTS_SECRETS_KEK",
                    bad_value: "hunter2",
                    expect: "invalid PAYMENTS_SECRETS_KEK",
                }])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "payments return url",
                        cap: paymentsapi::MAX_RETURN_URL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.startSaving", "return_url")],
                        probe: Arc::new(payments::conformance::conformance_return_url_rejected),
                    },
                    CapCase {
                        name: "payments charge caller",
                        cap: paymentsapi::MAX_CALLER_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.charge", "charge.caller")],
                        probe: Arc::new(payments::conformance::conformance_charge_caller_rejected),
                    },
                    CapCase {
                        name: "payments charge key",
                        cap: paymentsapi::MAX_CHARGE_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.charge", "charge.key")],
                        probe: Arc::new(payments::conformance::conformance_charge_key_rejected),
                    },
                    CapCase {
                        name: "payments charge statement",
                        cap: paymentsapi::MAX_STATEMENT_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.charge", "charge.statement")],
                        probe: Arc::new(payments::conformance::conformance_charge_statement_rejected),
                    },
                    CapCase {
                        name: "cp.invoke payments input value",
                        cap: payments::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("payments"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(payments::conformance::conformance_cp_invoke_input_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "payments start_saving over a Contacts capability that answers Unavailable",
                    probe: Arc::new(|| {
                        Box::pin(async { outage(payments::conformance::conformance_contacts_outage().await) })
                    }),
                }])),
            ),
            (Convention::ArgonParity, na("payments performs no password hashing")),
        ],
    }
}
