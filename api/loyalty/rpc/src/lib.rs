//! `loyaltyrpc` — the loyalty domain's generated transport glue, expanded from `loyaltyapi`'s metadata-callback macros.
//! Reached only by the `loyalty` module and `cmd/*`.

use loyaltyapi::*;
use opsapi::{Error, Identity};

loyaltyapi::loyalty_points_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `loyalty` lives in a PEER process, consumed by
/// [`remote::Stub`]: `Points`, under its trait's canonical registry key.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![Box::new(|ctx, caller| {
        points_rpc::provide_remote(ctx.registry(), caller)
    })]
}
