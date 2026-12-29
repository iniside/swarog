//! `giftcardsrpc` — the gift cards domain's generated transport glue, expanded from `giftcardsapi`'s metadata-callback
//! macros. Reached only by the `giftcards` module and `cmd/*`.

use giftcardsapi::*;
use opsapi::{Error, Identity};

giftcardsapi::giftcards_cards_meta!(rpc_macro::generate_glue);
giftcardsapi::giftcards_holds_meta!(rpc_macro::generate_glue);
giftcardsapi::giftcards_sales_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `giftcards` lives in a PEER process, consumed by
/// [`remote::Stub`]: every trait of the contract, under its canonical registry key.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| cards_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| holds_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| sales_rpc::provide_remote(ctx.registry(), caller)),
    ]
}
