/// gateway-svc's HTTP port in the split fleet, as a string literal so it can sit inside
/// `concat!` (a `const &str` cannot, and a `u16` cannot be formatted in a const).
#[macro_export]
macro_rules! split_gateway_port {
    () => {
        "8082"
    };
}

/// gateway-svc's origin in the split fleet, the split's front door: every split URI a client
/// is redirected to is built on it with `concat!`.
#[macro_export]
macro_rules! split_gateway_origin {
    () => {
        concat!("http://127.0.0.1:", $crate::split_gateway_port!())
    };
}

mod fleet;
mod fleet_env;
mod fleet_shop;
mod layout;
mod lock;
mod process;
mod state;
mod wipe;

#[cfg(unix)]
mod guardian;

#[cfg(any(windows, unix))]
mod platform;
#[cfg(unix)]
mod protocol;
#[cfg(all(test, unix))]
mod protocol_tests;

pub use lock::{
    rollout_lock_path, rollout_lock_path_from, BorrowedChild, BorrowedLease, LeaseError, OwnedLease, RolloutLock,
    BORROWED_LEASE_ARG, ROLLOUT_LOCK_ENV, ROLLOUT_LOCK_VERSION,
};
pub use process::{
    observe_process_identity, OutputDestination, OwnedChild, ProcessError, ProcessGroupPolicy, ProcessIdentity,
    ShutdownOutcome, ShutdownPolicy, SpawnSpec, StartMarker,
};
pub use state::{
    validate_private_path, write_private_atomic, FailureRecord, FleetState, FleetStatus, ManagedProcess, ManagedStatus,
    StateCheckpointError, StateError, StateStore, MAX_STATE_BYTES, STATE_VERSION,
};

#[cfg(test)]
mod fleet_shop_tests;

#[cfg(test)]
mod fleet_tests;

#[cfg(test)]
mod layout_tests;

#[cfg(test)]
mod lock_tests;

#[cfg(test)]
mod state_tests;

#[cfg(test)]
mod wipe_tests;

#[cfg(unix)]
/// Dispatches the private guardian mode embedded in the current executable.
///
/// A binary that uses [`OwnedChild`] must call this before constructing a Tokio
/// runtime or parsing its own CLI, and immediately return the supplied exit code.
/// The guardian is therefore always the exact consumer binary; no sibling helper
/// executable or PATH lookup is part of the process-ownership contract. The
/// guardian implementation is per-OS (Linux: ptrace/pidfd/signalfd; macOS:
/// posix_spawn-suspended/kqueue) behind one dispatch and one wire protocol.
pub fn dispatch_guardian_from_current_exe() -> Option<std::process::ExitCode> {
    if std::env::args_os().nth(1).as_deref() != Some(guardian::DISPATCH_ARG.as_ref()) {
        return None;
    }
    let code = guardian::run();
    Some(std::process::ExitCode::from(u8::try_from(code).unwrap_or(1)))
}

#[cfg(not(unix))]
/// Returns `None` on platforms that do not use the embedded guardian.
pub fn dispatch_guardian_from_current_exe() -> Option<std::process::ExitCode> {
    None
}

#[cfg(all(test, windows))]
mod tests;

/// Serializes tests that `fork` a child (the macOS guardian containment tests)
/// against tests that hold an `flock` and assert reacquire-after-drop (the
/// concurrent-owner lock tests). A `fork` copies every open fd — including an
/// unrelated test's lock fd — into the child until it `exec`s (cloexec) it away;
/// if a reacquire lands in that window it wrongly observes the lock as held. The
/// two families never overlap while both take this guard.
#[cfg(test)]
pub(crate) fn fork_flock_serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}
pub use fleet::{
    build_environment, check_pg_session_floor, game_backend_fleet, game_backend_fleet_with_environment,
    game_backend_monolith, proof_lore_grpc_port, proof_oidc_port, read_pg_session_capacity, require_pg_session_floor,
    runtime_environment, EnvironmentSnapshot, FleetError, FleetFlavor, FleetInputs, FleetSpec, PgSessionCapacity,
    PoolBudget, ProofWebhooksTls, ServiceSpec, DB_PROCESS_DEDICATED_SESSIONS, DEFAULT_DATABASE_URL, HARNESS_RESERVE,
    LORE_ALLOCATOR, PG_SESSION_BUDGET, PG_SESSION_CAPACITY_SQL, PROOF_ACCOUNTS_ISSUER_MONOLITH,
    PROOF_ACCOUNTS_ISSUER_SPLIT, PROOF_GATEWAY_RATE_LIMIT_BURST, PROOF_GATEWAY_RATE_LIMIT_RPS, PROOF_GOOGLE_CLIENT_ID,
    PROOF_LOREHUB_BRIDGE_CLIENT_ID, PROOF_LOREHUB_BRIDGE_CLIENT_SECRET, PROOF_LOREHUB_BRIDGE_SWEEP_SECS,
    PROOF_LOREHUB_PUBLIC_CLIENT_ID, PROOF_LORE_AUDIENCE, PROOF_LORE_GRPC_URL, PROOF_LORE_LOGIN_AUDIENCE,
    PROOF_LORE_RESOURCE_TEMPLATE, PROOF_LORE_ROOT_DOMAINS, PROOF_MAIL_PROVIDER, PROOF_OIDC_CLIENT_ID,
    PROOF_OIDC_ISSUER, PROOF_OIDC_JWKS_URL, PROOF_STORE_SECRETS_KEK, REQUIRED_MAX_CONNECTIONS,
    SPLITPROOF_ASSERTION_POOL_MAX, SPLITPROOF_REPLICA_SESSIONS,
};
pub use fleet_env::{BUILD_ENV_ALLOWLIST, SERVICE_ENV_ALLOWLIST};
pub use fleet_shop::PROOF_SHOP_ORIGIN;
pub use layout::WorkspaceLayout;
pub use wipe::{wipe_database, wipe_database_blocking, wipe_schemas, WipeError};
