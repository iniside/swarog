//! `trackerrpc` — the tracker domain's GENERATED transport glue: the edge-dependent half
//! of the `#[rpc]` codegen, expanded from `trackerapi`'s metadata-callback macro. The
//! `user_rpc` module carries the `Client`, `register_server` and `provide_remote`, and
//! `pub use`s the api crate's pure module, so `trackerrpc::user_rpc::*` is a drop-in
//! superset.
//!
//! Rule 5: reached ONLY by the `tracker` module itself and `cmd/*` binaries — never by a
//! domain consumer, which imports `trackerapi` to name the trait.

// The glue's method signatures re-resolve at THIS invocation site (the metadata travels as
// tokens), so `trackerapi`'s domain types and the identity/error types must be in scope
// here exactly as they are there.
use trackerapi::*;
use opsapi::{Error, Identity};

trackerapi::tracker_user_meta!(rpc_macro::generate_glue);
