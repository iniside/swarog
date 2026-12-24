//! `companiesrpc` — the companies domain's generated transport glue, expanded from `companiesapi`'s
//! metadata-callback macros. Reached only by the `companies` module and `cmd/*`.

use companiesapi::*;
use opsapi::{Error, Identity};

companiesapi::companies_buyer_meta!(rpc_macro::generate_glue);
companiesapi::companies_company_directory_meta!(rpc_macro::generate_glue);

/// The client-registration closures for a process where `companies` lives in a PEER process, consumed by
/// [`remote::Stub`]: `CompanyDirectory`, under its trait's canonical registry key.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![Box::new(|ctx, caller| {
        company_directory_rpc::provide_remote(ctx.registry(), caller)
    })]
}
