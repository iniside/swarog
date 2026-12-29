//! The subscriptions entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, EnvCase, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const ASKED_PRODUCTS_RATIONALE: &str = "at most subscriptionsapi::MAX_ASKED_PRODUCTS per call: subscriptions refuses a longer list as Invalid before any statement; an id is only a bound parameter compared with the stored offers, one without an offer is left out, and what store is asked about and the answer names are the stored ids, never the caller's";

const LANGUAGE_RATIONALE: &str = "a closed vocabulary: subscriptions::consent::current admits only pl and en and the op answers Invalid for anything else before any statement and any other call";

const CONSENT_VERSION_RATIONALE: &str = "compared with the one version subscriptions::consent holds: the op answers Conflict for anything else unless the key names a start that is kept, and only that constant is ever stored";

const PRODUCT_RATIONALE: &str = "a bound parameter compared with the stored offers: an id without an offer that is switched on is answered as not offered before anybody else is asked, so only the id of an offer is ever stored";

const DELIVERY_RATIONALE: &str = "subscriptions::starting::can_be_a_delivery admits only 1..=storeapi::MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens and the op answers anything else as no such delivery method before store is asked; stored only after store told a price for it";

const PRICED_DELIVERY_RATIONALE: &str = "subscriptions::starting::can_be_a_delivery admits only 1..=storeapi::MAX_DELIVERY_KEY_BYTES lowercase letters, digits and hyphens and the op answers anything else as no such delivery method before store is asked; it is only asked a price for and never stored";

const ADDRESS_RATIONALE: &str = "compared with the ids of the caller's address book as shipping answers it: anything else is refused as no such address, so only an id shipping holds is ever stored";

const METHOD_RATIONALE: &str = "a lookup at payments, which knows a method only by its uuid: the op goes on only when a kept method of the caller has this id, so only an id payments holds is ever stored";

const CURRENCY_RATIONALE: &str = "only compared with the currency of the price store told: another one is answered as a changed price, and what is stored is the word of store";

const ID_RATIONALE: &str = "a bound parameter compared with the ids of the caller's own subscriptions: anything else is answered as no such subscription, and it is never stored";

const NEXT_DAY_RATIONALE: &str = "exactly ten bytes of digits and hyphens: subscriptions::keeping::check_change answers anything else as Invalid before any statement, and the database reads it as a date, so only a date is ever stored";

const KEY_BASIS: &str = "subscriptions::starting::check_key caps it as the first check of Service::start after the caller's identity, before the database is asked, and admits only ASCII without spaces. The \"subscriptions start key\" CapCase drives Subscribing::start_subscription ITSELF, so at the cap it answers as not open and over it Invalid";

/// The input policy of the subscriptions operations that take text.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let row = |method: &str, field: &str, policy| {
        let key = InputKey {
            wire_method: method.to_owned(),
            wire_field_name: field.to_owned(),
            exposure: Exposure::External,
        };
        (key, policy)
    };
    let opaque = |rationale| InputPolicy::Opaque { rationale };
    let start = |field: &str, rationale| {
        let field = format!("subscription.{field}");
        row("subscriptions.startSubscription", &field, opaque(rationale))
    };
    let key = InputPolicy::Validated {
        cap: subscriptionsapi::MAX_START_KEY_BYTES,
        basis: KEY_BASIS,
    };
    let change = |field: &str, rationale| {
        let field = format!("change.{field}");
        row("subscriptions.changeSubscription", &field, opaque(rationale))
    };
    let id_of = |method: &str| row(method, "subscription_id", opaque(ID_RATIONALE));
    vec![
        id_of("subscriptions.changeSubscription"),
        change("delivery_method", DELIVERY_RATIONALE),
        change("address_id", ADDRESS_RATIONALE),
        change("method_id", METHOD_RATIONALE),
        change("next_day", NEXT_DAY_RATIONALE),
        id_of("subscriptions.keptPrice"),
        row(
            "subscriptions.keptPrice",
            "delivery_method",
            opaque(PRICED_DELIVERY_RATIONALE),
        ),
        id_of("subscriptions.skipDelivery"),
        id_of("subscriptions.pauseSubscription"),
        id_of("subscriptions.resumeSubscription"),
        id_of("subscriptions.endSubscription"),
        row(
            "subscriptions.listOffers",
            "product_ids",
            opaque(ASKED_PRODUCTS_RATIONALE),
        ),
        row("subscriptions.startConsent", "language", opaque(LANGUAGE_RATIONALE)),
        row("subscriptions.deliveryPrice", "product_id", opaque(PRODUCT_RATIONALE)),
        row(
            "subscriptions.deliveryPrice",
            "delivery_method",
            opaque(DELIVERY_RATIONALE),
        ),
        row("subscriptions.startSubscription", "idempotency_key", key),
        start("product_id", PRODUCT_RATIONALE),
        start("delivery_method", DELIVERY_RATIONALE),
        start("address_id", ADDRESS_RATIONALE),
        start("method_id", METHOD_RATIONALE),
        start("currency", CURRENCY_RATIONALE),
        start("consent_version", CONSENT_VERSION_RATIONALE),
        start("language", LANGUAGE_RATIONALE),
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
        module: "subscriptions",
        stances: vec![
            (
                Convention::EnvValidation,
                Stance::Applies(Fixture::EnvValidation(vec![
                    EnvCase {
                        var: "SUBSCRIPTIONS_SHOP_BASE_URL",
                        bad_value: "shop.example/kovan/",
                        expect: "invalid SUBSCRIPTIONS_SHOP_BASE_URL: must be an absolute http or https URL",
                    },
                    EnvCase {
                        var: "SUBSCRIPTIONS_MAILS_PER_HOUR",
                        bad_value: "0",
                        expect: "invalid SUBSCRIPTIONS_MAILS_PER_HOUR",
                    },
                ])),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![
                    CapCase {
                        name: "cp.invoke subscriptions input value",
                        cap: subscriptions::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                        exact: false,
                        writer: Some("subscriptions"),
                        credential: None,
                        proves: &[],
                        probe: Arc::new(subscriptions::conformance::conformance_cp_invoke_input_rejected),
                    },
                    CapCase {
                        name: "subscriptions start key",
                        cap: subscriptionsapi::MAX_START_KEY_BYTES,
                        exact: false,
                        writer: None,
                        credential: None,
                        proves: &[("subscriptions.startSubscription", "idempotency_key")],
                        probe: Arc::new(subscriptions::conformance::conformance_start_key_rejected),
                    },
                ])),
            ),
            (
                Convention::InfraOutage503,
                Stance::Applies(Fixture::InfraOutage503(vec![OutageCase {
                    name: "subscriptions provider question over a Providers capability that answers Unavailable",
                    probe: Arc::new(|| {
                        Box::pin(async { outage(subscriptions::conformance::conformance_payments_outage().await) })
                    }),
                }])),
            ),
            (
                Convention::ArgonParity,
                na("subscriptions performs no password hashing"),
            ),
        ],
    }
}
