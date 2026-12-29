//! `shippingrpc` — the shipping domain's generated transport glue, expanded from `shippingapi`'s
//! metadata-callback macros. Reached only by the `shipping` module and `cmd/*`.

use opsapi::{Error, Identity};
use shippingapi::*;

shippingapi::shipping_shipments_meta!(rpc_macro::generate_glue);
shippingapi::shipping_delivery_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `shipping` lives in a PEER process,
/// consumed by [`remote::Stub`]: `Shipments` and `Delivery` are the capabilities a shipping consumer
/// requires, each provided under its trait's canonical registry key. No route bindings: the gateway learns those of
/// `Delivery` from `shipping` itself.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| shipments_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| delivery_rpc::provide_remote(ctx.registry(), caller)),
    ]
}
