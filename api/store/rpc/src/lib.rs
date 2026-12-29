//! `storerpc` — the store domain's generated transport glue, expanded from `storeapi`'s
//! metadata-callback macros. Reached only by the `store` module and `cmd/*`.

use opsapi::{Error, Identity};
use storeapi::*;

storeapi::store_storefront_meta!(rpc_macro::generate_glue);
storeapi::store_catalog_feed_meta!(rpc_macro::generate_glue);
storeapi::store_price_lists_meta!(rpc_macro::generate_glue);
storeapi::store_orders_meta!(rpc_macro::generate_glue);
storeapi::store_fulfillment_meta!(rpc_macro::generate_glue);
storeapi::store_partial_refunds_meta!(rpc_macro::generate_glue);
storeapi::store_order_problems_meta!(rpc_macro::generate_glue);
storeapi::store_recurring_orders_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `store` lives in a PEER process,
/// consumed by [`remote::Stub`]: `Storefront`, `CatalogFeed`, `PriceLists`, `Orders`,
/// `Fulfillment`, `PartialRefunds`, `OrderProblems` and `RecurringOrders` are the capabilities a store consumer requires, each provided under its trait's canonical
/// registry key. No route bindings: the gateway learns those of `Storefront` from `store` itself.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| storefront_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| catalog_feed_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| price_lists_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| orders_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| fulfillment_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| partial_refunds_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| order_problems_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| recurring_orders_rpc::provide_remote(ctx.registry(), caller)),
    ]
}

#[cfg(test)]
mod order_problems_tests;
#[cfg(test)]
mod price_lists_tests;
#[cfg(test)]
mod recurring_tests;
#[cfg(test)]
mod tests;
