//! Minimal factual probes consumed by `tools/conformance`.
//!
//! Policy and expected outcomes live in the tool. The `ReportId` probe drives
//! `matchapi::Match::report` itself against a pool that cannot connect: an at-cap id passes
//! `validate_report_id` and reaches the replay lookup, which answers `Internal`, so `Invalid`
//! can only come from the cap. The participant probes call `validate_participant` directly:
//! `report` validates participants only AFTER that replay lookup, so a zero-I/O probe of the
//! op cannot reach their check.

use std::sync::{Arc, OnceLock};

use matchapi::Match as _;
use sqlx::PgPool;

use crate::Service;

#[doc(hidden)]
pub fn conformance_report_id_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        Service {
            pool: dead_pool(),
            bus: Arc::new(bus::Bus::new()),
            rating: OnceLock::new(),
        }
    };
    let outcome = rt.block_on(svc.report("a".repeat(len), "winner".to_string(), "loser".to_string()));
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid)
}

#[doc(hidden)]
pub fn conformance_winner_rejected(len: usize) -> bool {
    crate::validate_participant("Winner", &"a".repeat(len)).is_err()
}

#[doc(hidden)]
pub fn conformance_loser_rejected(len: usize) -> bool {
    crate::validate_participant("Loser", &"a".repeat(len)).is_err()
}

/// A pool pointed at a port nothing listens on, with the acquire wait bounded so a probe
/// that reaches the store fails fast instead of sitting out sqlx's 30-second default.
fn dead_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN")
}

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
