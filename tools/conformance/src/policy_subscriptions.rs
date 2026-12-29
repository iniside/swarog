//! The subscriptions entry and its rows of the input policy (split from `policy.rs`, which only takes them).

use std::sync::Arc;

use super::na;
use crate::input_inventory::{Exposure, InputKey};
use crate::model::{CapCase, Convention, Entry, Fixture, InputPolicy, OutageCase, OutageClass, Stance};

const ASKED_PRODUCTS_RATIONALE: &str = "at most subscriptionsapi::MAX_ASKED_PRODUCTS per call: subscriptions refuses a longer list as Invalid before any statement; an id is only a bound parameter compared with the stored offers, one without an offer is left out, and what store is asked about and the answer names are the stored ids, never the caller's";

/// The input policy of `subscriptions.listOffers`.
pub(crate) fn input_policies() -> Vec<(InputKey, InputPolicy)> {
    let key = InputKey {
        wire_method: "subscriptions.listOffers".to_owned(),
        wire_field_name: "product_ids".to_owned(),
        exposure: Exposure::External,
    };
    let policy = InputPolicy::Opaque {
        rationale: ASKED_PRODUCTS_RATIONALE,
    };
    vec![(key, policy)]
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
                na("subscriptions reads no environment variable"),
            ),
            (
                Convention::InputByteCaps,
                Stance::Applies(Fixture::InputByteCaps(vec![CapCase {
                    name: "cp.invoke subscriptions input value",
                    cap: subscriptions::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                    exact: false,
                    writer: Some("subscriptions"),
                    credential: None,
                    proves: &[],
                    probe: Arc::new(subscriptions::conformance::conformance_cp_invoke_input_rejected),
                }])),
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
