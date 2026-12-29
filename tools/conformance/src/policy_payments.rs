//! The payments entry (split from `policy.rs`, which only takes it).

use super::na;
use crate::model::{Convention, Entry, EnvCase, Fixture, Stance};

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
                na("the one operation, payments.providerStatus, takes no input"),
            ),
            (
                Convention::InfraOutage503,
                na("payments asks no other module, and its one operation reads nothing"),
            ),
            (Convention::ArgonParity, na("payments performs no password hashing")),
        ],
    }
}
