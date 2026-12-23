//! The wishes entry (split from `policy.rs`, which only takes it).

use super::na;
use crate::model::{Convention, Entry};

pub(crate) fn entry() -> Entry {
    Entry {
        module: "wishes",
        stances: vec![
            (Convention::EnvValidation, na("wishes reads no environment variable")),
            (Convention::InputByteCaps, na("wishes takes no string from a caller")),
            (Convention::InfraOutage503, na("wishes asks no other module")),
            (Convention::ArgonParity, na("wishes performs no password hashing")),
        ],
    }
}
