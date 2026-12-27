//! `lorehubrpc` — the lorehub domain's GENERATED transport glue: the edge-dependent half of the
//! `#[rpc]` codegen, expanded from `lorehubapi`'s metadata-callback macro through
//! [`rpc_macro::generate_glue`]. `revisions_rpc`, `merges_rpc`, `changes_rpc` and `user_rpc` carry the `Client`, `register_server`
//! and `provide_remote`.
//!
//! Rule 5: reached ONLY by the `lorehub` module itself, `remote` and `cmd/*` binaries, never by a
//! domain consumer, which imports `lorehubapi` to name the trait.

// The glue's signatures re-resolve at THIS invocation site, so `lorehubapi`'s domain types and the
// error type must be in scope exactly as they are there.
use lorehubapi::*;
use opsapi::{Error, Identity};

lorehubapi::lorehub_revisions_meta!(rpc_macro::generate_glue);
lorehubapi::lorehub_merges_meta!(rpc_macro::generate_glue);
lorehubapi::lorehub_changes_meta!(rpc_macro::generate_glue);
lorehubapi::lorehub_user_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `lorehub` lives in a PEER process,
/// consumed by [`remote::Stub`]: each provides its trait's edge-backed `Client` under the
/// trait's canonical registry key, so a consumer's `require` resolves the same in both
/// topologies. Wire-only, so no route bindings.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![Box::new(|ctx, caller| {
        revisions_rpc::provide_remote(ctx.registry(), caller.clone());
        merges_rpc::provide_remote(ctx.registry(), caller.clone());
        changes_rpc::provide_remote(ctx.registry(), caller);
    })]
}
