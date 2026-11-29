//! `authzrpc` — the authz domain's GENERATED transport glue: the edge-dependent half of the
//! `#[rpc]` codegen, expanded from `authzapi`'s three metadata-callback macros through
//! [`rpc_macro::generate_glue`]. Each `<snake>_rpc` module carries the `Client`,
//! `register_server` and `provide_remote`.
//!
//! Rule 5: reached ONLY by the `authz` module itself, `remote` and `cmd/*` binaries, never
//! by a domain consumer, which imports `authzapi` to name a trait.

// The glue's signatures re-resolve at THIS invocation site, so `authzapi`'s domain types and
// the error type must be in scope exactly as they are there.
use authzapi::*;
use opsapi::Error;

authzapi::authz_authz_catalog_meta!(rpc_macro::generate_glue);
authzapi::authz_authz_write_meta!(rpc_macro::generate_glue);
authzapi::authz_authz_query_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `authz` lives in a PEER process,
/// consumed by [`remote::Stub`]: each provides its trait's edge-backed `Client` under the
/// trait's canonical registry key, so a consumer's `require` resolves the same in both
/// topologies. Wire-only, so no route bindings.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| {
            authz_catalog_rpc::provide_remote(ctx.registry(), caller);
        }),
        Box::new(|ctx, caller| {
            authz_write_rpc::provide_remote(ctx.registry(), caller);
        }),
        Box::new(|ctx, caller| {
            authz_query_rpc::provide_remote(ctx.registry(), caller);
        }),
    ]
}

#[cfg(test)]
mod tests;
