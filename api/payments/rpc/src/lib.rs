//! `paymentsrpc` — the payments domain's generated transport glue, expanded from `paymentsapi`'s
//! metadata-callback macros. Reached only by the `payments` module and `cmd/*`.

use opsapi::{Error, Identity};
use paymentsapi::*;

paymentsapi::payments_providers_meta!(rpc_macro::generate_glue);
paymentsapi::payments_methods_meta!(rpc_macro::generate_glue);
paymentsapi::payments_charges_meta!(rpc_macro::generate_glue);
paymentsapi::payments_pages_meta!(rpc_macro::generate_glue);
paymentsapi::payments_schedules_meta!(rpc_macro::generate_glue);
paymentsapi::payments_payouts_meta!(rpc_macro::generate_glue);
paymentsapi::payments_saved_methods_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `payments` lives in a PEER process, consumed by
/// [`remote::Stub`]: `Providers`, `Methods`, `Charges`, `Pages`, `Schedules`, `Payouts` and `SavedMethods`, each under its trait's canonical registry key.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| providers_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| methods_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| charges_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| pages_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| schedules_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| payouts_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| saved_methods_rpc::provide_remote(ctx.registry(), caller)),
    ]
}
