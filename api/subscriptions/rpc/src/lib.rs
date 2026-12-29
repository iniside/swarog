//! `subscriptionsrpc` — the subscriptions domain's generated transport glue, expanded from `subscriptionsapi`'s
//! metadata-callback macros. Reached only by the `subscriptions` module and `cmd/*`.

use opsapi::{Error, Identity};
use subscriptionsapi::*;

subscriptionsapi::subscriptions_offers_meta!(rpc_macro::generate_glue);
subscriptionsapi::subscriptions_subscribing_meta!(rpc_macro::generate_glue);
subscriptionsapi::subscriptions_keeping_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `subscriptions` lives in a PEER process, consumed by
/// [`remote::Stub`]: `Offers`, `Subscribing` and `Keeping`, each under its trait's canonical registry key.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| offers_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| subscribing_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| keeping_rpc::provide_remote(ctx.registry(), caller)),
    ]
}
