//! The payments entry (split from `policy.rs`, which only takes it).

use std::sync::Arc;

use super::na;
use crate::model::{CapCase, Convention, Entry, EnvCase, Fixture, Stance};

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
                Stance::Applies(Fixture::InputByteCaps(vec![CapCase {
                    name: "cp.invoke payments input value",
                    cap: payments::conformance::CP_INVOKE_INPUT_VALUE_BYTES,
                    exact: false,
                    writer: Some("payments"),
                    credential: None,
                    proves: &[],
                    probe: Arc::new(payments::conformance::conformance_cp_invoke_input_rejected),
                }])),
            ),
            (
                Convention::InfraOutage503,
                na("payments asks no other module, and its one operation reads its own tables"),
            ),
            (Convention::ArgonParity, na("payments performs no password hashing")),
        ],
    }
}
