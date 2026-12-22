//! Contributes the accounts user operations to the gateway slots (port of Go's
//! `modules/accounts/ops.go`). Route, HTTP↔wire binding and in-process invoker are
//! all GENERATED from `accountsapi::Auth` and `accountsapi::AgentAccounts` + their `#[http]` bindings, so the gateway's
//! LocalBackend and RemoteBackend consume the SAME wire envelopes.
//!
//! EVERY op is contributed UNCONDITIONALLY — the monolith slot set and the
//! split route set stay structurally equal by construction. The registration/provider
//! gating lives at the IMPL, the single authority every exposure path traverses:
//! `register` answers NotFound (→ 404) when `ACCOUNTS_OPEN_REGISTRATION` is off, and
//! `loginFederated` answers Unavailable (→ 503) for a known provider this deployment
//! did not configure.

use std::sync::Arc;

use lifecycle::Context;

use crate::Service;

pub(crate) fn register_user_ops(ctx: &Context, svc: Arc<Service>) {
    // Hand the service to the generated glue AS the pure capability trait.
    let agents: Arc<dyn accountsapi::AgentAccounts> = svc.clone();
    let profile: Arc<dyn accountsapi::Profile> = svc.clone();
    let customer: Arc<dyn accountsapi::CustomerProfile> = svc.clone();
    let auth: Arc<dyn accountsapi::Auth> = svc;
    let ops = accountsapi::auth_rpc::operations(auth)
        .into_iter()
        .chain(accountsapi::agent_accounts_rpc::operations(agents))
        .chain(accountsapi::profile_rpc::operations(profile))
        .chain(accountsapi::customer_profile_rpc::operations(customer));
    for op in ops {
        ctx.contribute(opsapi::SLOT, op.operation);
        ctx.contribute(opsapi::BINDING_SLOT, op.binding);
        ctx.contribute(opsapi::LOCAL_SLOT, op.local);
    }
}
