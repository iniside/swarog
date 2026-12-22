//! Minimal factual probes consumed by `tools/conformance`.
//!
//! Policy and expected outcomes live in the tool. These probes only exercise
//! the same production validators and service path used by real requests.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use accountsapi::{
    AgentAccounts as _, Agents as _, Auth as _, ClientDirectory as _, CustomerProfile as _, Directory as _,
    Profile as _, ReportTokens as _, ServiceTokens as _, TokenVerifier as _,
};
use controlplane::{EntityRef, InvokeCall, Provider as _};
use opsapi::Identity;
use sqlx::PgPool;
use tokio::sync::Semaphore;

use crate::admin::{AccountsAdmin, CREATE_ACCOUNT, FIELD_DISPLAY_NAME, FIELD_EMAIL, REVOKE_SESSION};
use crate::password::ArgonVerifier;
use crate::providers::Providers;
use crate::store::Store;
use crate::{opaque_token_within_cap, Service};

/// Re-exported so `tools/conformance` states these caps by reference instead of a
/// second literal — the definition sites (`providers.rs`, `guest.rs`, `lib.rs`) stay
/// the only ones.
pub use crate::guest::MAX_GUEST_CREDENTIAL_BYTES;
pub use crate::providers::MAX_OIDC_CREDENTIAL_BYTES;
pub use crate::{MAX_DELETE_TICKET_BYTES, MAX_PROVIDER_NAME_BYTES};
/// The provider names the per-provider credential cases resolve, by reference.
pub use accountsevents::providers::{EPIC, GOOGLE, GUEST};

/// Every provider name this build can verify — the naming authority itself, so the
/// tool's per-provider cap list is diffed against the real list rather than a copy.
pub const KNOWN_PROVIDERS: &[&str] = crate::providers::KNOWN_PROVIDERS;

/// The credential cap of every verifier the PRODUCTION registry construction yields,
/// keyed by provider name.
///
/// `login_federated`'s credential cap is per-provider (`CredentialVerifier::
/// max_credential_bytes`), but one wire field carries every provider's credential, so
/// the input-policy row can only state one number. This is the factual list that keeps
/// that row honest: the tool diffs it against [`KNOWN_PROVIDERS`] (a provider whose
/// verifier the fixture cannot build is a finding) and against its own reviewed
/// per-provider table (a changed or new bound is a finding), so a second verifier
/// cannot get a different bound while the OIDC-shaped policy row stays green.
///
/// The registry is built through the real `from_vars -> providers` path with a LAZY
/// pool: `PgPool::connect_lazy` performs no I/O, and no verifier is invoked here.
pub fn credential_caps() -> std::collections::BTreeMap<String, usize> {
    with_registry(|providers| providers.credential_caps())
}

/// The environment the conformance registry is built from — one variable per provider
/// family, the rest left to the parse's own defaults.
///
/// Hand-written, and therefore self-checked below: every key
/// [`crate::providers::provider_env_keys`] names belongs to some provider's family
/// (the segment before the first `_`), and a family with no fixture value here is a
/// provider `ProviderConfig::providers` never registers — which would leave its
/// verifier's cap unmeasured while every conformance assertion stayed green.
fn fixture_vars() -> std::collections::BTreeMap<String, String> {
    let vars: std::collections::BTreeMap<String, String> = [
        ("EPIC_CLIENT_ID", "conformance-epic-client"),
        ("GOOGLE_CLIENT_IDS", "conformance-google-client"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let families: std::collections::BTreeSet<&str> = vars.keys().map(|key| env_family(key)).collect();
    for key in crate::providers::provider_env_keys() {
        assert!(
            families.contains(env_family(key)),
            "accounts::conformance::fixture_vars configures no value for the {} provider \
             environment family (from {key}), so the conformance registry would never build \
             its verifier and its credential cap would go unmeasured",
            env_family(key)
        );
    }
    vars
}

/// A provider environment variable's family: the segment before the first `_`
/// (`EPIC_CLIENT_ID` -> `EPIC`), the grouping
/// `accountsapi::EPIC_ENV_KEYS`/`GOOGLE_ENV_KEYS` already use.
fn env_family(key: &str) -> &str {
    key.split_once('_').map_or(key, |(family, _)| family)
}

/// Runs `f` with the registry the PRODUCTION `from_vars -> providers` path yields from
/// [`fixture_vars`], on a lazy pool. No I/O: `PgPool::connect_lazy` opens no connection
/// and no verifier is invoked here.
fn with_registry<T>(f: impl FnOnce(&Providers) -> T) -> T {
    let vars = fixture_vars();
    with_lazy_pool(|pool| {
        let providers = crate::providers::ProviderConfig::from_vars(&vars)
            .expect("the conformance provider fixture must be a valid configuration")
            .providers(pool);
        f(&providers)
    })
}

/// Runs `f` with a lazy pool. `PgPool::connect_lazy` opens no connection but does
/// register its idle reaper on the current Tokio runtime, so these SYNCHRONOUS probes
/// supply one; the pool is dropped inside `f`'s frame, before the runtime.
fn with_lazy_pool<T>(f: impl FnOnce(&PgPool) -> T) -> T {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let _guard = rt.enter();
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    let pool = PgPool::connect_lazy(&dsn).expect("lazy pool from a well-formed DSN");
    f(&pool)
}

const DEFAULT_DSN: &str = "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

fn service_without_providers() -> Service {
    let dsn = std::env::var("DATABASE_URL").unwrap_or_else(|_| DEFAULT_DSN.to_string());
    service_on(PgPool::connect_lazy(&dsn).expect("lazy pool from a well-formed DSN"))
}

fn service_on(pool: PgPool) -> Service {
    Service {
        tokens: crate::jwt::Tokens::new(
            pool.clone(),
            "accounts",
            accountsapi::DEFAULT_OIDC_ISSUER.to_string(),
            Arc::default(),
        ),
        store: Store { pool },
        bus: Arc::new(bus::Bus::new()),
        open_registration: false,
        providers: OnceLock::new(),
        authz: OnceLock::new(),
        argon_permits: Arc::new(Semaphore::new(2)),
        login_slots: Arc::new(Semaphore::new(32)),
        verifier: Arc::new(ArgonVerifier),
    }
}

/// [`service_on`] `pool` with the registry the PRODUCTION `from_vars -> providers` path
/// yields, so every provider resolves `Configured` and a credential probe reaches the
/// resolved verifier's own cap instead of stopping at the KnownButUnconfigured arm.
fn service_with_providers_on(pool: PgPool) -> Service {
    let svc = service_on(pool);
    let providers = crate::providers::ProviderConfig::from_vars(&fixture_vars())
        .expect("the conformance provider fixture must be a valid configuration")
        .providers(&svc.store.pool);
    assert!(
        svc.providers.set(Arc::new(providers)).is_ok(),
        "the conformance service's provider cell must be fresh"
    );
    svc
}

/// Whether the REAL `accountsapi::Auth::link` op answers `msg` (400-class) for
/// `(provider, credential)`. Drives the op itself, not the helpers under it: the caps
/// `link` states live in `verify_credential`, which `link_identity` — the entry point
/// every accounts test calls — sits BELOW, so a probe on the helper would stay green
/// with the op's guards deleted.
///
/// The service is built inside the runtime context (`PgPool::connect_lazy` registers an
/// idle reaper) but `block_on` runs outside it, and is dropped before the runtime.
/// No case here reaches a store call: an over-cap value is decided by the guard, and the
/// at-cap value is decided by an unknown provider name.
fn link_answers(svc: impl FnOnce() -> Service, provider: &str, credential: &str, msg: &str) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        svc()
    };
    let outcome = rt.block_on(svc.link(
        Identity::user("conformance-link-probe"),
        provider.to_string(),
        credential.to_string(),
    ));
    matches!(outcome, Err(error) if error.status.http() == 400 && error.msg == msg)
}

/// The provider-name cap of `accounts.link`, executed through the op.
#[doc(hidden)]
pub fn conformance_link_provider_rejected(len: usize) -> bool {
    link_answers(
        service_without_providers,
        &"a".repeat(len),
        "conformance.probe.ticket",
        "provider too long",
    )
}

/// An op whose `credential` input is bounded by the RESOLVED provider's own
/// `CredentialVerifier::max_credential_bytes`, for [`conformance_credential_rejected`].
#[derive(Clone, Copy, Debug)]
pub enum CredentialOp {
    Link,
    LoginFederated,
}

/// Whether the REAL `op` answers `credential too long` (400) for a `len`-byte credential
/// under `provider`, every other input valid, with the registry the PRODUCTION `from_vars
/// -> providers` path yields on a pool that CANNOT connect. Drives the op itself, not the
/// cap helper under it, so routing either op around `verify_credential`'s cap turns its
/// cases red.
///
/// Zero I/O on both sides of the cap: the value carries no `.`, so at the cap the guest
/// verifier rejects it by shape and an OIDC verifier at `decode_header`, both before any
/// store or JWKS work, and the op answers 401 `invalid credential`. Over the cap only
/// `verify_credential`'s per-provider cap can answer `credential too long`; with it deleted
/// the over-cap value reaches the verifier and answers `invalid credential` too.
#[doc(hidden)]
pub fn conformance_credential_rejected(op: CredentialOp, provider: &str, len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        service_with_providers_on(dead_pool())
    };
    let credential = "a".repeat(len);
    let outcome = rt.block_on(async {
        match op {
            CredentialOp::Link => svc
                .link(
                    Identity::user("conformance-credential-probe"),
                    provider.into(),
                    credential,
                )
                .await
                .map(drop),
            CredentialOp::LoginFederated => svc
                .login_federated(provider.into(), credential, "conformance-client".into())
                .await
                .map(drop),
        }
    });
    matches!(outcome, Err(error) if error.status.http() == 400 && error.msg == "credential too long")
}

/// Runs `op` on a service with registration open over [`dead_pool`], answering its result.
/// The service is built inside the runtime context (`PgPool::connect_lazy` registers an idle
/// reaper) and dropped with the op's future, before the runtime.
fn on_dead_service<T, F, Fut>(op: F) -> Result<T, opsapi::Error>
where
    F: FnOnce(Service) -> Fut,
    Fut: std::future::Future<Output = Result<T, opsapi::Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        Service {
            open_registration: true,
            ..service_on(dead_pool())
        }
    };
    rt.block_on(op(svc))
}

/// Drives `accountsapi::Auth::login` itself; true iff it answers the 401 `invalid
/// credentials`. `Service::verify_password` reads the store only for input within the caps,
/// so an over-cap email or password meets the decoy verify and that 401, while an at-cap one
/// reaches the dead store and answers `Internal`. Delete a cap from the login path and the
/// over-cap value reaches the store too, turning its case red.
fn login_refused(email: String, password: String) -> bool {
    let outcome = on_dead_service(|svc| async move { svc.login(email, password, "c".to_string()).await.map(drop) });
    matches!(
        outcome,
        Err(error) if error.status == opsapi::Status::Unauthorized && error.msg == "invalid credentials"
    )
}

/// A password the rule for a chosen one accepts.
const CHOSEN_PASSWORD: &str = "Passw0rd-12";

/// Drives `accountsapi::Auth::register` itself with registration open; true iff it answers
/// `Invalid(msg)`. Every other input is valid, so an at-cap value passes every guard, is
/// hashed and reaches the dead store as `Internal`: only the cap under test answers `msg`.
fn register_refused(email: String, password: String, display_name: String, msg: &str) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.register(email, password, display_name, "c".to_string())
            .await
            .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == msg)
}

/// `accounts.login`'s email cap, executed through the op.
#[doc(hidden)]
pub fn conformance_login_email_rejected(len: usize) -> bool {
    login_refused("a".repeat(len), "pw".to_string())
}

/// `accounts.login`'s password cap, executed through the op.
#[doc(hidden)]
pub fn conformance_login_password_rejected(len: usize) -> bool {
    login_refused("cap@test.local".to_string(), "a".repeat(len))
}

/// `accounts.register`'s email cap, executed through the op.
#[doc(hidden)]
pub fn conformance_register_email_rejected(len: usize) -> bool {
    register_refused(
        "a".repeat(len),
        CHOSEN_PASSWORD.to_string(),
        "Cap".to_string(),
        "email or password too long",
    )
}

/// `accounts.register`'s password cap, executed through the op.
#[doc(hidden)]
pub fn conformance_register_password_rejected(len: usize) -> bool {
    register_refused(
        "cap@test.local".to_string(),
        format!("{CHOSEN_PASSWORD:a<len$}"),
        "Cap".to_string(),
        "email or password too long",
    )
}

/// `accounts.register`'s display-name cap, executed through the op with an explicit name
/// (the defaulted one is the email, which its own cap already bounds).
#[doc(hidden)]
pub fn conformance_register_display_name_rejected(len: usize) -> bool {
    register_refused(
        "cap@test.local".to_string(),
        CHOSEN_PASSWORD.to_string(),
        "a".repeat(len),
        "display name too long",
    )
}

/// `accounts.createAgent`'s display-name cap, executed through `AgentAccounts::create_agent`
/// itself over [`dead_pool`]: at the cap the name passes the guard and the op answers
/// `Internal` from the store, over it only the guard answers `Invalid`.
#[doc(hidden)]
pub fn conformance_create_agent_display_name_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.create_agent(Identity::user("00000000-0000-4000-8000-000000000000"), "a".repeat(len))
            .await
            .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "display name too long")
}

/// `accounts.issueAgentSession`'s client-id cap, executed through
/// `AgentAccounts::issue_agent_session` itself over [`dead_pool`]: at the cap the id passes
/// the guard and the op answers `Internal` from the store, over it only the guard answers
/// `Invalid`.
#[doc(hidden)]
pub fn conformance_issue_agent_session_client_id_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.issue_agent_session(
            Identity::user("00000000-0000-4000-8000-000000000000"),
            "00000000-0000-4000-8000-000000000001".into(),
            "a".repeat(len),
        )
        .await
        .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "invalid client")
}

/// Whether `accountsapi::Auth::refresh` answers 401 for a refresh token of `len` bytes,
/// driven through the op on a pool that CANNOT connect.
///
/// The dead pool is what makes the cap executable. `refresh` has no cheap second
/// rejection: an at-cap token is unknown, and an unknown token is also a 401 — so on a
/// live pool this probe would answer identically with the guard deleted. Against a pool
/// whose only connection attempt fails, the 401 can be produced ONLY before the store is
/// touched: at the cap the probe reaches the rotation and gets Internal (false, as
/// required), over the cap it is rejected by the guard (true). Delete the guard and the
/// over-cap case becomes Internal too, turning this case red.
#[doc(hidden)]
pub fn conformance_refresh_token_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        service_on(dead_pool())
    };
    let outcome = rt.block_on(svc.refresh("a".repeat(len)));
    matches!(outcome, Err(error) if error.status == opsapi::Status::Unauthorized)
}

/// A login op that takes a `clientId`, for [`client_id_outcome`].
#[derive(Clone, Copy, Debug)]
pub(crate) enum ClientIdOp {
    Register,
    Login,
    LoginFederated,
    CreateGuest,
}

/// Drives `op` with a `len`-byte `client_id` and every other input valid, on a pool that
/// CANNOT connect, answering its error. The client lookup needs that pool, so an unknown
/// client cannot answer `invalid client` here: only the `client_id` cap can.
pub(crate) fn client_id_outcome(op: ClientIdOp, len: usize) -> Result<(), opsapi::Error> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        Service {
            open_registration: true,
            ..service_on(dead_pool())
        }
    };
    let client_id = "c".repeat(len);
    rt.block_on(async {
        match op {
            ClientIdOp::Register => svc
                .register("cap@test.local".into(), CHOSEN_PASSWORD.into(), "Cap".into(), client_id)
                .await
                .map(drop),
            ClientIdOp::Login => svc
                .login("cap@test.local".into(), "pw".into(), client_id)
                .await
                .map(drop),
            ClientIdOp::LoginFederated => svc
                .login_federated(GUEST.into(), "credential".into(), client_id)
                .await
                .map(drop),
            ClientIdOp::CreateGuest => svc.create_guest(client_id).await.map(drop),
        }
    })
}

fn client_id_rejected(op: ClientIdOp, len: usize) -> bool {
    matches!(
        client_id_outcome(op, len),
        Err(error) if error.status == opsapi::Status::Unauthorized && error.msg == "invalid client"
    )
}

#[doc(hidden)]
pub fn conformance_register_client_id_rejected(len: usize) -> bool {
    client_id_rejected(ClientIdOp::Register, len)
}

#[doc(hidden)]
pub fn conformance_login_client_id_rejected(len: usize) -> bool {
    client_id_rejected(ClientIdOp::Login, len)
}

#[doc(hidden)]
pub fn conformance_login_federated_client_id_rejected(len: usize) -> bool {
    client_id_rejected(ClientIdOp::LoginFederated, len)
}

#[doc(hidden)]
pub fn conformance_create_guest_client_id_rejected(len: usize) -> bool {
    client_id_rejected(ClientIdOp::CreateGuest, len)
}

/// A pool pointed at a port nothing listens on, with the acquire wait bounded so the
/// at-cap case fails fast instead of sitting out sqlx's 30-second default.
fn dead_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN")
}

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";

/// The cap `AccountsAdmin::invoke` applies to every input value before anything else.
pub const CP_INVOKE_INPUT_VALUE_BYTES: usize = controlplane::MAX_INPUT_VALUE_BYTES;

/// The one length the admin's `is_uuid` admits for a bound user or session family.
pub const UUID_SHAPE_BYTES: usize = crate::admin::UUID_BYTES;

/// A `len`-byte value with the four dashes at their uuid positions, so only the length
/// varies between the probe calls.
fn uuid_shaped(len: usize) -> String {
    (0..len)
        .map(|i| match i {
            8 | 13 | 18 | 23 => '-',
            _ => 'a',
        })
        .collect()
}

/// Drives `revoke-session` through `AccountsAdmin::invoke` over the dead pool; `true` when
/// the call is refused as `Invalid`. Every guard runs before the transaction opens, so a
/// value that passes them reaches the dead store and answers `Internal`.
fn revoke_refused(input: BTreeMap<String, String>, user: String, family: String) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        AccountsAdmin::new(Arc::new(service_on(dead_pool())))
    };
    let call = InvokeCall {
        module: "accounts".to_string(),
        action: REVOKE_SESSION.to_string(),
        entity: Some(EntityRef {
            kind: "user".to_string(),
            id: user,
        }),
        input,
        expected_revision: None,
        reason: None,
        operator: "conformance".to_string(),
        item: Some(family),
        items: Vec::new(),
        request_id: None,
    };
    matches!(rt.block_on(admin.invoke(call)), Err(e) if e.status == opsapi::Status::Invalid)
}

/// [`CP_INVOKE_INPUT_VALUE_BYTES`], executed through `AccountsAdmin::invoke`: at the cap the
/// call passes the input guard and reaches the dead store, over it the guard answers first.
#[doc(hidden)]
pub fn conformance_cp_invoke_input_rejected(len: usize) -> bool {
    let input = BTreeMap::from([("value".to_string(), "a".repeat(len))]);
    revoke_refused(input, uuid_shaped(UUID_SHAPE_BYTES), uuid_shaped(UUID_SHAPE_BYTES))
}

/// The bound user id's shape, on the same authority: any length but the uuid's is
/// `bound_user`'s own `Invalid` ahead of the checkout.
#[doc(hidden)]
pub fn conformance_admin_user_rejected(len: usize) -> bool {
    revoke_refused(BTreeMap::new(), uuid_shaped(len), uuid_shaped(UUID_SHAPE_BYTES))
}

/// The bound session family's shape (`req.item`), on the same authority and reasoning.
#[doc(hidden)]
pub fn conformance_admin_family_rejected(len: usize) -> bool {
    revoke_refused(BTreeMap::new(), uuid_shaped(UUID_SHAPE_BYTES), uuid_shaped(len))
}

/// Drives `create-account` through `AccountsAdmin::invoke` over the dead pool; `true` when
/// `field` is refused with the field error of its `cap`, whatever another rule says of it.
fn create_field_over_cap(field: &str, cap: usize, email: String, display: String) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let admin = {
        let _guard = rt.enter();
        AccountsAdmin::new(Arc::new(service_on(dead_pool())))
    };
    let call = InvokeCall {
        module: "accounts".to_string(),
        action: CREATE_ACCOUNT.to_string(),
        entity: None,
        input: BTreeMap::from([
            (FIELD_EMAIL.to_string(), email),
            (FIELD_DISPLAY_NAME.to_string(), display),
        ]),
        expected_revision: None,
        reason: None,
        operator: "conformance".to_string(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    matches!(
        rt.block_on(admin.invoke(call)),
        Ok(controlplane::InvokeOutcome::FieldErrors(errors))
            if errors.get(field).is_some_and(|e| *e == format!("at most {cap} bytes"))
    )
}

/// The email cap of the admin's Create account, executed through `AccountsAdmin::invoke` with
/// a `len`-byte address (`a…a@x`). No address of the cap's length is an email, so only the
/// cap's own refusal counts.
#[doc(hidden)]
pub fn conformance_admin_create_email_rejected(len: usize) -> bool {
    let email = format!("{}@x", "a".repeat(len.saturating_sub(2)));
    create_field_over_cap(FIELD_EMAIL, crate::MAX_EMAIL_BYTES, email, "Probe".to_string())
}

/// The display-name cap of the admin's Create account, on the same authority.
#[doc(hidden)]
pub fn conformance_admin_create_display_name_rejected(len: usize) -> bool {
    create_field_over_cap(
        FIELD_DISPLAY_NAME,
        accountsapi::MAX_DISPLAY_NAME_BYTES,
        "probe@conformance.local".to_string(),
        "a".repeat(len),
    )
}

/// Whether `accountsapi::Auth::delete_account` rejects a ticket of `len` bytes, driven
/// through the op on a pool that CANNOT connect — the `refresh` case's shape, and for the
/// same reason: an at-cap ticket is simply not a live one, and an unknown ticket is also a
/// 404, so on a live pool this probe would answer identically with the guard deleted.
/// Against a dead pool only the guard can produce a 400: at the cap the op reaches the
/// store and answers Internal (false), over the cap the guard rejects it (true).
#[doc(hidden)]
pub fn conformance_delete_ticket_rejected(len: usize) -> bool {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        service_on(dead_pool())
    };
    let outcome =
        rt.block_on(svc.delete_account(Identity::user("00000000-0000-0000-0000-000000000000"), "a".repeat(len)));
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid)
}

/// Runs `op` on a service over [`dead_pool`]; true iff it answers `Invalid`. Within the
/// cap a Directory op reaches the unreachable store and answers `Internal`, so only the
/// op's own guard can produce the `Invalid`.
fn directory_rejected<T, F, Fut>(op: F) -> bool
where
    F: FnOnce(Service) -> Fut,
    Fut: std::future::Future<Output = Result<T, opsapi::Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let svc = {
        let _guard = rt.enter();
        service_on(dead_pool())
    };
    matches!(rt.block_on(op(svc)), Err(error) if error.status == opsapi::Status::Invalid)
}

/// `accountsapi::MAX_HANDLE_BYTES`, executed through `Directory::find_by_handle` itself.
/// The handle is well-formed (`Name#1234`) at every length, so the at-cap call passes the
/// shape check and reaches the dead store as `Internal`; over the cap only
/// `handle_within_cap` answers `Invalid`. Delete it and the over-cap handle reaches the
/// store too, so the case goes red.
#[doc(hidden)]
pub fn conformance_find_by_handle_rejected(len: usize) -> bool {
    let handle = format!("{}#0001", "n".repeat(len - 5));
    directory_rejected(|svc| async move { svc.find_by_handle(handle).await })
}

/// `accountsapi::MAX_CLIENT_ID_BYTES`, executed through `ClientDirectory::find_client` itself.
/// At the cap the id reaches the dead store as `Internal`; over the cap only
/// `client_id_within_cap` answers `Invalid`. Delete it and the over-cap id reaches the
/// store too, so the case goes red.
#[doc(hidden)]
pub fn conformance_find_client_rejected(len: usize) -> bool {
    let client_id = "c".repeat(len);
    directory_rejected(|svc| async move { svc.find_client(client_id).await })
}

/// `accountsapi::MAX_ACCESS_TOKEN_BYTES`, executed through `TokenVerifier::verify_access_token`
/// itself with one valid audience. At the cap the token reaches the dead store's key read as
/// `Unavailable`; over the cap only the size check answers `Ok(None)`, a refusal before any
/// read. Delete it and the over-cap token reaches the store too, so the case goes red.
#[doc(hidden)]
pub fn conformance_verify_token_rejected(len: usize) -> bool {
    let token = "t".repeat(len);
    let outcome = on_dead_service(|svc| async move {
        svc.verify_access_token(token, vec!["https://lore.example".to_string()])
            .await
    });
    matches!(outcome, Ok(None))
}

/// `accountsapi::MAX_VERIFY_AUDIENCES`, an ITEM count, executed through
/// `TokenVerifier::verify_access_token` itself with `count` distinct audiences, none of them
/// Swarog's, so the at-cap list reaches the dead store's key read as `Unavailable`; over the
/// cap only the list bound answers `Invalid`.
#[doc(hidden)]
pub fn conformance_verify_audiences_rejected(count: usize) -> bool {
    let audiences: Vec<String> = (0..count).map(|i| format!("https://rs{i}.example")).collect();
    directory_rejected(|svc| async move { svc.verify_access_token("t".to_string(), audiences).await })
}

/// `ServiceTokens::mint_service_token` itself on the dead store with `client_id`, `secret` and
/// `audience`: true iff it answers `status`, a refusal before any read.
fn mint_refused(client_id: String, secret: String, audience: String, status: opsapi::Status) -> bool {
    let outcome = on_dead_service(|svc| async move { svc.mint_service_token(client_id, secret, audience).await });
    matches!(outcome, Err(error) if error.status == status)
}

/// `accountsapi::MAX_CLIENT_ID_BYTES`, executed through `ServiceTokens::mint_service_token`. At
/// the cap the client lookup reaches the dead store as `Unavailable`; over it the cap check
/// answers the client refusal, `Unauthorized`, first.
#[doc(hidden)]
pub fn conformance_mint_client_id_rejected(len: usize) -> bool {
    let audience = "https://lore.example".to_string();
    mint_refused(
        "c".repeat(len),
        "cs_secret".to_string(),
        audience,
        opsapi::Status::Unauthorized,
    )
}

/// `accountsapi::MAX_CLIENT_SECRET_BYTES`, executed through `ServiceTokens::mint_service_token`.
/// At the cap the client lookup reaches the dead store as `Unavailable`; over it the cap check
/// answers `Unauthorized` before the secret is hashed or the store read.
#[doc(hidden)]
pub fn conformance_mint_client_secret_rejected(len: usize) -> bool {
    let audience = "https://lore.example".to_string();
    mint_refused(
        "c_svc".to_string(),
        "s".repeat(len),
        audience,
        opsapi::Status::Unauthorized,
    )
}

/// `authzapi::MAX_RESOURCE_AUDIENCE_BYTES`, executed through `ServiceTokens::mint_service_token`
/// with an audience of exactly `len` bytes. At the cap the client lookup reaches the dead store as
/// `Unavailable`; over it the audience check answers `Invalid` before any read.
#[doc(hidden)]
pub fn conformance_mint_audience_rejected(len: usize) -> bool {
    let prefix = "https://lore.example/";
    let audience = format!("{prefix}{}", "a".repeat(len.saturating_sub(prefix.len())));
    mint_refused(
        "c_svc".to_string(),
        "cs_secret".to_string(),
        audience,
        opsapi::Status::Invalid,
    )
}

/// `accountsapi::MAX_LOOKUP_IDS`, an ITEM count, executed through `Agents::parents_of` itself with
/// `count` distinct canonical uuids, so the at-cap batch is never filtered empty and reaches the dead
/// store as `Internal`; over the cap only the batch bound answers `Invalid`.
#[doc(hidden)]
pub fn conformance_parents_of_rejected(count: usize) -> bool {
    let ids: Vec<String> = (0..count)
        .map(|i| format!("00000000-0000-4000-8000-{i:012x}"))
        .collect();
    directory_rejected(|svc| async move { svc.parents_of(ids).await })
}

/// `accountsapi::MAX_LOOKUP_IDS`, an ITEM count, executed through
/// `Directory::users_by_id` itself with `count` distinct canonical uuids, so the at-cap
/// batch is never filtered empty and reaches the dead store as `Internal`; over the cap
/// only the batch bound answers `Invalid`.
#[doc(hidden)]
pub fn conformance_users_by_id_rejected(count: usize) -> bool {
    let ids: Vec<String> = (0..count)
        .map(|i| format!("00000000-0000-4000-8000-{i:012x}"))
        .collect();
    directory_rejected(|svc| async move { svc.users_by_id(ids).await })
}

/// `accounts.loginFederated`'s provider-name cap, executed through `Auth::login_federated`
/// itself. An at-cap name passes the guard and is an unknown registry key (`unknown
/// provider`); only the cap answers `provider too long`. No case reaches a store call.
#[doc(hidden)]
pub fn conformance_login_federated_provider_rejected(len: usize) -> bool {
    let provider = "a".repeat(len);
    let outcome = on_dead_service(|svc| async move {
        svc.login_federated(provider, "conformance.probe.ticket".to_string(), "c".to_string())
            .await
            .map(drop)
    });
    matches!(
        outcome,
        Err(error) if error.status == opsapi::Status::Invalid && error.msg == "provider too long"
    )
}

#[doc(hidden)]
pub fn conformance_opaque_token_rejected(len: usize) -> bool {
    !opaque_token_within_cap(&"a".repeat(len))
}

/// `epic` is in `KNOWN_PROVIDERS`, so a service that configured nothing answers the
/// KnownButUnconfigured arm — the 503 this case pins, distinct from the 400 an
/// unknown name gets.
#[doc(hidden)]
pub async fn conformance_login_federated_unconfigured_provider() -> Result<accountsapi::Session, opsapi::Error> {
    service_without_providers()
        .login_federated(
            EPIC.to_string(),
            "conformance.probe.jwt".into(),
            accountsapi::DEV_GAME_CLIENT_ID.into(),
        )
        .await
}

/// `accounts.updateProfile`'s `profile_name` cap, executed through `Profile::update_profile`
/// itself over [`dead_pool`]: at the cap the trimmed name passes `validate_profile_name`
/// and hits `refuse_agent` (`Internal`), over it `validate_profile_name` answers `Invalid`.
#[doc(hidden)]
pub fn conformance_update_profile_name_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.update_profile(
            Identity::user("00000000-0000-4000-8000-000000000000"),
            Some("a".repeat(len)),
            true,
        )
        .await
        .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "profile name too long")
}

/// `accounts.revokeSession`'s `family_id` exact canonical UUID check, executed through
/// `Profile::revoke_session` itself over [`dead_pool`].
#[doc(hidden)]
pub fn conformance_revoke_session_family_id_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.revoke_session(Identity::user("00000000-0000-4000-8000-000000000000"), uuid_shaped(len))
            .await
            .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "invalid session id")
}

/// `accounts.createPat`'s `name` cap, executed through `Profile::create_pat` itself over
/// [`dead_pool`].
#[doc(hidden)]
pub fn conformance_create_pat_name_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.create_pat(
            Identity::user("00000000-0000-4000-8000-000000000000"),
            "a".repeat(len),
            accountsapi::PAT_ACCESS_READ.to_string(),
            None,
            30,
            false,
        )
        .await
        .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "pat name too long")
}

/// `accounts.createPat`'s `resource` cap, executed through `Profile::create_pat` itself over
/// [`dead_pool`].
#[doc(hidden)]
pub fn conformance_create_pat_resource_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.create_pat(
            Identity::user("00000000-0000-4000-8000-000000000000"),
            "probe".to_string(),
            accountsapi::PAT_ACCESS_READ.to_string(),
            Some("a".repeat(len)),
            30,
            false,
        )
        .await
        .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "pat resource too long")
}

/// `ReportTokens::check_report_token` itself on the dead store: true iff it answers the one
/// refusal; a request past every check reaches the store as `Unavailable`.
fn report_token_refused(token: String, resource_id: String) -> bool {
    let outcome = on_dead_service(|svc| async move { svc.check_report_token(token, resource_id).await });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Unauthorized)
}

/// `accountsapi::MAX_OPAQUE_TOKEN_BYTES`, executed through `ReportTokens::check_report_token` with a
/// token of exactly `len` bytes that carries the PAT prefix.
#[doc(hidden)]
pub fn conformance_report_token_rejected(len: usize) -> bool {
    report_token_refused(
        format!("{:a<len$}", accountsapi::PAT_PREFIX),
        format!("urc-{}", "0".repeat(32)),
    )
}

/// `lorehubapi::RESOURCE_ID_BYTES`, an exact length, executed through
/// `ReportTokens::check_report_token` with a resource id of `len` bytes.
#[doc(hidden)]
pub fn conformance_report_resource_id_rejected(len: usize) -> bool {
    report_token_refused(format!("{}x", accountsapi::PAT_PREFIX), format!("{:0<len$}", "urc-"))
}

/// `accounts.revokePat`'s `pat_id` exact canonical UUID check, executed through
/// `Profile::revoke_pat` itself over [`dead_pool`].
#[doc(hidden)]
pub fn conformance_revoke_pat_id_rejected(len: usize) -> bool {
    let outcome = on_dead_service(|svc| async move {
        svc.revoke_pat(Identity::user("00000000-0000-4000-8000-000000000000"), uuid_shaped(len))
            .await
            .map(drop)
    });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == "invalid pat id")
}

/// Whether `CustomerProfile::update_customer_profile` itself, over [`dead_pool`], refuses `details`
/// before the store with `refusal`.
fn customer_details_refused(details: accountsapi::CustomerDetails, refusal: &str) -> bool {
    let caller = Identity::user("00000000-0000-4000-8000-000000000000");
    let outcome =
        on_dead_service(|svc| async move { svc.update_customer_profile(caller, Some(details)).await.map(drop) });
    matches!(outcome, Err(error) if error.status == opsapi::Status::Invalid && error.msg == refusal)
}

/// `accountsapi::MAX_EMAIL_BYTES` on `accounts.updateCustomerProfile`'s `details.contact_email`.
#[doc(hidden)]
pub fn conformance_customer_contact_email_rejected(len: usize) -> bool {
    let details = accountsapi::CustomerDetails {
        contact_email: format!("{:a>len$}", "@x.io"),
        ..Default::default()
    };
    customer_details_refused(details, "contact email too long")
}

/// `accountsapi::MAX_PERSON_NAME_BYTES` on `accounts.updateCustomerProfile`'s `details.first_name`.
#[doc(hidden)]
pub fn conformance_customer_first_name_rejected(len: usize) -> bool {
    let details = accountsapi::CustomerDetails {
        first_name: "a".repeat(len),
        ..Default::default()
    };
    customer_details_refused(details, "first name too long")
}

/// `accountsapi::MAX_PERSON_NAME_BYTES` on `accounts.updateCustomerProfile`'s `details.last_name`.
#[doc(hidden)]
pub fn conformance_customer_last_name_rejected(len: usize) -> bool {
    let details = accountsapi::CustomerDetails {
        last_name: "a".repeat(len),
        ..Default::default()
    };
    customer_details_refused(details, "last name too long")
}

/// `accountsapi::MAX_PHONE_BYTES` on `accounts.updateCustomerProfile`'s `details.phone`.
#[doc(hidden)]
pub fn conformance_customer_phone_rejected(len: usize) -> bool {
    let details = accountsapi::CustomerDetails {
        phone: "1".repeat(len),
        ..Default::default()
    };
    customer_details_refused(details, "phone too long")
}
