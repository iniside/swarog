//! `accountsrpc` — the accounts domain's GENERATED transport glue (port of Go's
//! `api/accounts/accountsrpc` + `accountsauthrpc`): the edge-dependent half of the
//! `#[rpc]` codegen, split out of the pure `accountsapi` contract.
//!
//! Each `<snake>_rpc` module below is expanded from `accountsapi`'s
//! metadata-callback macro through [`rpc_macro::generate_glue`] and contains the
//! `Client` (the split-topology edge client implementing the source trait over an
//! [`opsapi::Caller`]), `register_server` (installs one `edge::IdentityHandler`
//! adapter per method), and `provide_remote` (provides the `Client` under the
//! capability's canonical registry key). It also `pub use`s the api crate's pure
//! module.
//!
//! Rule 5: this crate is reached ONLY by the `accounts` module itself (a module
//! importing its OWN glue is sanctioned), `remote`, and `cmd/*` binaries — never by
//! a domain consumer (the gateway's verifier imports `accountsapi` to name
//! `dyn TokenState`, rule 4).

// The glue's method signatures re-resolve at THIS invocation site (the metadata
// travels as tokens), so the api crate's domain types + the identity/error types
// must be in scope here exactly as they are in `accountsapi`'s lib.rs.
use accountsapi::*;
use opsapi::{Error, Identity};

accountsapi::accounts_token_state_meta!(rpc_macro::generate_glue);
accountsapi::accounts_auth_meta!(rpc_macro::generate_glue);
accountsapi::accounts_directory_meta!(rpc_macro::generate_glue);
accountsapi::accounts_client_directory_meta!(rpc_macro::generate_glue);
accountsapi::accounts_token_verifier_meta!(rpc_macro::generate_glue);
accountsapi::accounts_service_tokens_meta!(rpc_macro::generate_glue);
accountsapi::accounts_report_tokens_meta!(rpc_macro::generate_glue);
accountsapi::accounts_agent_accounts_meta!(rpc_macro::generate_glue);
accountsapi::accounts_agents_meta!(rpc_macro::generate_glue);
accountsapi::accounts_profile_meta!(rpc_macro::generate_glue);
accountsapi::accounts_customer_profile_meta!(rpc_macro::generate_glue);
accountsapi::accounts_contacts_meta!(rpc_macro::generate_glue);

/// The accounts provider's client-registration closures for a process where the
/// provider lives in a PEER process (accounts-svc). Consumed by [`remote::Stub`]:
/// the composition root (`cmd/*`) passes `accountsrpc::remote_factories()` into
/// `Stub::new`.
///
///   - `accounts.token_state` — the [`TokenState`] client, the capability a gateway's
///     access-token verifier pulls its keys and revocations through,
///   - `accounts.auth` — the [`Auth`] client, PLUS the auth ops'
///     `route_bindings()` into the gateway slots (no `LOCAL_SLOT` — no in-process
///     invoker exists, so the front dispatches every `Auth` op remotely),
///   - `accounts.directory` — the [`Directory`] client, the wire-only user lookup a
///     social consumer resolves; it contributes no route bindings (no `#[http]` method),
///   - `accounts.client_directory` — the [`ClientDirectory`] client, the wire-only OIDC
///     client lookup authz checks a client principal through; no route bindings either,
///   - `accounts.token_verifier` — the [`TokenVerifier`] client, the wire-only access-token
///     check a resource server's module verifies its callers through; no route bindings either,
///   - `accounts.service_tokens` — the [`ServiceTokens`] client, the wire-only service-token mint
///     a module calling a resource server as a confidential client uses; no route bindings either,
///   - `accounts.report_tokens` — the [`ReportTokens`] client, the wire-only check of a token that
///     reports build statuses; no route bindings either,
///   - `accounts.agent_accounts` — the [`AgentAccounts`] client, PLUS its ops' `route_bindings()`
///     into the gateway slots, as for `accounts.auth`,
///   - `accounts.customer_profile` — the [`CustomerProfile`] client, PLUS its ops' `route_bindings()`
///     into the gateway slots, as for `accounts.auth`,
///   - `accounts.agents` — the [`Agents`] client, the wire-only agent-to-parent lookup a resource
///     module reads the relation through; no route bindings either,
///   - `accounts.contacts` — the [`Contacts`] client, the wire-only read of where a mail to a user may
///     go; no route bindings either.
pub fn remote_factories() -> Vec<remote::RemoteFactory> {
    vec![
        Box::new(|ctx, caller| token_state_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| directory_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| client_directory_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| agents_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| token_verifier_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| service_tokens_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| report_tokens_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| contacts_rpc::provide_remote(ctx.registry(), caller)),
        Box::new(|ctx, caller| {
            auth_rpc::provide_remote(ctx.registry(), caller);
            for rb in auth_rpc::route_bindings() {
                ctx.contribute(opsapi::SLOT, rb.operation);
                ctx.contribute(opsapi::BINDING_SLOT, rb.binding);
            }
        }),
        Box::new(|ctx, caller| {
            agent_accounts_rpc::provide_remote(ctx.registry(), caller);
            for rb in agent_accounts_rpc::route_bindings() {
                ctx.contribute(opsapi::SLOT, rb.operation);
                ctx.contribute(opsapi::BINDING_SLOT, rb.binding);
            }
        }),
        Box::new(|ctx, caller| {
            profile_rpc::provide_remote(ctx.registry(), caller);
            for rb in profile_rpc::route_bindings() {
                ctx.contribute(opsapi::SLOT, rb.operation);
                ctx.contribute(opsapi::BINDING_SLOT, rb.binding);
            }
        }),
        Box::new(|ctx, caller| {
            customer_profile_rpc::provide_remote(ctx.registry(), caller);
            for rb in customer_profile_rpc::route_bindings() {
                ctx.contribute(opsapi::SLOT, rb.operation);
                ctx.contribute(opsapi::BINDING_SLOT, rb.binding);
            }
        }),
    ]
}

/// The accounts provider's CAPABILITY-ONLY client-registration closures for a
/// data-driven front door (the D2 routing-as-data path). Dials the peer over the edge
/// EXACTLY as [`remote_factories`] does (same registry key, same generated `Client`),
/// but provides ONLY the capability the gateway resolves as a SYNC dep —
/// `accounts.token_state`, the [`TokenState`] client its bearer verifier `require`s — and
/// contributes NO `#[http]` route bindings.
///
/// Why a distinct entry point: a D2 gateway rebuilds its route table from each svc's
/// runtime `describe()`, so a factory that ALSO re-contributed the auth ops' static
/// routes to [`opsapi::SLOT`]/[`opsapi::BINDING_SLOT`] would collide with that describe
/// pass (`RouteTable::build` bails on a duplicate provider/method). The `Auth` ops
/// are therefore NEITHER provided as a `dyn Auth` client
/// NOR route-contributed here — the D2 front routes them over the edge from the describe
/// manifest, never via a typed capability `require`. Non-describe consumers keep using
/// [`remote_factories`] (provide + routes); this is ADDITIVE, not a replacement. (As of D2
/// `cmd/gateway-svc` is a describe consumer and calls THIS entry point.)
pub fn provide_factories() -> Vec<remote::RemoteFactory> {
    vec![Box::new(|ctx, caller| {
        token_state_rpc::provide_remote(ctx.registry(), caller)
    })]
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod client_directory_tests;

#[cfg(test)]
mod token_verifier_tests;

#[cfg(test)]
mod service_tokens_tests;

#[cfg(test)]
mod report_tokens_tests;

#[cfg(test)]
mod contacts_tests;

#[cfg(test)]
mod agent_accounts_tests;

#[cfg(test)]
mod agents_tests;
