//! `paymentsrpc` — the payments domain's generated transport glue, expanded from `paymentsapi`'s
//! metadata-callback macros. Reached only by the `payments` module and `cmd/*`.

use opsapi::Error;
use paymentsapi::*;

paymentsapi::payments_providers_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `payments` lives in a PEER process, consumed by
/// [`remote::Stub`]: `Providers`, under its trait's canonical registry key.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![Box::new(|ctx, caller| {
        providers_rpc::provide_remote(ctx.registry(), caller)
    })]
}
