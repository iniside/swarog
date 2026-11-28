//! Minimal factual probes consumed by `tools/conformance`.
//!
//! Each probe drives `charactersapi::Player::create` itself against a pool that cannot
//! connect, every other input valid: within the caps the op opens its transaction on that
//! pool and answers `Internal`, so `Invalid` can only come from the cap under test. A probe
//! on the `*_within_cap` helper would stay green with `create`'s call to it deleted.

use std::sync::{Arc, OnceLock};

use charactersapi::Player as _;
use opsapi::Identity;
use sqlx::PgPool;

use crate::{Service, Store};

#[doc(hidden)]
pub fn conformance_name_rejected(len: usize) -> bool {
    create_rejected("a".repeat(len), "novice".to_string())
}

#[doc(hidden)]
pub fn conformance_class_rejected(len: usize) -> bool {
    create_rejected("Cap".to_string(), "a".repeat(len))
}

/// Drives `create` on a service over [`dead_pool`]; true iff it answers `Invalid`. The
/// service is built inside the runtime context and dropped with the op's future.
fn create_rejected(name: String, class: String) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        Service {
            store: Store { pool: dead_pool() },
            bus: Arc::new(bus::Bus::new()),
            config: OnceLock::new(),
        }
    };
    let outcome = rt.block_on(svc.create(Identity::player("conformance-player"), name, class));
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid)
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
