//! argon2id password hashing for the admin GameOps identity — copied from
//! `modules/accounts/src/password.rs` (the pattern source; tables and identity
//! domains stay separate, so the code is duplicated rather than shared through a
//! contract crate). The encoded form is the PHC string
//! `$argon2id$v=19$m=65536,t=1,p=4$<b64salt>$<b64key>`.
//!
//! Both fns are `pub`: `tools/adminctl` (the operator CLI that mints admin users)
//! calls them so the installer and the login path can never drift on parameters.
//!
//! It also owns the credential byte caps the login path enforces before any argon2
//! work and the injectable `PasswordVerifier` seam, so the hashing cost and the
//! inputs that feed it stay in one file.

use std::sync::LazyLock;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher as _, PasswordVerifier as _, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};

/// OWASP-ish defaults (accounts parity): m=64 MiB, t=1, p=4, 32-byte key.
const ARGON_MEMORY_KIB: u32 = 64 * 1024;
const ARGON_TIME: u32 = 1;
const ARGON_THREADS: u32 = 4;
const ARGON_KEY_LEN: usize = 32;

fn hasher() -> Argon2<'static> {
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(ARGON_MEMORY_KIB, ARGON_TIME, ARGON_THREADS, Some(ARGON_KEY_LEN))
            .expect("static argon2 params are valid"),
    )
}

/// Hashes `pw` with a fresh 16-byte salt into the PHC string above.
pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = hasher()
        .hash_password(pw.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("argon2 hash failed: {e}"))?;
    Ok(hash.to_string())
}

/// Verifies `pw` against an encoded PHC string, reading the params (m/t/p, salt,
/// key length) from the string itself — hashes minted with other cost settings
/// still verify. Any malformed/garbage input is simply `false`. Constant-time
/// compare is inside the `argon2` crate's `verify_password`.
pub fn verify_password(encoded: &str, pw: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(encoded) else {
        return false;
    };
    Argon2::default().verify_password(pw.as_bytes(), &parsed).is_ok()
}

/// Test-only: exposes this module's argon2 cost parameters (memory KiB, time,
/// parallelism, output key length) so `cmd/server`'s cross-module parity test can
/// assert accounts' and admin's security-cost twins never drift silently.
pub(crate) fn argon2_params() -> (u32, u32, u32, usize) {
    (ARGON_MEMORY_KIB, ARGON_TIME, ARGON_THREADS, ARGON_KEY_LEN)
}

/// Test-only: exposes this module's argon2 cost parameters so `cmd/server`'s
/// cross-module parity test can assert accounts' and admin's security-cost twins
/// never drift silently.
pub fn argon2_params_for_parity_test() -> (u32, u32, u32, usize) {
    argon2_params()
}

/// Byte caps on the login form inputs, enforced BEFORE any argon2 work (the hash's
/// cost scales with input length — an unauthenticated caller must not choose it).
pub(crate) const MAX_USERNAME_BYTES: usize = controlplane::MAX_OPERATOR_BYTES;
const MAX_PASSWORD_BYTES: usize = 1024;

/// The SHARED cap checks — the login handler and factual conformance probes
/// call these same pure fns, so the probe
/// proves what the handler actually enforces, never a const compared to itself.
/// Byte counts (`str::len()`), not characters. Username emptiness is checked
/// separately by the handler (a different rejection, not a cap).
pub(crate) fn username_within_cap(username: &str) -> bool {
    username.len() <= MAX_USERNAME_BYTES
}

pub(crate) fn password_within_cap(password: &str) -> bool {
    password.len() <= MAX_PASSWORD_BYTES
}

pub(crate) trait PasswordVerifier: Send + Sync {
    fn verify(&self, encoded: &str, password: &str) -> bool;
}

pub(crate) struct ArgonVerifier;

impl PasswordVerifier for ArgonVerifier {
    fn verify(&self, encoded: &str, password: &str) -> bool {
        verify_password(encoded, password)
    }
}

/// A PHC hash verified against for UNKNOWN usernames, so an unknown user costs the
/// same argon2 work as a wrong password (no timing oracle). Never matches: the
/// submitted password is compared against the hash of a fixed internal string.
pub(crate) static DUMMY_HASH: LazyLock<String> =
    LazyLock::new(|| hash_password("admin-timing-equalizer").expect("static argon2 hash"));
