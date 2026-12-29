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

const CHARGE_LOOKUP_RATIONALE: &str = "a lookup by a trusted caller: only bound as a parameter of one lookup of the charge that is read, cancelled or refunded, never stored or echoed; a word no charge was made with finds none";

const CHARGE_BASIS: &str = "payments::charges::check caps it as the first statement of Charging::charge, before the database is asked. Its CapCase drives Charges::charge ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const REFUND_KEY_BASIS: &str = "Charging::refund caps it as its first statement, before the database is asked. Its CapCase drives Charges::refund_charge ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const PAGE_BASIS: &str = "payments::pages::check caps it as the first statement of Paging::open_page, before the database is asked. Its CapCase drives Pages::open_page ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const PAGE_CURRENCY_RATIONALE: &str = "a fixed shape, not free text: payments::pages::check admits exactly three ASCII capital letters as a part of the first statement of Paging::open_page and answers Invalid for anything else";

const PAGE_LANGUAGE_RATIONALE: &str = "a closed vocabulary: payments::pages::check admits only pl and en as a part of the first statement of Paging::open_page and answers Invalid for anything else";

const PAGE_PERSON_RATIONALE: &str = "the person a trusted caller names, an id of accounts it holds itself: stored with the page to be compared with the user_id of a deleted account; never echoed and never sent to the provider";

const PAGE_LOOKUP_RATIONALE: &str = "a lookup by a trusted caller: only bound as a parameter of the lookup of the one page that is read or closed, never stored or echoed; a word no page was opened with finds none";

const SCHEDULE_BASIS: &str = "payments::schedules::check caps it as the first statement of Schedules::start_schedule, before the database is asked. Its CapCase drives Schedules::start_schedule ITSELF against a pool that cannot connect, so at the cap it answers Internal and over it Invalid";

const SCHEDULE_LOOKUP_RATIONALE: &str = "a lookup by a trusted caller: only bound as a parameter of the lookup of the one schedule that is read or changed, never stored or echoed; a word no schedule was started with finds none";

const SCHEDULE_PERSON_RATIONALE: &str = "the person and the method a trusted caller names: payments.start_schedule and payments.change_schedule go on only when payments.method_refused finds a kept method with this id and this owner, so only ids payments already holds are ever stored; anything else answers NoSuchMethod";

const SCHEDULE_DAY_RATIONALE: &str = "a fixed shape, not free text: payments::schedules::is_day admits only the ten bytes of a day of the calendar and the call answers Invalid for anything else before any statement; stored as a date";

const SCHEDULE_WORD_RATIONALE: &str = "a closed vocabulary: an enum of paymentsapi whose variants carry nothing, so any other word is refused when the request is read";

const METHOD_ID_RATIONALE: &str = "an opaque uuid: payments::methods::is_uuid admits only the 36-byte shape of hex digits and hyphens and the call answers as for a method nobody has for anything else before any statement; a bound lookup parameter that is never stored";

const PAYOUT_ID_RATIONALE: &str = "an opaque uuid: payments::methods::is_uuid admits only the 36-byte shape of hex digits and hyphens and the call answers as for a payout that does not exist for anything else before any statement; a bound lookup parameter that is never stored";

const HANDED_BASIS: &str = "payments::fake_payouts::check caps it as a part of the first statements of Payouts::pretend, before the database is asked. Its CapCase drives Payouts::pretend ITSELF against a pool that cannot connect, so at the cap it does not answer Invalid and over it it does";

const HANDED_CURRENCY_RATIONALE: &str = "a fixed shape, not free text: payments::fake_payouts::check admits exactly three ASCII capital letters and the call answers Invalid for anything else before any statement";

const HANDED_KIND_RATIONALE: &str = "a closed vocabulary: paymentsapi::HandedKind, whose variants carry nothing, so any other word is refused when the request is read";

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
    let page = |cap| InputPolicy::Validated { cap, basis: PAGE_BASIS };
    let schedule = |cap| InputPolicy::Validated {
        cap,
        basis: SCHEDULE_BASIS,
    };
    let handed_ref = InputPolicy::Validated {
        cap: paymentsapi::MAX_HANDED_REF_BYTES,
        basis: HANDED_BASIS,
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
        wire("payments.closePage", "caller", opaque(PAGE_LOOKUP_RATIONALE)),
        wire("payments.closePage", "key", opaque(PAGE_LOOKUP_RATIONALE)),
        wire("payments.moveSchedule", "caller", opaque(SCHEDULE_LOOKUP_RATIONALE)),
        wire("payments.moveSchedule", "first_day", opaque(SCHEDULE_DAY_RATIONALE)),
        wire("payments.moveSchedule", "reference", opaque(SCHEDULE_LOOKUP_RATIONALE)),
        wire("payments.openPage", "page.caller", page(paymentsapi::MAX_CALLER_BYTES)),
        wire("payments.openPage", "page.currency", opaque(PAGE_CURRENCY_RATIONALE)),
        wire(
            "payments.openPage",
            "page.email",
            page(paymentsapi::MAX_PAGE_EMAIL_BYTES),
        ),
        wire("payments.openPage", "page.key", page(paymentsapi::MAX_CHARGE_KEY_BYTES)),
        wire("payments.openPage", "page.language", opaque(PAGE_LANGUAGE_RATIONALE)),
        wire(
            "payments.openPage",
            "page.return_url",
            page(paymentsapi::MAX_RETURN_URL_BYTES),
        ),
        wire(
            "payments.openPage",
            "page.title",
            page(paymentsapi::MAX_PAGE_TITLE_BYTES),
        ),
        wire("payments.openPage", "page.user_id", opaque(PAGE_PERSON_RATIONALE)),
        wire("payments.pageByKey", "caller", opaque(PAGE_LOOKUP_RATIONALE)),
        wire("payments.pageByKey", "key", opaque(PAGE_LOOKUP_RATIONALE)),
        wire("payments.payout", "payout_id", opaque(PAYOUT_ID_RATIONALE)),
        wire("payments.payoutLines", "payout_id", opaque(PAYOUT_ID_RATIONALE)),
        wire("payments.pretend", "handed.currency", opaque(HANDED_CURRENCY_RATIONALE)),
        wire("payments.pretend", "handed.kind", opaque(HANDED_KIND_RATIONALE)),
        wire("payments.pretend", "handed.payment_ref", handed_ref.clone()),
        wire("payments.pretend", "handed.refund_ref", handed_ref),
        wire("payments.refundCharge", "caller", opaque(CHARGE_LOOKUP_RATIONALE)),
        wire("payments.refundCharge", "key", opaque(CHARGE_LOOKUP_RATIONALE)),
        wire(
            "payments.refundCharge",
            "refund_key",
            InputPolicy::Validated {
                cap: paymentsapi::MAX_REFUND_KEY_BYTES,
                basis: REFUND_KEY_BASIS,
            },
        ),
        external("payments.removeMethod", "method_id", opaque(METHOD_ID_RATIONALE)),
        row(
            "payments.savedMethod",
            "method_id",
            Exposure::Wire,
            opaque(METHOD_ID_RATIONALE),
        ),
        external("payments.saving", "saving_id", opaque(SAVING_ID_RATIONALE)),
        external("payments.savingConsent", "language", opaque(LANGUAGE_RATIONALE)),
        wire("payments.schedule", "caller", opaque(SCHEDULE_LOOKUP_RATIONALE)),
        wire("payments.schedule", "reference", opaque(SCHEDULE_LOOKUP_RATIONALE)),
        wire(
            "payments.setScheduleInterval",
            "caller",
            opaque(SCHEDULE_LOOKUP_RATIONALE),
        ),
        wire(
            "payments.setScheduleInterval",
            "every.unit",
            opaque(SCHEDULE_WORD_RATIONALE),
        ),
        wire(
            "payments.setScheduleInterval",
            "reference",
            opaque(SCHEDULE_LOOKUP_RATIONALE),
        ),
        wire(
            "payments.setScheduleMethod",
            "caller",
            opaque(SCHEDULE_LOOKUP_RATIONALE),
        ),
        wire(
            "payments.setScheduleMethod",
            "method_id",
            opaque(SCHEDULE_PERSON_RATIONALE),
        ),
        wire(
            "payments.setScheduleMethod",
            "reference",
            opaque(SCHEDULE_LOOKUP_RATIONALE),
        ),
        wire("payments.setScheduleState", "caller", opaque(SCHEDULE_LOOKUP_RATIONALE)),
        wire(
            "payments.setScheduleState",
            "reference",
            opaque(SCHEDULE_LOOKUP_RATIONALE),
        ),
        wire("payments.setScheduleState", "state", opaque(SCHEDULE_WORD_RATIONALE)),
        external(
            "payments.startSaving",
            "consent_version",
            opaque(CONSENT_VERSION_RATIONALE),
        ),
        external("payments.startSaving", "language", opaque(LANGUAGE_RATIONALE)),
        external("payments.startSaving", "return_url", return_url),
        wire(
            "payments.startSchedule",
            "schedule.caller",
            schedule(paymentsapi::MAX_CALLER_BYTES),
        ),
        wire(
            "payments.startSchedule",
            "schedule.every.unit",
            opaque(SCHEDULE_WORD_RATIONALE),
        ),
        wire(
            "payments.startSchedule",
            "schedule.first_day",
            opaque(SCHEDULE_DAY_RATIONALE),
        ),
        wire(
            "payments.startSchedule",
            "schedule.method_id",
            opaque(SCHEDULE_PERSON_RATIONALE),
        ),
        wire(
            "payments.startSchedule",
            "schedule.reference",
            schedule(paymentsapi::MAX_REFERENCE_BYTES),
        ),
        wire(
            "payments.startSchedule",
            "schedule.user_id",
            opaque(SCHEDULE_PERSON_RATIONALE),
        ),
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
                        name: "payments page caller",
                        cap: paymentsapi::MAX_CALLER_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.openPage", "page.caller")],
                        probe: Arc::new(payments::conformance::conformance_page_caller_rejected),
                    },
                    CapCase {
                        name: "payments page key",
                        cap: paymentsapi::MAX_CHARGE_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.openPage", "page.key")],
                        probe: Arc::new(payments::conformance::conformance_page_key_rejected),
                    },
                    CapCase {
                        name: "payments page title",
                        cap: paymentsapi::MAX_PAGE_TITLE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.openPage", "page.title")],
                        probe: Arc::new(payments::conformance::conformance_page_title_rejected),
                    },
                    CapCase {
                        name: "payments page email",
                        cap: paymentsapi::MAX_PAGE_EMAIL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.openPage", "page.email")],
                        probe: Arc::new(payments::conformance::conformance_page_email_rejected),
                    },
                    CapCase {
                        name: "payments page return url",
                        cap: paymentsapi::MAX_RETURN_URL_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.openPage", "page.return_url")],
                        probe: Arc::new(payments::conformance::conformance_page_return_url_rejected),
                    },
                    CapCase {
                        name: "payments refund key",
                        cap: paymentsapi::MAX_REFUND_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.refundCharge", "refund_key")],
                        probe: Arc::new(payments::conformance::conformance_refund_key_rejected),
                    },
                    CapCase {
                        name: "payments handed payment",
                        cap: paymentsapi::MAX_HANDED_REF_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.pretend", "handed.payment_ref")],
                        probe: Arc::new(payments::conformance::conformance_handed_payment_rejected),
                    },
                    CapCase {
                        name: "payments handed refund",
                        cap: paymentsapi::MAX_HANDED_REF_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.pretend", "handed.refund_ref")],
                        probe: Arc::new(payments::conformance::conformance_handed_refund_rejected),
                    },
                    CapCase {
                        name: "payments schedule caller",
                        cap: paymentsapi::MAX_CALLER_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.startSchedule", "schedule.caller")],
                        probe: Arc::new(payments::conformance::conformance_schedule_caller_rejected),
                    },
                    CapCase {
                        name: "payments schedule reference",
                        cap: paymentsapi::MAX_REFERENCE_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("payments.startSchedule", "schedule.reference")],
                        probe: Arc::new(payments::conformance::conformance_schedule_reference_rejected),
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
