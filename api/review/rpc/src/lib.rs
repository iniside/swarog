//! `reviewrpc` — the review domain's GENERATED transport glue, expanded from `reviewapi`'s
//! metadata-callback macro. `player_rpc` carries the `Client`, `register_server` and
//! `provide_remote`, and `pub use`s the api crate's pure module.
//!
//! Rule 5: reached ONLY by the `review` module itself and `cmd/*` binaries, never by a domain
//! consumer, which imports `reviewapi` to name the trait.

// The glue's signatures re-resolve at THIS invocation site, so `reviewapi`'s domain types and
// the identity/error types must be in scope exactly as they are there.
use opsapi::{Error, Identity};
use reviewapi::*;

reviewapi::review_player_meta!(rpc_macro::generate_glue);
