//! `provide_factories()` (D2 capability-without-routes) vs `remote_factories()` (the
//! bundled provide+routes path). Proves the D2 seam provides the `TokenState` capability
//! under its registry key while contributing ZERO `#[http]` route bindings — the
//! collision-avoidance the D2 route table (rebuilt from each svc's `describe()`) needs —
//! and that the EXISTING bundled path is unchanged (still provides `Auth` AND contributes
//! the auth routes), so no non-D2 consumer regresses.

use std::sync::Arc;

use accountsapi::{Auth, TokenState};
use lifecycle::Context;
use opsapi::{Caller, Error, RetryMode};

/// A `Caller` that must never be dialed: the factory closures only WRAP it into a
/// generated `Client` and `provide` that under the registry key (register is lazy — no
/// dial happens here), so an actual call would be a test bug, not a real path.
struct DeadCaller;

#[async_trait::async_trait]
impl Caller for DeadCaller {
    async fn call(
        &self,
        _method: &str,
        _identity: Option<&str>,
        _payload: &[u8],
        _retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        panic!("provide_factories test must not dial the peer");
    }
}

/// Applies every factory closure in `factories` to a fresh DB-less [`Context`] (the
/// closures only touch the registry + contrib slots) and returns it for assertion.
fn apply(factories: Vec<remote::RemoteFactory>) -> Context {
    let ctx = Context::new();
    let caller: Arc<dyn Caller> = Arc::new(DeadCaller);
    for f in factories {
        f(&ctx, caller.clone());
    }
    ctx
}

#[test]
fn provide_factories_provides_token_state_without_contributing_routes() {
    let ctx = apply(crate::provide_factories());

    // (1) The capability the gateway's verifier `require`s IS provided, under the same
    // key + generated Client the bundled path uses (so it dials the peer identically).
    assert!(
        ctx.registry()
            .try_require::<dyn TokenState>(accountsapi::token_state_rpc::REGISTRY_KEY)
            .is_some(),
        "accounts.token_state must resolve to an Arc<dyn TokenState> on the provide-only path"
    );

    // (2) NO #[http] routes contributed — the collision-avoidance for the D2 describe pass.
    let ops: Vec<opsapi::Operation> = ctx.contributions(opsapi::SLOT);
    assert!(
        ops.is_empty(),
        "provide_factories must contribute NO Operations (D2 gets routes from describe())"
    );
    let bindings: Vec<opsapi::OpBinding> = ctx.contributions(opsapi::BINDING_SLOT);
    assert!(bindings.is_empty(), "provide_factories must contribute NO OpBindings");

    // (3) The Auth ops are NOT provided as a `dyn Auth` client here: the D2 front routes
    // register/login/loginFederated/me over the edge from describe, never via a typed require.
    assert!(
        ctx.registry()
            .try_require::<dyn Auth>(accountsapi::auth_rpc::REGISTRY_KEY)
            .is_none(),
        "provide_factories must provide only the TokenState sync dep, not dyn Auth"
    );
}

#[test]
fn remote_factories_still_bundles_provide_and_auth_routes() {
    let ctx = apply(crate::remote_factories());

    // The capability clients still resolve (the bundled full path is unchanged).
    assert!(
        ctx.registry()
            .try_require::<dyn TokenState>(accountsapi::token_state_rpc::REGISTRY_KEY)
            .is_some(),
        "bundled path provides accounts.token_state"
    );
    assert!(
        ctx.registry()
            .try_require::<dyn Auth>(accountsapi::auth_rpc::REGISTRY_KEY)
            .is_some(),
        "bundled path still provides accounts.auth"
    );

    // And it still contributes exactly the auth and agent-accounts #[http] route Operations,
    // the behavior a non-D2 consumer relies on.
    let expected: Vec<String> = accountsapi::auth_rpc::route_bindings()
        .into_iter()
        .chain(accountsapi::agent_accounts_rpc::route_bindings())
        .chain(accountsapi::profile_rpc::route_bindings())
        .chain(accountsapi::customer_profile_rpc::route_bindings())
        .map(|rb| rb.operation.method)
        .collect();
    assert!(!expected.is_empty(), "auth has #[http] ops to contribute");

    let ops: Vec<opsapi::Operation> = ctx.contributions(opsapi::SLOT);
    let op_methods: Vec<String> = ops.into_iter().map(|o| o.method).collect();
    assert_eq!(
        op_methods, expected,
        "bundled path contributes the auth and agent-accounts route Operations"
    );
    let bindings: Vec<opsapi::OpBinding> = ctx.contributions(opsapi::BINDING_SLOT);
    assert_eq!(
        bindings.len(),
        expected.len(),
        "BINDING_SLOT matches the auth route Operations"
    );
}

#[test]
fn registry_key_is_the_key_provide_remote_uses() {
    use accountsapi::{
        Agents, ClientDirectory, Contacts, CustomerProfile, Directory, Profile, ReportTokens, ServiceTokens,
        TokenVerifier,
    };

    // Each generated `REGISTRY_KEY` is the key `registry::key(prefix, snake_trait)` builds.
    assert_eq!(accountsapi::auth_rpc::REGISTRY_KEY, registry::key("accounts", "auth"));
    assert_eq!(
        accountsapi::client_directory_rpc::REGISTRY_KEY,
        registry::key("accounts", "client_directory")
    );
    assert_eq!(
        accountsapi::directory_rpc::REGISTRY_KEY,
        registry::key("accounts", "directory")
    );
    assert_eq!(
        accountsapi::token_state_rpc::REGISTRY_KEY,
        registry::key("accounts", "token_state")
    );
    assert_eq!(
        accountsapi::token_verifier_rpc::REGISTRY_KEY,
        registry::key("accounts", "token_verifier")
    );
    assert_eq!(
        accountsapi::service_tokens_rpc::REGISTRY_KEY,
        registry::key("accounts", "service_tokens")
    );
    assert_eq!(
        accountsapi::report_tokens_rpc::REGISTRY_KEY,
        registry::key("accounts", "report_tokens")
    );
    assert_eq!(
        accountsapi::agent_accounts_rpc::REGISTRY_KEY,
        registry::key("accounts", "agent_accounts")
    );
    assert_eq!(
        accountsapi::agents_rpc::REGISTRY_KEY,
        registry::key("accounts", "agents")
    );
    assert_eq!(
        accountsapi::profile_rpc::REGISTRY_KEY,
        registry::key("accounts", "profile")
    );
    assert_eq!(
        accountsapi::customer_profile_rpc::REGISTRY_KEY,
        registry::key("accounts", "customer_profile")
    );
    assert_eq!(
        accountsapi::contacts_rpc::REGISTRY_KEY,
        registry::key("accounts", "contacts")
    );

    // And the generated `provide_remote` provides each client under that same key.
    let ctx = apply(crate::remote_factories());
    let reg = ctx.registry();
    assert!(reg
        .try_require::<dyn Auth>(accountsapi::auth_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn TokenState>(accountsapi::token_state_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn TokenVerifier>(accountsapi::token_verifier_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn ServiceTokens>(accountsapi::service_tokens_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn ReportTokens>(accountsapi::report_tokens_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn Agents>(accountsapi::agents_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn Profile>(accountsapi::profile_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn CustomerProfile>(accountsapi::customer_profile_rpc::REGISTRY_KEY)
        .is_some());
    assert!(reg
        .try_require::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY)
        .is_some());
}
