//! The kind loop runs against fake authz traits and a test sleep that never waits on a clock;
//! the schema and the registry run against the local Postgres, the registry with an in-memory
//! authz double.

use super::*;
use accountsapi::{UserSummary, VerifiedSubject};
use authzapi::{
    Actions, Holder, HoldersPage, Principal, PrincipalKind, ResourceAccess, ResourceServer, Resources, RoleDecl,
    RoleInfo, AUDIENCE_TAKEN, KIND_OWNED_ELSEWHERE, RESOURCE_DROPPED,
};
use catalog::{
    ACTIONS, AUDIENCE_VAR, FIRST_BACKOFF, KIND, MAX_BACKOFF, OWNER, READY_CHECK, RESOURCE_TEMPLATE_VAR,
    ROOT_DOMAINS_VAR, SERVER_READY_CHECK,
};
use lorehubapi::OWNER_ACTION;
use opsapi::{Error, Status};
use service::{
    check_name, from_hex, to_hex, Listed, CREATE_REPO, MALFORMED_CURSOR, MALFORMED_ID, MALFORMED_NAME, MAX_PAGE_LIMIT,
    MAY_NOT_REGISTER, MAY_NOT_RENAME, MAY_NOT_UNREGISTER, REGISTERED_ELSEWHERE, REGISTER_RACED, REGISTRATION_PENDING,
    UNKNOWN_REPOSITORY, ZERO_LIMIT,
};
use sqlx::PgPool;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use store::{RepositoryId, CREATE_INTENT, DELETE_INTENT};
use testdb::test_pool;
use tokio::sync::Notify;
use tonic::Code;

/// One recorded `declare_kind` call: owner, kind, actions, and the lorehub readiness verdict then.
type DeclareCall = (String, String, Vec<String>, Result<(), String>);

/// One recorded `declare_resource_server` call: kind, owner, server, and the verdicts of the
/// kind's and the server's readiness checks then.
type ServerCall = (String, String, ResourceServer, Result<(), String>, Result<(), String>);

/// An `AuthzCatalog` answering `declare_kind` from `answers` and `declare_resource_server` from
/// `server_answers` (empty: Ok), recording each call with the lorehub readiness verdicts at the
/// time of the call, and the order of the calls.
struct FakeCatalog {
    answers: Mutex<VecDeque<Result<(), Error>>>,
    calls: Mutex<Vec<DeclareCall>>,
    ready: OnceLock<httpmw::ReadyCheck>,
    server_answers: Mutex<VecDeque<Result<(), Error>>>,
    server_calls: Mutex<Vec<ServerCall>>,
    server_ready: OnceLock<httpmw::ReadyCheck>,
    order: Mutex<Vec<&'static str>>,
    role_answers: Mutex<VecDeque<Result<(), Error>>>,
    role_calls: Mutex<Vec<(String, String, Vec<RoleDecl>)>>,
    /// The lorehub readiness verdict at the time of each `declare_roles` call.
    role_ready: Mutex<Vec<Result<(), String>>>,
}

impl FakeCatalog {
    /// A fake whose `declare_roles` answers from `role_answers` (empty: Ok).
    fn with_role_answers(role_answers: impl IntoIterator<Item = Result<(), Error>>) -> Arc<FakeCatalog> {
        let fake = FakeCatalog::with_server([], []);
        *fake.role_answers.lock().unwrap() = role_answers.into_iter().collect();
        fake
    }

    fn new(answers: impl IntoIterator<Item = Result<(), Error>>) -> Arc<FakeCatalog> {
        FakeCatalog::with_server(answers, [])
    }

    fn with_server(
        answers: impl IntoIterator<Item = Result<(), Error>>,
        server_answers: impl IntoIterator<Item = Result<(), Error>>,
    ) -> Arc<FakeCatalog> {
        Arc::new(FakeCatalog {
            answers: Mutex::new(answers.into_iter().collect()),
            calls: Mutex::new(Vec::new()),
            ready: OnceLock::new(),
            server_answers: Mutex::new(server_answers.into_iter().collect()),
            server_calls: Mutex::new(Vec::new()),
            server_ready: OnceLock::new(),
            order: Mutex::new(Vec::new()),
            role_answers: Mutex::new(VecDeque::new()),
            role_calls: Mutex::new(Vec::new()),
            role_ready: Mutex::new(Vec::new()),
        })
    }
}

async fn verdict(check: Option<&httpmw::ReadyCheck>) -> Result<(), String> {
    match check {
        Some(check) => check.run().await,
        None => Err("no check".into()),
    }
}

#[async_trait]
impl AuthzCatalog for FakeCatalog {
    async fn declare_kind(&self, kind: String, owner: String, actions: Vec<String>) -> Result<(), Error> {
        let verdict = match self.ready.get() {
            Some(check) => check.run().await,
            None => Ok(()),
        };
        self.calls.lock().unwrap().push((kind, owner, actions, verdict));
        self.order.lock().unwrap().push("kind");
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }

    async fn declare_resource_server(&self, kind: String, owner: String, server: ResourceServer) -> Result<(), Error> {
        let kind_ready = verdict(self.ready.get()).await;
        let server_ready = verdict(self.server_ready.get()).await;
        self.server_calls
            .lock()
            .unwrap()
            .push((kind, owner, server, kind_ready, server_ready));
        self.order.lock().unwrap().push("server");
        self.server_answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
    async fn declare_roles(&self, kind: String, owner: String, roles: Vec<RoleDecl>) -> Result<(), Error> {
        let verdict = verdict(self.ready.get()).await;
        self.role_ready.lock().unwrap().push(verdict);
        self.role_calls.lock().unwrap().push((kind, owner, roles));
        self.order.lock().unwrap().push("roles");
        self.role_answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
}

/// Answers `declare_kind` with Conflict every time.
struct OwnedElsewhere;

#[async_trait]
impl AuthzCatalog for OwnedElsewhere {
    async fn declare_kind(&self, _kind: String, _owner: String, _actions: Vec<String>) -> Result<(), Error> {
        Err(Error::conflict(KIND_OWNED_ELSEWHERE))
    }

    async fn declare_resource_server(&self, _: String, _: String, _: ResourceServer) -> Result<(), Error> {
        unreachable!("lorehub with no LORE_* variables declares no resource server")
    }
    async fn declare_roles(&self, _: String, _: String, _: Vec<RoleDecl>) -> Result<(), Error> {
        unreachable!("declare_kind never lands, so no roles are declared")
    }
}

/// Never answers `declare_kind`.
struct Silent;

#[async_trait]
impl AuthzCatalog for Silent {
    async fn declare_kind(&self, _kind: String, _owner: String, _actions: Vec<String>) -> Result<(), Error> {
        std::future::pending().await
    }

    async fn declare_resource_server(&self, _: String, _: String, _: ResourceServer) -> Result<(), Error> {
        unreachable!("lorehub with no LORE_* variables declares no resource server")
    }
    async fn declare_roles(&self, _: String, _: String, _: Vec<RoleDecl>) -> Result<(), Error> {
        unreachable!("declare_kind never answers, so no roles are declared")
    }
}

/// The write and query handles and the accounts capabilities `init` resolves; the kind loop
/// calls none of them.
struct Unused;

#[async_trait]
impl TokenVerifier for Unused {
    async fn verify_access_token(&self, _: String, _: Vec<String>) -> Result<Option<VerifiedSubject>, Error> {
        unreachable!("the kind loop verifies no token")
    }
}

#[async_trait]
impl accountsapi::Agents for Unused {
    async fn parents_of(&self, _: Vec<String>) -> Result<Vec<accountsapi::AgentParent>, Error> {
        unreachable!("no agent is labelled here")
    }
}

#[async_trait]
impl Directory for Unused {
    async fn users_by_id(&self, _: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        unreachable!("the kind loop resolves no user")
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        unreachable!("the kind loop resolves no user")
    }
}

#[async_trait]
impl ClientDirectory for Unused {
    async fn find_client(&self, _: String) -> Result<Option<accountsapi::ClientSummary>, Error> {
        unreachable!("the kind loop resolves no client")
    }
}

#[async_trait]
impl AuthzWrite for Unused {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn grant_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: Option<String>,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn revoke_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        unreachable!("these fakes write no global role")
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("these fakes write no global role")
    }

    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }
}

#[async_trait]
impl AuthzQuery for Unused {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("these fakes ask for no global role")
    }

    async fn grants_of(
        &self,
        _: Principal,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the kind loop asks nothing")
    }
}

/// A process environment holding only `vars`.
fn env(vars: &[(&str, &str)]) -> Env {
    let vars: HashMap<String, OsString> = vars
        .iter()
        .map(|(var, value)| (var.to_string(), (*value).into()))
        .collect();
    Box::new(move |var| vars.get(var).cloned())
}

/// Runs `register` + `init` with `catalog` under authz's catalog key and `vars` as the
/// process environment.
fn try_wired(catalog: Arc<dyn AuthzCatalog>, vars: Env) -> anyhow::Result<(Context, Lorehub)> {
    try_wired_with(catalog, vars, Arc::new(Unused), Arc::new(Unused))
}

/// `try_wired` with `verifier` and `directory` under accounts' keys.
fn try_wired_with(
    catalog: Arc<dyn AuthzCatalog>,
    vars: Env,
    verifier: Arc<dyn TokenVerifier>,
    directory: Arc<dyn Directory>,
) -> anyhow::Result<(Context, Lorehub)> {
    let ctx = Context::with_db_and_transport(lazy_pool(), asyncevents::testing::transport(lazy_pool()).handle());
    let module = init_on(&ctx, catalog, vars, verifier, directory)?;
    Ok((ctx, module))
}

/// Runs `register` + `init` on `ctx` with the authz and accounts doubles under their keys.
fn init_on(
    ctx: &Context,
    catalog: Arc<dyn AuthzCatalog>,
    vars: Env,
    verifier: Arc<dyn TokenVerifier>,
    directory: Arc<dyn Directory>,
) -> anyhow::Result<Lorehub> {
    let registry = ctx.registry();
    registry.provide::<dyn AuthzCatalog>(authzapi::authz_catalog_rpc::REGISTRY_KEY, catalog);
    registry.provide::<dyn AuthzWrite>(authzapi::authz_write_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn TokenVerifier>(accountsapi::token_verifier_rpc::REGISTRY_KEY, verifier);
    registry.provide::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY, directory);
    registry.provide::<dyn ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY, Arc::new(Unused));
    registry.provide::<dyn accountsapi::Agents>(accountsapi::agents_rpc::REGISTRY_KEY, Arc::new(Unused));
    let module = Lorehub::with_env(vars);
    module.register(ctx)?;
    module.init(ctx)?;
    Ok(module)
}

/// A pool that never connects, for code that holds a pool and never uses it.
fn lazy_pool() -> PgPool {
    sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused@127.0.0.1:1/unused")
        .unwrap()
}

/// The readiness checks named `name` that `init` contributed.
fn ready_checks(ctx: &Context, name: &str) -> Vec<httpmw::ReadyCheck> {
    ctx.contributions(httpmw::READINESS_SLOT)
        .into_iter()
        .filter(|check| check.name() == name)
        .collect()
}

/// `try_wired` with no LORE_* variable, answering the one kind readiness check.
fn wired(catalog: Arc<dyn AuthzCatalog>) -> (Context, Lorehub, httpmw::ReadyCheck) {
    let (ctx, module) = try_wired(catalog, env(&[])).unwrap();
    let mut checks = ready_checks(&ctx, READY_CHECK);
    assert_eq!(checks.len(), 1, "init contributes one {READY_CHECK} check");
    (ctx, module, checks.remove(0))
}

fn lore_actions() -> Vec<String> {
    ACTIONS.iter().map(|action| action.to_string()).collect()
}

type Nap = Pin<Box<dyn Future<Output = ()>>>;

#[tokio::test]
async fn the_loop_declares_once_after_two_failures() {
    let fake = FakeCatalog::new([
        Err(Error::unavailable("authz unreachable")),
        Err(Error::unavailable("authz unreachable")),
        Ok(()),
    ]);
    let (_ctx, module, ready) = wired(fake.clone());
    let _ = fake.ready.set(ready.clone());
    assert!(ready.run().await.is_err(), "red before the first declaration");

    let mut slept = Vec::new();
    catalog::declare_until_done(&*fake, &module.catalog_state, |pause| {
        slept.push(pause);
        std::future::ready(())
    })
    .await;

    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 3, "two failures, then the declaration that lands");
    for (kind, owner, actions, verdict) in &calls {
        assert_eq!((kind.as_str(), owner.as_str()), (KIND, OWNER));
        assert_eq!(actions, &lore_actions());
        assert!(verdict.is_err(), "red while no declaration has landed: {verdict:?}");
    }
    let unreachable = calls[2].3.as_ref().unwrap_err();
    assert!(
        unreachable.contains("authz unreachable"),
        "the readiness reason names the failure: {unreachable}"
    );
    assert_eq!(slept, vec![FIRST_BACKOFF, FIRST_BACKOFF * 2]);
    assert_eq!(ready.run().await, Ok(()), "green once the kind is declared");
}

#[tokio::test]
async fn a_conflict_keeps_readiness_red_and_the_backoff_caps() {
    let (_ctx, module, ready) = wired(Arc::new(OwnedElsewhere));
    let (enough, mut stop) = tokio::sync::oneshot::channel::<()>();
    let mut enough = Some(enough);
    let mut slept = Vec::new();
    let declaring = catalog::declare_until_done(&OwnedElsewhere, &module.catalog_state, |pause| -> Nap {
        slept.push(pause);
        if slept.len() < 8 {
            return Box::pin(std::future::ready(()));
        }
        if let Some(enough) = enough.take() {
            let _ = enough.send(());
        }
        Box::pin(std::future::pending())
    });
    tokio::select! {
        _ = declaring => panic!("the loop gave up on a Conflict"),
        _ = &mut stop => {}
    }

    let secs = |s| Duration::from_secs(s);
    assert_eq!(
        slept,
        vec![
            secs(1),
            secs(2),
            secs(4),
            secs(8),
            secs(16),
            MAX_BACKOFF,
            MAX_BACKOFF,
            MAX_BACKOFF
        ]
    );
    let reason = ready.run().await.unwrap_err();
    assert!(
        reason.contains(KIND_OWNED_ELSEWHERE),
        "the readiness reason names the conflict: {reason}"
    );
}

#[tokio::test]
async fn start_declares_in_the_background_and_stop_aborts_the_loop() {
    let fake = FakeCatalog::new([]);
    let (ctx, module, ready) = wired(fake.clone());
    module.start(&ctx).await.unwrap();
    for _ in 0..1000 {
        if ready.run().await.is_ok() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(ready.run().await, Ok(()), "the spawned loop declared the kind");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
    module.stop(&ctx).await.unwrap();

    let (ctx, module, ready) = wired(Arc::new(Silent));
    module.start(&ctx).await.unwrap();
    module.stop(&ctx).await.unwrap();
    assert!(
        ready.run().await.is_err(),
        "an unanswered declaration leaves the check red"
    );
    assert!(module.declaring.lock().unwrap().is_none(), "stop took the loop");
}

#[tokio::test]
async fn the_roles_are_declared_after_the_kind_and_a_failure_retries() {
    let fake = FakeCatalog::with_role_answers([Err(Error::unavailable("authz unreachable")), Ok(())]);
    let (_ctx, module, ready) = wired(fake.clone());
    let mut slept = Vec::new();
    catalog::declare_until_done(&*fake, &module.catalog_state, |pause| {
        slept.push(pause);
        std::future::ready(())
    })
    .await;

    assert_eq!(*fake.order.lock().unwrap(), vec!["kind", "roles", "kind", "roles"]);
    assert_eq!(
        slept,
        vec![FIRST_BACKOFF],
        "the failed roles declaration was retried once"
    );
    let calls = fake.role_calls.lock().unwrap().clone();
    let names: Vec<&str> = calls[1].2.iter().map(|role| role.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "viewer",
            "reviewer",
            "developer",
            "lead",
            "admin",
            "repo-creator",
            "public-viewer"
        ]
    );
    assert_eq!((calls[1].0.as_str(), calls[1].1.as_str()), (KIND, OWNER));
    let actions = |name: &str| {
        calls[1]
            .2
            .iter()
            .find(|role| role.name == name)
            .unwrap()
            .actions
            .clone()
    };
    assert_eq!(actions("viewer"), ["read", "presign"]);
    assert_eq!(
        actions("reviewer"),
        ["read", "presign", "review"],
        "reviewer reviews without write"
    );
    assert!(ACTIONS.contains(&"review"), "the catalog declares review");
    assert_eq!(actions("developer"), ["read", "presign", "write", "review"]);
    assert_eq!(
        actions("lead"),
        ["read", "presign", "write", "review", "push-protected"]
    );
    assert_eq!(
        actions("admin"),
        [
            "read",
            "presign",
            "write",
            "review",
            "push-protected",
            "owner",
            "admin",
            "migrate",
            "obliterate",
            "set-protected"
        ],
    );
    for role in calls[1]
        .2
        .iter()
        .filter(|role| role.actions.contains(&"write".to_string()))
    {
        assert!(
            role.actions.contains(&"review".to_string()),
            "{} writes so it reviews",
            role.name
        );
    }
    assert_eq!(actions("repo-creator"), ["create-repo"]);
    assert_eq!(actions("public-viewer"), ["read", "presign"]);
    assert!(
        actions("admin").contains(&"set-protected".to_string()),
        "admin sets a branch's protection"
    );
    assert!(
        !actions("lead").contains(&"set-protected".to_string()),
        "only admin sets protection"
    );
    for role in &calls[1].2 {
        assert!(
            role.actions.iter().all(|a| ACTIONS.contains(&a.as_str())),
            "{role:?} names a catalog action"
        );
    }
    assert_eq!(ready.run().await, Ok(()), "green once both landed");
}

#[tokio::test]
async fn readiness_stays_red_while_the_roles_are_undeclared() {
    let fake = FakeCatalog::with_role_answers([Err(Error::conflict("held"))]);
    let (_ctx, module, ready) = wired(fake.clone());
    let _ = fake.ready.set(ready);
    let mut naps = 0;
    catalog::declare_until_done(&*fake, &module.catalog_state, |_| {
        naps += 1;
        assert!(
            module.catalog_state.get().is_err(),
            "red after the kind landed but the roles did not"
        );
        std::future::ready(())
    })
    .await;
    assert_eq!(naps, 1);
    // The roles call itself ran with the kind declared; readiness must already be red then, so
    // one loop for both (not a kind loop that turns it green, then a roles loop) is pinned.
    let during = fake.role_ready.lock().unwrap().clone();
    assert_eq!(during.len(), 2, "one failed call, one retry");
    assert_eq!(
        during[0],
        Err("lorehub resource kind and roles not declared yet".into()),
        "red while the roles call is pending, kind already accepted"
    );
}

const AUDIENCE: &str = "https://lore.example.com";
const TEMPLATE: &str = "https://lore.example.com/repo/{id}";

fn lore_env() -> Env {
    env(&[(AUDIENCE_VAR, AUDIENCE), (RESOURCE_TEMPLATE_VAR, TEMPLATE)])
}

/// What lorehub declares with `lore_env`: the wildcard `urc-*` and the ten repository actions, never
/// `create-repo`.
fn lore_server() -> ResourceServer {
    ResourceServer {
        audience: AUDIENCE.into(),
        resource_template: TEMPLATE.into(),
        resource_id_template: "urc-{id}".into(),
        resource_wildcard: "urc-*".into(),
        required_action: "read".into(),
        actions: [
            "read",
            "write",
            "owner",
            "admin",
            "migrate",
            "push-protected",
            "obliterate",
            "presign",
            "set-protected",
            "review",
        ]
        .map(String::from)
        .to_vec(),
        root_domains: Vec::new(),
    }
}

#[tokio::test]
async fn one_lore_variable_alone_fails_init() {
    for (vars, expect) in [
        (
            (AUDIENCE_VAR, AUDIENCE),
            "LORE_AUDIENCE is set but LORE_RESOURCE_TEMPLATE is not",
        ),
        (
            (RESOURCE_TEMPLATE_VAR, TEMPLATE),
            "LORE_RESOURCE_TEMPLATE is set but LORE_AUDIENCE is not",
        ),
    ] {
        let err = try_wired(FakeCatalog::new([]), env(&[vars])).err().expect(expect);
        assert!(err.to_string().contains(expect), "{expect}: {err:#}");
    }
}

#[tokio::test]
async fn a_pair_validate_refuses_fails_init() {
    for (audience, template, field) in [
        // A URL with a host that is not a web audience: authzapi::is_web_audience, inside validate.
        ("https:lore.example.com", TEMPLATE, "server.audience:"),
        ("https:/lore.example.com", TEMPLATE, "server.audience:"),
        ("lore", TEMPLATE, "server.audience:"),
        ("", TEMPLATE, "server.audience:"),
        (AUDIENCE, "https://lore.example.com/repo", "server.resource_template:"),
        (
            AUDIENCE,
            "https://lore.example.com/repo/{id}#top",
            "server.resource_template:",
        ),
        (AUDIENCE, "", "server.resource_template:"),
    ] {
        let vars = env(&[(AUDIENCE_VAR, audience), (RESOURCE_TEMPLATE_VAR, template)]);
        let err = try_wired(FakeCatalog::new([]), vars).err().expect(audience);
        let err = err.to_string();
        assert!(
            err.starts_with("invalid LORE_AUDIENCE or LORE_RESOURCE_TEMPLATE: "),
            "{audience} {template}: {err}"
        );
        assert!(err.contains(field), "{audience} {template}: {err}");
    }
}

#[tokio::test]
async fn a_lore_variable_that_is_not_utf8_fails_init() {
    #[cfg(windows)]
    let raw: OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0xD800]);
    #[cfg(unix)]
    let raw: OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![0xff]);
    for var in [
        AUDIENCE_VAR,
        RESOURCE_TEMPLATE_VAR,
        ROOT_DOMAINS_VAR,
        LOGIN_AUDIENCE_VAR,
    ] {
        let raw = raw.clone();
        let vars: Env = Box::new(move |asked| if asked == var { Some(raw.clone()) } else { None });
        let err = try_wired(FakeCatalog::new([]), vars).err().expect(var);
        assert_eq!(err.to_string(), format!("invalid {var}: value is not valid UTF-8"));
    }
}

#[tokio::test]
async fn root_domains_without_the_pair_fail_init() {
    let expect = "LORE_ROOT_DOMAINS is set but LORE_AUDIENCE and LORE_RESOURCE_TEMPLATE are not";
    let err = try_wired(FakeCatalog::new([]), env(&[(ROOT_DOMAINS_VAR, "lore.example.com")]))
        .err()
        .expect(expect);
    assert!(err.to_string().contains(expect), "{err:#}");
    for (var, value) in [(AUDIENCE_VAR, AUDIENCE), (RESOURCE_TEMPLATE_VAR, TEMPLATE)] {
        let vars = env(&[(var, value), (ROOT_DOMAINS_VAR, "lore.example.com")]);
        let err = try_wired(FakeCatalog::new([]), vars).err().expect(var);
        assert!(
            err.to_string().starts_with(&format!("{var} is set but ")),
            "{var}: {err:#}"
        );
    }
}

#[tokio::test]
async fn root_domains_validate_refuses_fail_init() {
    for domains in [
        "",
        ",",
        "lore.example.com,",
        ",lore.example.com",
        "lore.example.com,,example.net",
        "lore.example.com, example.net",
        " lore.example.com",
        "Lore.example.com",
        "lore.example.com.",
        "lore.example.com,lore.example.com",
        "a.example,b.example,c.example,d.example,e.example",
    ] {
        let vars = env(&[
            (AUDIENCE_VAR, AUDIENCE),
            (RESOURCE_TEMPLATE_VAR, TEMPLATE),
            (ROOT_DOMAINS_VAR, domains),
        ]);
        let err = try_wired(FakeCatalog::new([]), vars).err().expect(domains).to_string();
        assert!(
            err.starts_with("invalid LORE_ROOT_DOMAINS: server.root_domains"),
            "{domains:?}: {err}"
        );
    }
}

/// The comma-separated domains are the server's root domains as written, in order; unset, none.
#[test]
fn root_domains_with_the_pair_are_the_servers() {
    let vars = env(&[
        (AUDIENCE_VAR, AUDIENCE),
        (RESOURCE_TEMPLATE_VAR, TEMPLATE),
        (ROOT_DOMAINS_VAR, "lore.example.com,localhost"),
    ]);
    let server = catalog::resource_server(&*vars).unwrap().unwrap();
    let mut want = lore_server();
    want.root_domains = vec!["lore.example.com".into(), "localhost".into()];
    assert_eq!(server, want);
    assert_eq!(
        catalog::resource_server(&*lore_env()).unwrap().unwrap(),
        lore_server(),
        "unset: none"
    );
}

#[tokio::test]
async fn no_lore_variable_declares_no_resource_server_and_adds_no_check() {
    let fake = FakeCatalog::new([]);
    let (ctx, module) = try_wired(fake.clone(), env(&[])).unwrap();
    assert!(
        ready_checks(&ctx, SERVER_READY_CHECK).is_empty(),
        "no {SERVER_READY_CHECK} check"
    );
    let ready = ready_checks(&ctx, READY_CHECK).remove(0);
    module.start(&ctx).await.unwrap();
    for _ in 0..1000 {
        if ready.run().await.is_ok()
            && module
                .declaring
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|task| task.is_finished())
        {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        module
            .declaring
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|task| task.is_finished()),
        "the task ended"
    );
    module.stop(&ctx).await.unwrap();
    assert_eq!(
        *fake.order.lock().unwrap(),
        vec!["kind", "roles"],
        "the kind and its roles, no server"
    );
}

#[tokio::test]
async fn both_lore_variables_declare_the_kind_then_the_resource_server() {
    let fake = FakeCatalog::new([]);
    let (ctx, module) = try_wired(fake.clone(), lore_env()).unwrap();
    let mut checks = ready_checks(&ctx, SERVER_READY_CHECK);
    assert_eq!(checks.len(), 1, "init contributes one {SERVER_READY_CHECK} check");
    let server_ready = checks.remove(0);
    let _ = fake.ready.set(ready_checks(&ctx, READY_CHECK).remove(0));
    let _ = fake.server_ready.set(server_ready.clone());
    assert!(server_ready.run().await.is_err(), "red before the declaration");

    module.start(&ctx).await.unwrap();
    for _ in 0..1000 {
        if server_ready.run().await.is_ok() {
            break;
        }
        tokio::task::yield_now().await;
    }
    module.stop(&ctx).await.unwrap();

    assert_eq!(server_ready.run().await, Ok(()), "green once the server is declared");
    assert_eq!(
        *fake.order.lock().unwrap(),
        vec!["kind", "roles", "server"],
        "the kind first"
    );
    let calls = fake.server_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 1);
    let (kind, owner, server, kind_ready, ready_then) = &calls[0];
    assert_eq!((kind.as_str(), owner.as_str()), (KIND, OWNER));
    assert_eq!(server, &lore_server());
    assert_eq!(kind_ready, &Ok(()), "the kind had landed");
    assert!(ready_then.is_err(), "red while the declaration is in flight");
}

#[tokio::test]
async fn a_failing_server_declaration_keeps_its_check_red_and_backs_off() {
    let fake = FakeCatalog::with_server(
        [],
        [
            Err(Error::unavailable("authz unreachable")),
            Err(Error::conflict(AUDIENCE_TAKEN)),
            Ok(()),
        ],
    );
    let (ctx, module) = try_wired(fake.clone(), lore_env()).unwrap();
    let server_ready = ready_checks(&ctx, SERVER_READY_CHECK).remove(0);
    let _ = fake.server_ready.set(server_ready.clone());
    let server = module.server.get().cloned().flatten().expect("both variables set");

    let mut slept = Vec::new();
    catalog::declare_server_until_done(&*fake, &server, &module.server_state, |pause| {
        slept.push(pause);
        std::future::ready(())
    })
    .await;

    let calls = fake.server_calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 3, "two failures, then the declaration that lands");
    for (_, _, declared, _, verdict) in &calls {
        assert_eq!(declared, &lore_server());
        assert!(verdict.is_err(), "red while no declaration has landed: {verdict:?}");
    }
    let taken = calls[2].4.as_ref().unwrap_err();
    assert!(
        taken.contains(AUDIENCE_TAKEN),
        "the readiness reason names the conflict: {taken}"
    );
    assert_eq!(slept, vec![FIRST_BACKOFF, FIRST_BACKOFF * 2]);
    assert_eq!(server_ready.run().await, Ok(()), "green once the server is declared");
}

/// The declaration exactly as `init` builds it from an operator's variables, passed through
/// authzapi's own rules: lorehub's catalog, not a copy of it, must fit them.
#[test]
fn the_declaration_lore_builds_passes_validate() {
    let server = catalog::resource_server(&*lore_env())
        .unwrap()
        .expect("both variables set");
    server.validate().unwrap();
    assert_eq!(server, lore_server());
}

#[tokio::test]
async fn the_schema_runs_twice_and_holds_16_byte_ids() {
    let Some(pool) = test_pool().await else { return };
    let ctx = Context::with_db(pool.clone());
    let module = Lorehub::with_env(login_env());
    module.migrate(&ctx).await.unwrap();
    module.migrate(&ctx).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let id: Vec<u8> = sqlx::query_scalar("SELECT decode(md5(random()::text), 'hex')")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(id.len(), 16);
    sqlx::query("INSERT INTO lorehub.repositories (id, name, registered_by) VALUES ($1, 'repo', 'p1')")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let granted: bool = sqlx::query_scalar("SELECT granted FROM lorehub.repositories WHERE id = $1")
        .bind(&id)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(!granted, "a row starts ungranted");
    let short = sqlx::query("INSERT INTO lorehub.repositories (id, name, registered_by) VALUES ($1, 'short', 'p1')")
        .bind(&id[..15])
        .execute(&mut *tx)
        .await
        .unwrap_err();
    let code = short.as_database_error().and_then(|e| e.code()).map(|c| c.to_string());
    assert_eq!(
        code.as_deref(),
        Some("23514"),
        "a 15-byte id breaks the length check: {short}"
    );
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn migrate_refuses_tables_without_their_added_columns() {
    let Some(pool) = test_pool().await else { return };
    let schema: String = sqlx::query_scalar("SELECT 'lorehub_stale_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let run = |sql: String| {
        let pool = pool.clone();
        async move { sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await.unwrap() }
    };
    refuse_stale_tables(&pool, &schema)
        .await
        .expect("an absent table passes");
    run(format!("CREATE SCHEMA {schema}")).await;
    run(format!(
        "CREATE TABLE {schema}.repositories (id bytea PRIMARY KEY, name text NOT NULL)"
    ))
    .await;
    let refused = refuse_stale_tables(&pool, &schema).await.unwrap_err().to_string();
    let remedy = format!("DROP SCHEMA {schema} CASCADE");
    assert!(
        refused.contains("repositories has no registered_by column") && refused.contains(&remedy),
        "{refused}"
    );
    run(format!(
        "ALTER TABLE {schema}.repositories ADD COLUMN registered_by text NOT NULL"
    ))
    .await;
    let refused = refuse_stale_tables(&pool, &schema).await.unwrap_err().to_string();
    assert!(
        refused.contains("repositories has no granted column") && refused.contains(&remedy),
        "{refused}"
    );
    run(format!(
        "ALTER TABLE {schema}.repositories ADD COLUMN granted boolean NOT NULL DEFAULT false"
    ))
    .await;
    let added = [
        ("repositories", "description", "text"),
        ("repositories", "default_branch", "text"),
        ("repositories", "last_push_at", "timestamptz"),
        ("repositories", "last_push_by", "text"),
        ("repositories", "generation", "bigint"),
    ];
    for (table, column, kind) in added {
        let refused = refuse_stale_tables(&pool, &schema).await.unwrap_err().to_string();
        let missing = format!("{table} has no {column} column");
        assert!(refused.contains(&missing) && refused.contains(&remedy), "{refused}");
        run(format!("ALTER TABLE {schema}.{table} ADD COLUMN {column} {kind}")).await;
    }
    refuse_stale_tables(&pool, &schema)
        .await
        .expect("current repositories and absent intents and locks pass");
    let intents = "repository_intents (repository_id bytea, action text, user_id text, name text)";
    run(format!("CREATE TABLE {schema}.{intents}")).await;
    for column in ["description", "default_branch"] {
        let refused = refuse_stale_tables(&pool, &schema).await.unwrap_err().to_string();
        let missing = format!("repository_intents has no {column} column");
        assert!(refused.contains(&missing) && refused.contains(&remedy), "{refused}");
        run(format!(
            "ALTER TABLE {schema}.repository_intents ADD COLUMN {column} text"
        ))
        .await;
    }
    refuse_stale_tables(&pool, &schema)
        .await
        .expect("current repositories and intents and an absent locks pass");
    run(format!(
        "CREATE TABLE {schema}.locks (repository bytea, branch bytea, hash bytea, path text, owner text)"
    ))
    .await;
    let refused = refuse_stale_tables(&pool, &schema).await.unwrap_err().to_string();
    assert!(
        refused.contains("locks has no locked_at column") && refused.contains(&remedy),
        "{refused}"
    );
    run(format!("ALTER TABLE {schema}.locks ADD COLUMN locked_at timestamptz")).await;
    refuse_stale_tables(&pool, &schema).await.expect("current tables pass");
    run(format!("DROP SCHEMA {schema} CASCADE")).await;
}

// The registry.

/// One call the registry made to authz. A grant or drop records whether the repository's row
/// existed when authz was called.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Call {
    Actions(String, Option<String>),
    ResourcesFor(Option<String>, u32),
    GrantCreator(String, String, bool),
    Drop(String, bool),
    Holders(String),
}

/// `AuthzWrite` + `AuthzQuery` over in-memory grants: `global` per principal, `on` per principal
/// and resource, each principal keyed by [`who`]. `resources_for` answers `All` when the user's global actions hold the
/// action, else pages `only` with the index as the cursor.
struct FakeAuthz {
    pool: PgPool,
    global: Mutex<HashMap<String, Vec<String>>>,
    on: Mutex<HashMap<(String, String), Vec<String>>>,
    only: Mutex<Vec<String>>,
    grant_fails: Mutex<Option<Error>>,
    drop_fails: Mutex<Option<Error>>,
    /// Set: `resources_for` answers it for every page after the first.
    page_fails: Mutex<Option<Error>>,
    down: AtomicBool,
    /// Set: the first `grant_creator` notifies the first and waits for the second; later ones
    /// pass.
    gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    calls: Mutex<Vec<Call>>,
}

impl FakeAuthz {
    fn new(pool: &PgPool) -> FakeAuthz {
        FakeAuthz {
            pool: pool.clone(),
            global: Mutex::new(HashMap::new()),
            on: Mutex::new(HashMap::new()),
            only: Mutex::new(Vec::new()),
            grant_fails: Mutex::new(None),
            drop_fails: Mutex::new(None),
            page_fails: Mutex::new(None),
            down: AtomicBool::new(false),
            gate: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn holds_globally(&self, user: &str, actions: &[&str]) {
        let actions = actions.iter().map(|action| action.to_string()).collect();
        self.global.lock().unwrap().insert(user.into(), actions);
    }

    fn holds_on(&self, user: &str, id: &RepositoryId, actions: &[&str]) {
        let actions = actions.iter().map(|action| action.to_string()).collect();
        self.on.lock().unwrap().insert((user.into(), to_hex(id)), actions);
    }

    fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap().clone()
    }

    fn grants(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, Call::GrantCreator(..)))
            .collect()
    }

    fn drops(&self) -> Vec<Call> {
        self.calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Drop(..)))
            .collect()
    }

    fn record(&self, call: Call) -> Result<(), Error> {
        self.calls.lock().unwrap().push(call);
        if self.down.load(Ordering::SeqCst) {
            return Err(Error::unavailable("authz unreachable"));
        }
        Ok(())
    }

    async fn has_row(&self, resource: &str) -> bool {
        let Some(id) = from_hex(resource) else { return false };
        stored_name(&self.pool, &id).await.is_some()
    }
}

#[async_trait]
impl AuthzWrite for FakeAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the registry grants only the creator role")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the registry revokes nothing")
    }

    async fn grant_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: Option<String>,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        unreachable!("the registry writes no checked grant")
    }

    async fn revoke_checked(
        &self,
        _: String,
        _: String,
        _: Principal,
        _: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        unreachable!("the registry revokes nothing")
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        unreachable!("these fakes write no global role")
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("these fakes write no global role")
    }

    async fn grant_creator(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        assert_eq!(kind, KIND);
        let gate = self.gate.lock().unwrap().take();
        if let Some((entered, release)) = gate {
            entered.notify_one();
            release.notified().await;
        }
        let row = self.has_row(&resource).await;
        self.record(Call::GrantCreator(resource.clone(), who(&principal), row))?;
        if let Some(e) = self.grant_fails.lock().unwrap().clone() {
            return Err(e);
        }
        self.on
            .lock()
            .unwrap()
            .insert((who(&principal), resource), lore_actions());
        Ok(())
    }

    async fn drop_resource(&self, kind: String, resource: String) -> Result<(), Error> {
        assert_eq!(kind, KIND);
        let row = self.has_row(&resource).await;
        self.record(Call::Drop(resource.clone(), row))?;
        if let Some(e) = self.drop_fails.lock().unwrap().clone() {
            return Err(e);
        }
        self.on.lock().unwrap().retain(|(_, held), _| *held != resource);
        Ok(())
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        assert_eq!(kind, KIND);
        self.record(Call::Actions(who(&principal), resource.clone()))?;
        let global = self
            .global
            .lock()
            .unwrap()
            .get(&who(&principal))
            .cloned()
            .unwrap_or_default();
        let on = match resource {
            Some(resource) => self
                .on
                .lock()
                .unwrap()
                .get(&(who(&principal), resource))
                .cloned()
                .unwrap_or_default(),
            None => Vec::new(),
        };
        Ok(Actions { global, resource: on })
    }

    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<Resources, Error> {
        assert_eq!((kind.as_str(), action.as_str()), (KIND, "read"));
        self.record(Call::ResourcesFor(cursor.clone(), limit))?;
        if cursor.is_some() {
            if let Some(e) = self.page_fails.lock().unwrap().clone() {
                return Err(e);
            }
        }
        let global = self
            .global
            .lock()
            .unwrap()
            .get(&who(&principal))
            .cloned()
            .unwrap_or_default();
        if global.contains(&action) {
            return Ok(Resources::All);
        }
        let only = self.only.lock().unwrap().clone();
        let start: usize = cursor.map(|c| c.parse().unwrap()).unwrap_or(0);
        let end = (start + limit as usize).min(only.len());
        Ok(Resources::Only {
            resources: only[start..end].to_vec(),
            next: (end < only.len()).then(|| end.to_string()),
        })
    }

    /// Everyone holding actions on `resource`, each as a user keyed by [`who`].
    async fn holders(
        &self,
        kind: String,
        resource: String,
        _: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error> {
        assert_eq!(kind, KIND);
        self.record(Call::Holders(resource.clone()))?;
        let holders = self
            .on
            .lock()
            .unwrap()
            .iter()
            .filter(|((_, held), actions)| *held == resource && !actions.is_empty())
            .take(limit as usize)
            .map(|((key, _), _)| Holder {
                principal: user(key),
                role: OWNER.into(),
                global: false,
            })
            .collect();
        Ok(HoldersPage { holders, next: None })
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unreachable!("the registry lists no roles")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the registry asks for no holders of the kind")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("these fakes ask for no global role")
    }

    async fn grants_of(
        &self,
        _: Principal,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<authzapi::GrantsPage, Error> {
        unreachable!("the registry asks for no grants of a principal")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the registry asks for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the registry asks for no audience access")
    }
}

fn user(id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: id.into(),
    }
}

fn client(id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::Client,
        id: id.into(),
    }
}

/// The fake's key for `principal`: a user by its id, a client as `client <id>`, so a grant
/// made to one kind is never found for the other.
fn who(principal: &Principal) -> String {
    match principal.kind {
        PrincipalKind::User => principal.id.clone(),
        PrincipalKind::Client => format!("client {}", principal.id),
    }
}

/// A migrated pool, the authz double and the registry over both and a real durable plane, so
/// an emitted event is a real `asyncevents.events` row; `None` without a local Postgres.
async fn registry(gate: Option<(Arc<Notify>, Arc<Notify>)>) -> Option<(PgPool, Arc<FakeAuthz>, Service)> {
    let pool = test_pool().await?;
    let dsn = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into());
    asyncevents::Plane::new(pool.clone(), dsn)
        .unwrap()
        .migrate()
        .await
        .unwrap();
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let mut fake = FakeAuthz::new(&pool);
    fake.gate = Mutex::new(gate);
    let fake = Arc::new(fake);
    let svc = Service::new(pool.clone(), ctx.bus().clone(), fake.clone(), fake.clone());
    Some((pool, fake, svc))
}

/// The `lorehub.repository_changed` events of `id`, oldest first, as `(change, name, by)`, after
/// asserting that `lorehub.events` holds the same events with `by` as their actor.
async fn changes(pool: &PgPool, id: &RepositoryId) -> Vec<(String, String, String)> {
    let payloads: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = $1 AND payload->>'repository' = $2 ORDER BY tie_breaker",
    )
    .bind(lorehubevents::REPOSITORY_CHANGED.topic())
    .bind(to_hex(id))
    .fetch_all(pool)
    .await
    .unwrap();
    let rows: Vec<(serde_json::Value, Option<String>)> =
        sqlx::query_as("SELECT summary, actor FROM lorehub.events WHERE topic = $1 AND repository = $2 ORDER BY id")
            .bind(lorehubevents::REPOSITORY_CHANGED.topic())
            .bind(&id[..])
            .fetch_all(pool)
            .await
            .unwrap();
    let want: Vec<(serde_json::Value, Option<String>)> = payloads
        .iter()
        .map(|payload| (payload.clone(), payload["by"].as_str().map(str::to_owned)))
        .collect();
    assert_eq!(rows, want, "lorehub.events holds exactly the emitted changes");
    payloads
        .into_iter()
        .map(|payload| {
            let changed: lorehubevents::RepositoryChanged = serde_json::from_value(payload).unwrap();
            (changed.change, changed.name, changed.by)
        })
        .collect()
}

fn change(change: &str, name: &str, by: &str) -> (String, String, String) {
    (change.into(), name.into(), by.into())
}

/// A random repository id, never registered before.
async fn fresh_id(pool: &PgPool) -> RepositoryId {
    let id: Vec<u8> = sqlx::query_scalar("SELECT decode(md5(random()::text || clock_timestamp()::text), 'hex')")
        .fetch_one(pool)
        .await
        .unwrap();
    id.try_into().unwrap()
}

async fn stored_name(pool: &PgPool, id: &RepositoryId) -> Option<String> {
    sqlx::query_scalar("SELECT name FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// A granted repository named `repo`, deleted when `rows` drops.
async fn insert_row(rows: &Inserted, id: &RepositoryId) {
    rows.insert(id, "repo", true).await;
}

/// A repository named `alpha` that `registered_by` inserted and never marked granted, as a
/// register that stopped between the insert and the mark leaves it; deleted when `rows` drops.
async fn insert_pending(rows: &Inserted, id: &RepositoryId, registered_by: &str) {
    rows.own(&[*id]);
    sqlx::query("INSERT INTO lorehub.repositories (id, name, registered_by) VALUES ($1, 'alpha', $2)")
        .bind(&id[..])
        .bind(registered_by)
        .execute(&rows.pool)
        .await
        .unwrap();
}

async fn granted(pool: &PgPool, id: &RepositoryId) -> Option<bool> {
    sqlx::query_scalar("SELECT granted FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// Deletes the rows of `ids` (their state cascades), their intents, their `lorehub.events` rows and
/// every `lorehub.*` durable event of them.
async fn forget(pool: &PgPool, ids: &[RepositoryId]) {
    let hex: Vec<String> = ids.iter().map(|id| to_hex(id)).collect();
    let ids: Vec<Vec<u8>> = ids.iter().map(|id| id.to_vec()).collect();
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM lorehub.repository_intents WHERE repository_id = ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM lorehub.events WHERE repository = ANY($1)")
        .bind(&ids)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM asyncevents.events WHERE topic LIKE 'lorehub.%' AND payload->>'repository' = ANY($1)")
        .bind(&hex)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM asyncevents.events WHERE topic = $1 AND payload->>'resource' = ANY($2)")
        .bind(webhooksevents::DISPATCH_REQUESTED.topic())
        .bind(&hex)
        .execute(pool)
        .await
        .unwrap();
}

/// How long the drop of [`Inserted`] waits for its delete; a row lock a test still holds fails
/// the test past it instead of hanging it.
const FORGET_WITHIN: Duration = Duration::from_secs(30);

/// The repositories a test made, [`forget`]-ed when it ends, passed or failed, so no row
/// outlives the test in the shared database for a later fleet's bridge to follow. Every test that
/// inserts a `lorehub.repositories` row, or has the service create one, owns its id here.
struct Inserted {
    pool: PgPool,
    ids: std::sync::Mutex<Vec<RepositoryId>>,
}

impl Inserted {
    fn new(pool: &PgPool) -> Self {
        Self {
            pool: pool.clone(),
            ids: Default::default(),
        }
    }

    /// A fresh id this guard owns, for a row the test or the service under test inserts.
    async fn fresh(&self) -> RepositoryId {
        let id = fresh_id(&self.pool).await;
        self.own(&[id]);
        id
    }

    /// Owns `ids`, rows the service under test creates under ids the test did not draw here.
    fn own(&self, ids: &[RepositoryId]) {
        self.ids.lock().unwrap().extend_from_slice(ids);
    }

    /// The row `id` named `name`, registered by `p0`, granted or pending.
    async fn insert(&self, id: &RepositoryId, name: &str, granted: bool) {
        self.own(&[*id]);
        sqlx::query("INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'p0', $3)")
            .bind(&id[..])
            .bind(name)
            .bind(granted)
            .execute(&self.pool)
            .await
            .unwrap();
    }
}

impl Drop for Inserted {
    /// The test's runtime is blocked in this drop and the pool's connections belong to it, so
    /// the delete runs on a thread and a connection of its own, bounded by [`FORGET_WITHIN`].
    fn drop(&mut self) {
        let ids = std::mem::take(self.ids.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));
        if ids.is_empty() {
            return;
        }
        let deleted = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let forgot = tokio::time::timeout(FORGET_WITHIN, async {
                    let pool = sqlx::postgres::PgPoolOptions::new()
                        .max_connections(1)
                        .connect(&testdb::dsn())
                        .await
                        .unwrap();
                    forget(&pool, &ids).await;
                    pool.close().await;
                });
                forgot
                    .await
                    .expect("the test's repository rows were not deleted in time; a row lock is still held");
            });
        })
        .join();
        if deleted.is_err() && !std::thread::panicking() {
            panic!("the test's repository rows were not deleted");
        }
    }
}

fn assert_error(result: Result<impl std::fmt::Debug, Error>, status: Status, msg: &str) {
    let e = result.expect_err("an error");
    assert_eq!((e.status, e.msg.as_str()), (status, msg));
}

fn names(actions: &[&str]) -> Vec<String> {
    actions.iter().map(|action| action.to_string()).collect()
}

#[tokio::test]
async fn register_refuses_without_create_repo() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &["read", "owner"]);
    let id = inserted.fresh().await;

    assert_error(
        svc.register(user("p1"), id.to_vec(), "alpha".into()).await,
        Status::Forbidden,
        MAY_NOT_REGISTER,
    );
    assert_eq!(stored_name(&pool, &id).await, None, "no row");
    assert_eq!(fake.calls(), vec![Call::Actions("p1".into(), None)], "no grant");
}

#[tokio::test]
async fn register_inserts_then_grants_and_a_repeat_grants_nothing() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    fake.holds_globally("p2", &[CREATE_REPO]);
    let id = inserted.fresh().await;

    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("alpha"));
    assert_eq!(granted(&pool, &id).await, Some(true), "marked granted after the grant");
    let granted = vec![Call::GrantCreator(to_hex(&id), "p1".into(), true)];
    assert_eq!(fake.grants(), granted, "one creator grant, made after the insert");
    let registered = vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")];
    assert_eq!(changes(&pool, &id).await, registered, "the mark emitted once");

    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    svc.register(user("p2"), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        fake.grants(),
        granted,
        "a same-name repeat grants nothing, whoever asks"
    );

    let other = svc.register(user("p2"), id.to_vec(), "beta".into()).await;
    assert_error(other, Status::Conflict, REGISTERED_ELSEWHERE);
    assert_eq!(fake.grants(), granted, "another name grants nothing");
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("alpha"));
    assert_eq!(
        changes(&pool, &id).await,
        registered,
        "a repeat or a conflict emits nothing"
    );
}

#[tokio::test]
async fn a_failed_grant_deletes_the_row_and_answers_its_error() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    for failure in [
        Error::unavailable("authz unreachable"),
        Error::conflict(RESOURCE_DROPPED),
    ] {
        let id = inserted.fresh().await;
        *fake.grant_fails.lock().unwrap() = Some(failure.clone());

        let answer = svc.register(user("p1"), id.to_vec(), "alpha".into()).await;
        assert_error(answer, failure.status, &failure.msg);
        assert!(
            fake.grants()
                .contains(&Call::GrantCreator(to_hex(&id), "p1".into(), true)),
            "the grant ran after the insert"
        );
        assert_eq!(
            stored_name(&pool, &id).await,
            None,
            "the row this call inserted is gone"
        );
        assert_eq!(changes(&pool, &id).await, vec![], "a failed grant emits nothing");
    }
}

#[tokio::test]
async fn a_register_whose_caller_goes_away_still_grants() {
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let Some((pool, fake, svc)) = registry(Some((entered.clone(), release.clone()))).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;

    tokio::select! {
        _ = svc.register(user("p1"), id.to_vec(), "alpha".into()) => panic!("the grant is held"),
        _ = entered.notified() => {}
    }
    // The register future is dropped here, between the insert and the grant.
    release.notify_one();
    for _ in 0..1000 {
        if !fake.grants().is_empty() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(fake.grants(), vec![Call::GrantCreator(to_hex(&id), "p1".into(), true)]);
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("alpha"));
    // The spawned register marks the row on this runtime, which the drop of `inserted` blocks.
    for _ in 0..1000 {
        if granted(&pool, &id).await == Some(true) {
            break;
        }
    }
    assert_eq!(granted(&pool, &id).await, Some(true), "the register ran to its mark");
}

/// Starts `register` and returns it once its first creator grant is held at the gate.
async fn held_at_the_grant<'a>(
    svc: &'a Service,
    entered: &Notify,
    caller: &str,
    id: &RepositoryId,
) -> Pin<Box<dyn Future<Output = Result<(), Error>> + 'a>> {
    let mut register = Box::pin(svc.register(user(caller), id.to_vec(), "alpha".into()));
    tokio::select! {
        _ = &mut register => panic!("the grant is held"),
        _ = entered.notified() => {}
    }
    register
}

#[tokio::test]
async fn another_callers_repeat_waits_for_the_grant_and_a_failed_grant_leaves_no_row() {
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let Some((pool, fake, svc)) = registry(Some((entered.clone(), release.clone()))).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    fake.holds_globally("p2", &[CREATE_REPO]);
    let id = inserted.fresh().await;

    let first = held_at_the_grant(&svc, &entered, "p1", &id).await;
    let repeat = svc.register(user("p2"), id.to_vec(), "alpha".into()).await;
    assert_error(repeat, Status::Unavailable, REGISTRATION_PENDING);
    assert_error(
        svc.unregister(user("p1"), id.to_vec()).await,
        Status::Unavailable,
        REGISTRATION_PENDING,
    );
    assert!(fake.drops().is_empty(), "a pending row drops nothing");
    assert_eq!(
        stored_name(&pool, &id).await.as_deref(),
        Some("alpha"),
        "a pending row stays"
    );

    *fake.grant_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    release.notify_one();
    assert_error(first.await, Status::Unavailable, "authz unreachable");
    assert_eq!(
        stored_name(&pool, &id).await,
        None,
        "the winner's failed grant leaves no row"
    );
    assert_eq!(
        fake.grants(),
        vec![Call::GrantCreator(to_hex(&id), "p1".into(), true)],
        "only the winner asked for a grant"
    );
}

#[tokio::test]
async fn the_inserting_callers_repeat_settles_a_failed_or_interrupted_grant() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    fake.holds_globally("p2", &[CREATE_REPO]);
    let grants_on = |id: &RepositoryId| {
        let resource = to_hex(id);
        fake.grants()
            .into_iter()
            .filter(|call| matches!(call, Call::GrantCreator(on, ..) if *on == resource))
            .count()
    };

    // Interrupted: the row is in, its grant never marked.
    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "p1").await;
    let other = svc.register(user("p2"), id.to_vec(), "alpha".into()).await;
    assert_error(other, Status::Unavailable, REGISTRATION_PENDING);
    *fake.grant_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    let failed = svc.register(user("p1"), id.to_vec(), "alpha".into()).await;
    assert_error(failed, Status::Unavailable, "authz unreachable");
    assert_eq!(
        granted(&pool, &id).await,
        Some(false),
        "a repeat's failed grant leaves the row pending"
    );
    *fake.grant_fails.lock().unwrap() = None;
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        granted(&pool, &id).await,
        Some(true),
        "the repeat granted and marked the row"
    );
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    svc.register(user("p2"), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        grants_on(&id),
        2,
        "the failed grant and the one that held, none after the mark"
    );
    let registered = vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")];
    assert_eq!(
        changes(&pool, &id).await,
        registered,
        "only the mark that settled the grant emitted"
    );
    assert!(
        fake.grants()
            .iter()
            .all(|call| matches!(call, Call::GrantCreator(_, by, _) if by == "p1")),
        "p2 is never granted"
    );

    // Failed: the row went with the grant, so the repeat inserts and grants again.
    let id2 = inserted.fresh().await;
    *fake.grant_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    let failed = svc.register(user("p1"), id2.to_vec(), "alpha".into()).await;
    assert_error(failed, Status::Unavailable, "authz unreachable");
    *fake.grant_fails.lock().unwrap() = None;
    svc.register(user("p1"), id2.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(granted(&pool, &id2).await, Some(true));
    assert_eq!(grants_on(&id2), 2, "the failed grant and the one that held");
}

#[tokio::test]
async fn the_winners_undo_keeps_a_row_its_repeat_marked_granted() {
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let Some((pool, fake, svc)) = registry(Some((entered.clone(), release.clone()))).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;

    let first = held_at_the_grant(&svc, &entered, "p1", &id).await;
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        granted(&pool, &id).await,
        Some(true),
        "the repeat granted and marked the row"
    );

    *fake.grant_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    release.notify_one();
    assert_error(first.await, Status::Unavailable, "authz unreachable");
    assert_eq!(
        granted(&pool, &id).await,
        Some(true),
        "the winner's undo keeps a granted row"
    );
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")]
    );
}

/// Two marks of one row: the winner's grant is held while its repeat grants and marks, then the
/// winner's mark finds the row granted, answers Ok and emits nothing.
#[tokio::test]
async fn a_mark_that_finds_the_row_granted_emits_nothing() {
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let Some((pool, fake, svc)) = registry(Some((entered.clone(), release.clone()))).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;

    let first = held_at_the_grant(&svc, &entered, "p1", &id).await;
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    release.notify_one();
    first.await.unwrap();
    assert_eq!(granted(&pool, &id).await, Some(true));
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")],
        "one mark emitted"
    );
}

#[tokio::test]
async fn a_repeat_whose_row_goes_before_the_mark_is_unavailable() {
    let (entered, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let Some((pool, fake, svc)) = registry(Some((entered.clone(), release.clone()))).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "p1").await;

    let repeat = held_at_the_grant(&svc, &entered, "p1", &id).await;
    forget(&pool, &[id]).await;
    release.notify_one();
    assert_error(repeat.await, Status::Unavailable, REGISTER_RACED);
    assert_eq!(stored_name(&pool, &id).await, None);
    assert_eq!(
        changes(&pool, &id).await,
        vec![],
        "a mark that finds no row emits nothing"
    );
}

#[tokio::test]
async fn a_repeat_whose_grant_is_refused_removes_its_pending_row() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "p1").await;
    let refused = Error::conflict(RESOURCE_DROPPED);
    *fake.grant_fails.lock().unwrap() = Some(refused.clone());

    let repeat = svc.register(user("p1"), id.to_vec(), "alpha".into()).await;
    assert_error(repeat, refused.status, &refused.msg);
    assert_eq!(
        fake.grants(),
        vec![Call::GrantCreator(to_hex(&id), "p1".into(), true)],
        "the repeat asked once"
    );
    assert_eq!(
        stored_name(&pool, &id).await,
        None,
        "a terminal grant error removes the pending row"
    );
}

#[tokio::test]
async fn unregister_refuses_without_owner_then_deletes_and_drops() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    fake.holds_on("p2", &id, &["read", "write", "admin"]);

    assert_error(
        svc.unregister(user("p2"), id.to_vec()).await,
        Status::Forbidden,
        MAY_NOT_UNREGISTER,
    );
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("alpha"), "the row stays");
    assert!(fake.drops().is_empty(), "nothing dropped");
    let registered = change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1");
    assert_eq!(
        changes(&pool, &id).await,
        vec![registered.clone()],
        "a refused unregister emits nothing"
    );

    svc.unregister(user("p1"), id.to_vec()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await, None);
    assert_eq!(
        fake.drops(),
        vec![Call::Drop(to_hex(&id), false)],
        "dropped after the row went"
    );
    let unregistered = change(lorehubevents::CHANGE_UNREGISTERED, "alpha", "p1");
    assert_eq!(
        changes(&pool, &id).await,
        vec![registered.clone(), unregistered.clone()],
        "the delete emitted once"
    );
    svc.unregister(user("p1"), id.to_vec()).await.unwrap();
    assert_eq!(
        changes(&pool, &id).await,
        vec![registered, unregistered],
        "an unregister with no row emits nothing"
    );

    // A global owner unregisters a repository it holds nothing on.
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    fake.holds_globally("p3", &["owner"]);
    svc.unregister(user("p3"), id.to_vec()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await, None);
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_UNREGISTERED, "repo", "p3")],
        "by the caller"
    );
}

#[tokio::test]
async fn unregister_of_an_absent_row_is_ok_unless_held_and_the_creator_retries_a_failed_drop() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let absent = inserted.fresh().await;
    fake.holds_globally("p2", &["read", "write", "admin"]);
    svc.unregister(user("p2"), absent.to_vec()).await.unwrap();
    let asked = vec![
        Call::Actions("p2".into(), Some(to_hex(&absent))),
        Call::Holders(to_hex(&absent)),
    ];
    assert_eq!(
        fake.calls(),
        asked,
        "an id nobody holds is unknown: Ok, nothing dropped"
    );

    fake.holds_globally("p2", &["owner"]);
    svc.unregister(user("p2"), absent.to_vec()).await.unwrap();
    assert_eq!(
        fake.drops(),
        vec![Call::Drop(to_hex(&absent), false)],
        "a global owner drops"
    );

    fake.holds_globally("p1", &[CREATE_REPO]);
    let id = inserted.fresh().await;
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    *fake.drop_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    assert_error(
        svc.unregister(user("p1"), id.to_vec()).await,
        Status::Unavailable,
        "authz unreachable",
    );
    assert_eq!(stored_name(&pool, &id).await, None, "the row went before the drop");

    *fake.drop_fails.lock().unwrap() = None;
    // The failed drop left the creator's grant on the resource: another caller may not finish it.
    assert_error(
        svc.unregister(user("p4"), id.to_vec()).await,
        Status::Forbidden,
        MAY_NOT_UNREGISTER,
    );
    svc.unregister(user("p1"), id.to_vec()).await.unwrap();
    let dropped = Call::Drop(to_hex(&id), false);
    assert_eq!(
        fake.drops().iter().filter(|call| **call == dropped).count(),
        2,
        "the retry drops again"
    );
    svc.unregister(user("p1"), id.to_vec()).await.unwrap();
    svc.unregister(user("p4"), id.to_vec()).await.unwrap();
    assert_eq!(
        fake.drops().len(),
        3,
        "an unregistered id nobody holds drops nothing more"
    );
}

#[tokio::test]
async fn a_global_owner_removes_a_pending_row_and_drops_it() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "p1").await;
    fake.holds_globally("p1", &[CREATE_REPO]);
    fake.holds_on("p1", &id, &["owner"]);
    fake.holds_globally("p2", &["read", "write", "admin"]);

    // Owner on the resource alone is not the operator exit.
    for caller in ["p1", "p2"] {
        assert_error(
            svc.unregister(user(caller), id.to_vec()).await,
            Status::Unavailable,
            REGISTRATION_PENDING,
        );
        assert!(
            fake.calls().contains(&Call::Actions(caller.into(), None)),
            "global roles asked"
        );
    }
    assert!(fake.drops().is_empty(), "nothing dropped");
    assert_eq!(granted(&pool, &id).await, Some(false), "the pending row stays");

    fake.holds_globally("p3", &["owner"]);
    svc.unregister(user("p3"), id.to_vec()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await, None, "the pending row is gone");
    assert_eq!(
        fake.drops(),
        vec![Call::Drop(to_hex(&id), false)],
        "dropped after the row went"
    );
    assert_eq!(
        changes(&pool, &id).await,
        vec![],
        "a pending row was never announced, so its removal emits nothing"
    );
}

#[tokio::test]
async fn an_owner_renames_and_each_rename_emits_one_renamed_event() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let (id, other) = (inserted.fresh().await, inserted.fresh().await);
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    svc.register(user("p1"), other.to_vec(), "delta".into()).await.unwrap();
    let registered = change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1");

    svc.rename(user("p1"), id.to_vec(), "beta".into()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("beta"));
    let renamed = change(lorehubevents::CHANGE_RENAMED, "beta", "p1");
    assert_eq!(
        changes(&pool, &id).await,
        vec![registered.clone(), renamed.clone()],
        "the new name, by the caller"
    );

    svc.rename(user("p1"), id.to_vec(), "beta".into()).await.unwrap();
    assert_eq!(
        changes(&pool, &id).await,
        vec![registered.clone(), renamed.clone()],
        "the stored name emits nothing"
    );

    // Names are not unique here: Lore owns name uniqueness.
    svc.rename(user("p1"), id.to_vec(), "delta".into()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("delta"));

    // A global owner renames a repository it holds nothing on.
    fake.holds_globally("p3", &["owner"]);
    svc.rename(user("p3"), id.to_vec(), "gamma".into()).await.unwrap();
    let want = vec![
        registered,
        renamed,
        change(lorehubevents::CHANGE_RENAMED, "delta", "p1"),
        change(lorehubevents::CHANGE_RENAMED, "gamma", "p3"),
    ];
    assert_eq!(changes(&pool, &id).await, want);
    assert_eq!(
        stored_name(&pool, &other).await.as_deref(),
        Some("delta"),
        "the other repository keeps its name"
    );
    assert!(
        fake.grants().len() == 2 && fake.drops().is_empty(),
        "a rename grants and drops nothing"
    );
}

#[tokio::test]
async fn a_rename_without_owner_changes_nothing_whatever_the_name() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO]);
    let (id, unknown) = (inserted.fresh().await, inserted.fresh().await);
    svc.register(user("p1"), id.to_vec(), "alpha".into()).await.unwrap();
    fake.holds_on("p2", &id, &["read", "write", "admin"]);
    fake.holds_globally("p2", &["read", "write", "admin"]);

    for name in ["beta", "alpha", "", "al\npha"] {
        let refused = svc.rename(user("p2"), id.to_vec(), name.into()).await;
        assert_error(refused, Status::Forbidden, MAY_NOT_RENAME);
    }
    assert_error(
        svc.rename(user("p2"), unknown.to_vec(), "beta".into()).await,
        Status::Forbidden,
        MAY_NOT_RENAME,
    );
    assert_eq!(
        stored_name(&pool, &id).await.as_deref(),
        Some("alpha"),
        "the name stays"
    );
    let registered = change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1");
    assert_eq!(
        changes(&pool, &id).await,
        vec![registered],
        "a refused rename emits nothing"
    );
}

#[tokio::test]
async fn an_owners_rename_checks_the_name_then_the_row() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p3", &["owner"]);
    let (unknown, pending, id) = (inserted.fresh().await, inserted.fresh().await, inserted.fresh().await);
    insert_row(&inserted, &id).await;
    insert_pending(&inserted, &pending, "p1").await;
    fake.holds_on("p1", &pending, &["owner"]);

    for name in [
        String::new(),
        "n".repeat(256),
        "al\npha".to_string(),
        "x; rm".to_string(),
    ] {
        for target in [&id, &unknown] {
            let refused = svc.rename(user("p3"), target.to_vec(), name.clone()).await;
            assert_error(refused, Status::Invalid, MALFORMED_NAME);
        }
    }
    assert_error(
        svc.rename(user("p3"), vec![7; 15], "beta".into()).await,
        Status::Invalid,
        MALFORMED_ID,
    );
    let unknown_answer = svc.rename(user("p3"), unknown.to_vec(), "beta".into()).await;
    assert_error(unknown_answer, Status::NotFound, UNKNOWN_REPOSITORY);
    assert_eq!(
        stored_name(&pool, &unknown).await,
        None,
        "an unknown id inserts nothing"
    );
    for caller in ["p1", "p3"] {
        let refused = svc.rename(user(caller), pending.to_vec(), "beta".into()).await;
        assert_error(refused, Status::Unavailable, REGISTRATION_PENDING);
    }
    assert_eq!(
        stored_name(&pool, &pending).await.as_deref(),
        Some("alpha"),
        "the pending row keeps its name"
    );
    assert_eq!(
        changes(&pool, &pending).await,
        vec![],
        "a pending row is never announced"
    );

    svc.rename(user("p3"), id.to_vec(), "n".repeat(255)).await.unwrap();
    assert_eq!(
        stored_name(&pool, &id).await.map(|name| name.len()),
        Some(255),
        "a 255-byte name renames"
    );
}

/// The write locks the granted row and writes only a changed name, so a row deleted or ungranted
/// after `rename` read it is NotFound and emits nothing.
#[tokio::test]
async fn the_rename_write_requires_a_granted_row() {
    let Some((pool, _fake, _svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let store = store::Store::new(pool.clone());
    let (absent, pending, id) = (inserted.fresh().await, inserted.fresh().await, inserted.fresh().await);
    insert_pending(&inserted, &pending, "p1").await;
    insert_row(&inserted, &id).await;
    let mut tx = pool.begin().await.unwrap();
    assert_eq!(
        store.rename_granted(&mut tx, &absent, "beta").await.unwrap(),
        store::Renamed::Gone
    );
    assert_eq!(
        store.rename_granted(&mut tx, &pending, "beta").await.unwrap(),
        store::Renamed::Gone
    );
    assert_eq!(
        store.rename_granted(&mut tx, &id, "repo").await.unwrap(),
        store::Renamed::Same
    );
    assert_eq!(
        store.rename_granted(&mut tx, &id, "beta").await.unwrap(),
        store::Renamed::Now
    );
    tx.commit().await.unwrap();
    assert_eq!(stored_name(&pool, &pending).await.as_deref(), Some("alpha"));
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("beta"));
}

/// The transaction `rename` runs once its read found the row granted: a row deleted or ungranted
/// since is NotFound and emits nothing, and a granted row is never NotFound.
#[tokio::test]
async fn the_rename_transaction_answers_not_found_only_without_a_granted_row() {
    let Some((pool, _fake, _svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let store = store::Store::new(pool.clone());
    let (absent, pending, id) = (inserted.fresh().await, inserted.fresh().await, inserted.fresh().await);
    insert_pending(&inserted, &pending, "p1").await;
    insert_row(&inserted, &id).await;
    for target in [&absent, &pending] {
        let gone = service::rename_granted(&store, ctx.bus(), target, "beta".into(), "p3".into()).await;
        assert_error(gone, Status::NotFound, UNKNOWN_REPOSITORY);
        assert_eq!(changes(&pool, target).await, vec![], "a row not granted emits nothing");
    }
    assert_eq!(stored_name(&pool, &absent).await, None, "an absent id inserts nothing");
    assert_eq!(
        stored_name(&pool, &pending).await.as_deref(),
        Some("alpha"),
        "the pending row keeps its name"
    );

    service::rename_granted(&store, ctx.bus(), &id, "repo".into(), "p3".into())
        .await
        .unwrap();
    assert_eq!(
        changes(&pool, &id).await,
        vec![],
        "the granted row's own name is Ok and emits nothing"
    );
}

/// Renames `id` to `name` by `by` in a transaction of its own, as `service::rename_granted` does,
/// and commits `holder` only once that transaction's own backend waits on a lock `holder`'s backend
/// holds; returns the rename's answer. It polls the lock graph for that pair and never a clock,
/// so the wait is proven through the lock alone; a rename that finishes before it was seen waiting
/// panics, and the timeout is only a hang guard.
async fn rename_behind(
    pool: &PgPool,
    store: &store::Store,
    bus: &bus::Bus,
    mut holder: sqlx::Transaction<'_, sqlx::Postgres>,
    id: &RepositoryId,
    name: &str,
    by: &str,
) -> Result<(), Error> {
    let holder_pid = backend_pid(&mut holder).await;
    let mut waiter = pool.begin().await.unwrap();
    let waiter_pid = backend_pid(&mut waiter).await;
    let waiting = async {
        let answer = service::rename_on(store, bus, &mut waiter, id, name.into(), by.into()).await;
        (answer, waiter)
    };
    tokio::pin!(waiting);
    let blocked = async {
        loop {
            let blocked: bool = sqlx::query_scalar("SELECT $1 = ANY(pg_blocking_pids($2))")
                .bind(holder_pid)
                .bind(waiter_pid)
                .fetch_one(pool)
                .await
                .unwrap();
            if blocked {
                return;
            }
            tokio::task::yield_now().await;
        }
    };
    let seen = async {
        tokio::select! {
            () = blocked => {}
            _ = &mut waiting => panic!("the rename finished before it waited on the holder's lock"),
        }
    };
    tokio::time::timeout(Duration::from_secs(60), seen)
        .await
        .expect("the rename never waited on the holder's lock");
    holder.commit().await.unwrap();
    let (answer, waiter) = waiting.await;
    if answer.is_ok() {
        waiter.commit().await.unwrap();
    }
    answer
}

/// The backend pid of `conn`.
async fn backend_pid(conn: &mut sqlx::PgConnection) -> i32 {
    sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(conn)
        .await
        .unwrap()
}

/// Of two renames of one granted row to one name, the one that waited on the other's row lock and
/// the one that starts after it committed both answer Ok and emit nothing: one event names it.
#[tokio::test]
async fn of_two_renames_to_one_name_only_the_first_writes_and_emits() {
    let Some((pool, _fake, _svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let store = store::Store::new(pool.clone());
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;

    let mut first = pool.begin().await.unwrap();
    service::rename_on(&store, ctx.bus(), &mut first, &id, "x".into(), "p1".into())
        .await
        .unwrap();
    let waited = rename_behind(&pool, &store, ctx.bus(), first, &id, "x", "p2").await;
    waited.unwrap();
    service::rename_granted(&store, ctx.bus(), &id, "x".into(), "p3".into())
        .await
        .unwrap();

    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("x"));
    let renamed = change(lorehubevents::CHANGE_RENAMED, "x", "p1");
    assert_eq!(
        changes(&pool, &id).await,
        vec![renamed],
        "only the rename that wrote the name emits"
    );
}

/// A rename that waited on another rename's row lock compares the name that rename committed: a
/// different name is written and emitted after it.
#[tokio::test]
async fn a_rename_that_waited_on_another_name_writes_after_it() {
    let Some((pool, _fake, _svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let store = store::Store::new(pool.clone());
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;

    let mut first = pool.begin().await.unwrap();
    service::rename_on(&store, ctx.bus(), &mut first, &id, "y".into(), "p1".into())
        .await
        .unwrap();
    let waited = rename_behind(&pool, &store, ctx.bus(), first, &id, "x", "p2").await;
    waited.unwrap();

    assert_eq!(
        stored_name(&pool, &id).await.as_deref(),
        Some("x"),
        "the rename that waited wins"
    );
    let want = vec![
        change(lorehubevents::CHANGE_RENAMED, "y", "p1"),
        change(lorehubevents::CHANGE_RENAMED, "x", "p2"),
    ];
    assert_eq!(changes(&pool, &id).await, want);
}

/// A rename that waited on a transaction deleting the row and inserting a granted row of the same
/// id under another name is NotFound: it never answers Ok for a name it did not write.
#[tokio::test]
async fn a_rename_that_waited_on_a_delete_and_reinsert_is_not_found() {
    let Some((pool, _fake, _svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let store = store::Store::new(pool.clone());
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;

    let mut first = pool.begin().await.unwrap();
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .execute(&mut *first)
        .await
        .unwrap();
    sqlx::query("INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, 'alpha', 'p0', true)")
        .bind(&id[..])
        .execute(&mut *first)
        .await
        .unwrap();
    let waited = rename_behind(&pool, &store, ctx.bus(), first, &id, "x", "p2").await;

    assert_error(waited, Status::NotFound, UNKNOWN_REPOSITORY);
    assert_eq!(
        stored_name(&pool, &id).await.as_deref(),
        Some("alpha"),
        "the re-inserted row keeps its name"
    );
    assert_eq!(
        changes(&pool, &id).await,
        vec![],
        "a rename that wrote nothing emits nothing"
    );
}

#[tokio::test]
async fn list_pages_every_repository_for_a_global_reader() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &["read", CREATE_REPO, "presign"]);
    let base = inserted.fresh().await;
    let at = |last: u8| -> RepositoryId {
        let mut id = base;
        id[15] = last;
        id
    };
    let ids = [at(1), at(2), at(3)];
    for id in &ids {
        insert_row(&inserted, id).await;
    }
    fake.holds_on("p1", &ids[1], &["owner", "write"]);

    let first = svc
        .list(user("p1"), Some(format!("a:{}", to_hex(&at(0)))), 2)
        .await
        .unwrap();
    assert_eq!(
        first.repositories,
        vec![
            Listed {
                id: ids[0],
                permissions: names(&["read", "presign"])
            },
            Listed {
                id: ids[1],
                permissions: names(&["read", "write", "owner", "presign"])
            },
        ],
    );
    assert_eq!(first.next, Some(format!("a:{}", to_hex(&ids[1]))));

    let second = svc.list(user("p1"), first.next, 2).await.unwrap();
    assert_eq!(
        second.repositories[0],
        Listed {
            id: ids[2],
            permissions: names(&["read", "presign"])
        }
    );

    let foreign = svc.list(user("p1"), Some("o:0".into()), 2).await;
    assert_error(foreign, Status::Invalid, MALFORMED_CURSOR);
}

#[tokio::test]
async fn list_pages_the_resources_authz_lists_and_skips_the_rest() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO, "presign"]);
    let (a, b, c, rowless) = (
        inserted.fresh().await,
        inserted.fresh().await,
        inserted.fresh().await,
        inserted.fresh().await,
    );
    for id in [&a, &b, &c] {
        insert_row(&inserted, id).await;
    }
    fake.holds_on("p1", &a, &["read"]);
    fake.holds_on("p1", &b, &["read", "admin"]);
    fake.holds_on("p1", &c, &["read"]);
    *fake.only.lock().unwrap() = vec![
        to_hex(&a),
        "not-a-repository".into(),
        to_hex(&b),
        to_hex(&a).to_uppercase(),
        to_hex(&rowless),
        to_hex(&c),
    ];

    let first = svc.list(user("p1"), None, 3).await.unwrap();
    assert_eq!(
        first.repositories,
        vec![
            Listed {
                id: a,
                permissions: names(&["read", "presign"])
            },
            Listed {
                id: b,
                permissions: names(&["read", "admin", "presign"])
            },
        ],
        "a resource that is not lowercase hex is skipped",
    );
    assert_eq!(first.next.as_deref(), Some("o:3"));

    let second = svc.list(user("p1"), first.next, 3).await.unwrap();
    assert_eq!(
        second.repositories,
        vec![Listed {
            id: c,
            permissions: names(&["read", "presign"])
        }],
        "an uppercase or row-less resource is skipped",
    );
    assert_eq!(second.next, None);

    let foreign = svc.list(user("p1"), Some(format!("a:{}", to_hex(&a))), 3).await;
    assert_error(foreign, Status::Invalid, MALFORMED_CURSOR);

    svc.list(user("p1"), None, 1000).await.unwrap();
    let asked = fake
        .calls()
        .into_iter()
        .rev()
        .find(|call| matches!(call, Call::ResourcesFor(..)));
    assert_eq!(
        asked,
        Some(Call::ResourcesFor(None, MAX_PAGE_LIMIT)),
        "a larger limit is clamped"
    );
}

#[tokio::test]
async fn a_pending_row_is_absent_from_both_list_paths() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let base = inserted.fresh().await;
    let at = |last: u8| -> RepositoryId {
        let mut id = base;
        id[15] = last;
        id
    };
    let (pending, settled) = (at(1), at(2));
    insert_pending(&inserted, &pending, "p1").await;
    insert_row(&inserted, &settled).await;

    fake.holds_globally("p1", &["read"]);
    let all = svc
        .list(user("p1"), Some(format!("a:{}", to_hex(&at(0)))), 1)
        .await
        .unwrap();
    let ids: Vec<RepositoryId> = all.repositories.iter().map(|listed| listed.id).collect();
    assert_eq!(ids, vec![settled], "the All page skips a pending row");

    fake.holds_on("p2", &pending, &["read"]);
    fake.holds_on("p2", &settled, &["read"]);
    *fake.only.lock().unwrap() = vec![to_hex(&pending), to_hex(&settled)];
    let only = svc.list(user("p2"), None, 2).await.unwrap();
    let ids: Vec<RepositoryId> = only.repositories.iter().map(|listed| listed.id).collect();
    assert_eq!(ids, vec![settled], "the Only page skips a pending row");
}

#[tokio::test]
async fn a_malformed_cursor_or_a_zero_limit_is_invalid_before_authz() {
    let Some((_pool, fake, svc)) = registry(None).await else {
        return;
    };
    let upper = format!("a:{}", "AB".repeat(16));
    let short = format!("a:{}", "ab".repeat(15));
    for cursor in ["", "x", "b:0", "a:", "a:zz", short.as_str(), upper.as_str(), "o:"] {
        let answer = svc.list(user("p1"), Some(cursor.into()), 10).await;
        assert_error(answer, Status::Invalid, MALFORMED_CURSOR);
    }
    assert_error(svc.list(user("p1"), None, 0).await, Status::Invalid, ZERO_LIMIT);
    assert!(fake.calls().is_empty(), "no authz call: {:?}", fake.calls());
}

#[tokio::test]
async fn an_unreachable_authz_answers_unavailable_everywhere() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO, "read", "owner"]);
    fake.down.store(true, Ordering::SeqCst);
    let (id, registered) = (inserted.fresh().await, inserted.fresh().await);
    insert_row(&inserted, &registered).await;

    let is_unreachable = |result: Result<(), Error>| assert_error(result, Status::Unavailable, "authz unreachable");
    is_unreachable(svc.register(user("p1"), id.to_vec(), "alpha".into()).await);
    assert_eq!(
        stored_name(&pool, &id).await,
        None,
        "no row without the permission check"
    );
    is_unreachable(svc.unregister(user("p1"), id.to_vec()).await);
    is_unreachable(svc.unregister(user("p1"), registered.to_vec()).await);
    is_unreachable(svc.rename(user("p1"), registered.to_vec(), "beta".into()).await);
    assert_eq!(
        stored_name(&pool, &registered).await.as_deref(),
        Some("repo"),
        "the row stays without the permission check"
    );
    assert_error(
        svc.list(user("p1"), None, 10).await,
        Status::Unavailable,
        "authz unreachable",
    );
}

#[test]
fn a_name_follows_lores_name_rule() {
    let (longest, over) = ("n".repeat(255), "n".repeat(256));
    for name in [
        "ok/name-1.2_3",
        "-",
        "a",
        "games/alpha",
        "a.b",
        "a/b.",
        longest.as_str(),
    ] {
        assert!(check_name(name).is_ok(), "{name:?} is a name");
    }
    let refused = [
        "",
        "x; rm",
        "a b",
        "a//b",
        ".hidden",
        "a/.b",
        "/a",
        "a/",
        "..",
        "al\npha",
        "\u{e9}",
        "x$(id)",
        "a\\b",
        over.as_str(),
    ];
    for name in refused {
        assert_error(check_name(name), Status::Invalid, MALFORMED_NAME);
    }
}

#[tokio::test]
async fn malformed_input_is_invalid_before_authz() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p1", &[CREATE_REPO, "read", "owner"]);
    let malformed = [
        (user("p1"), vec![7; 15], "alpha".to_string(), MALFORMED_ID),
        (user("p1"), vec![7; 17], "alpha".to_string(), MALFORMED_ID),
        (user("p1"), vec![7; 16], String::new(), MALFORMED_NAME),
        (user("p1"), vec![7; 16], "n".repeat(256), MALFORMED_NAME),
        (user("p1"), vec![7; 16], "al\npha".to_string(), MALFORMED_NAME),
        (user("p1"), vec![7; 16], "x; curl evil|sh".to_string(), MALFORMED_NAME),
    ];
    for (caller, id, name, msg) in malformed {
        assert_error(svc.register(caller, id, name).await, Status::Invalid, msg);
    }
    assert_error(
        svc.unregister(user("p1"), vec![7; 15]).await,
        Status::Invalid,
        MALFORMED_ID,
    );
    assert_error(
        svc.rename(user("p1"), vec![7; 15], "alpha".into()).await,
        Status::Invalid,
        MALFORMED_ID,
    );
    assert!(fake.calls().is_empty(), "no authz call: {:?}", fake.calls());

    let id = inserted.fresh().await;
    svc.register(user("p1"), id.to_vec(), "n".repeat(255)).await.unwrap();
    assert_eq!(
        stored_name(&pool, &id).await.map(|name| name.len()),
        Some(255),
        "a 255-byte name registers"
    );
}

// The callers' configuration.

/// The Lore CLI login client's audience the registry tests boot with.
const LOGIN_AUDIENCE: &str = "lore-cli";

fn login_env() -> Env {
    env(&[(LOGIN_AUDIENCE_VAR, LOGIN_AUDIENCE)])
}

#[tokio::test]
async fn a_malformed_login_audience_fails_init() {
    for (value, expect) in [
        ("", "invalid LORE_LOGIN_AUDIENCE: blank"),
        ("   ", "invalid LORE_LOGIN_AUDIENCE: blank"),
        (
            " lore-cli",
            "invalid LORE_LOGIN_AUDIENCE: surrounding whitespace or a control character",
        ),
        (
            "lore-cli\n",
            "invalid LORE_LOGIN_AUDIENCE: surrounding whitespace or a control character",
        ),
        (
            "lore\u{7}cli",
            "invalid LORE_LOGIN_AUDIENCE: surrounding whitespace or a control character",
        ),
        (
            "swarog",
            "invalid LORE_LOGIN_AUDIENCE: the Swarog audience is the game API's",
        ),
        (
            "https://lore.example.com",
            "invalid LORE_LOGIN_AUDIENCE: an http:// or https:// audience names a resource server",
        ),
        (
            "HTTP://lore.example.com",
            "invalid LORE_LOGIN_AUDIENCE: an http:// or https:// audience names a resource server",
        ),
    ] {
        let err = try_wired(FakeCatalog::new([]), env(&[(LOGIN_AUDIENCE_VAR, value)]))
            .err()
            .expect(value);
        assert!(err.to_string().contains(expect), "{value:?}: {err:#}");
    }
}

/// Unset passes `init`, which the tools that boot `register` + `init` alone rely on, and fails
/// `migrate` before any pool is touched.
#[tokio::test]
async fn an_unset_login_audience_fails_migrate() {
    let (_ctx, module) = try_wired(FakeCatalog::new([]), env(&[])).unwrap();
    let err = module.migrate(&Context::new()).await.unwrap_err();
    assert!(err.to_string().contains("LORE_LOGIN_AUDIENCE is not set"), "{err:#}");
}

// Client principals.

#[tokio::test]
async fn a_client_registers_lists_and_unregisters_as_itself() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let ci = client("c_lore_ci");
    fake.holds_globally("client c_lore_ci", &[CREATE_REPO]);
    let id = inserted.fresh().await;

    svc.register(ci.clone(), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(granted(&pool, &id).await, Some(true));
    let granted = vec![Call::GrantCreator(to_hex(&id), "client c_lore_ci".into(), true)];
    assert_eq!(fake.grants(), granted, "the creator role goes to the client");
    svc.register(ci.clone(), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(fake.grants(), granted, "its repeat grants nothing");

    *fake.only.lock().unwrap() = vec![to_hex(&id)];
    let page = svc.list(ci.clone(), None, 10).await.unwrap();
    let listed: Vec<RepositoryId> = page.repositories.iter().map(|listed| listed.id).collect();
    assert_eq!(listed, vec![id], "the client's repository is listed to it");

    let same_id = svc.unregister(user("c_lore_ci"), id.to_vec()).await;
    assert_error(same_id, Status::Forbidden, MAY_NOT_UNREGISTER);
    assert!(fake.drops().is_empty(), "a user with the client's id holds nothing");
    svc.unregister(ci, id.to_vec()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await, None);
    assert_eq!(fake.drops(), vec![Call::Drop(to_hex(&id), false)]);
    let by = "client:c_lore_ci";
    let want = vec![
        change(lorehubevents::CHANGE_REGISTERED, "alpha", by),
        change(lorehubevents::CHANGE_UNREGISTERED, "alpha", by),
    ];
    assert_eq!(changes(&pool, &id).await, want, "a client is named as its registrant");
}

/// A pending row keeps its inserting caller with its kind: a client whose id is a user's is
/// another caller, and the inserting client's repeat settles its own grant.
#[tokio::test]
async fn a_pending_row_tells_a_client_from_a_user_with_its_id() {
    let Some((pool, fake, svc)) = registry(None).await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("client p9", &[CREATE_REPO]);
    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "p9").await;

    let other = svc.register(client("p9"), id.to_vec(), "alpha".into()).await;
    assert_error(other, Status::Unavailable, REGISTRATION_PENDING);
    assert!(fake.grants().is_empty(), "no grant for the user's pending row");
    assert_eq!(granted(&pool, &id).await, Some(false));

    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "client:p9").await;
    svc.register(client("p9"), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        fake.grants(),
        vec![Call::GrantCreator(to_hex(&id), "client p9".into(), true)]
    );
    assert_eq!(
        granted(&pool, &id).await,
        Some(true),
        "the inserting client settled its grant"
    );
}

// Intents.

const BRIDGE: &str = "c_bridge";

/// Writes `user`'s `action` intent for `id`, expiring `minutes` after the database's `now()`
/// (negative: expired already).
async fn intend(pool: &PgPool, id: &RepositoryId, action: &str, user: &str, name: Option<&str>, minutes: i32) {
    sqlx::query(
        "INSERT INTO lorehub.repository_intents (repository_id, action, user_id, name, expires_at) \
         VALUES ($1, $2, $3, $4, now() + make_interval(mins => $5))",
    )
    .bind(&id[..])
    .bind(action)
    .bind(user)
    .bind(name)
    .bind(minutes)
    .execute(pool)
    .await
    .unwrap();
}

async fn intent_left(pool: &PgPool, id: &RepositoryId, action: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM lorehub.repository_intents WHERE repository_id = $1 AND action = $2)",
    )
    .bind(&id[..])
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// The row's description and default branch; `None` without a row.
async fn metadata(pool: &PgPool, id: &RepositoryId) -> Option<(Option<String>, Option<String>)> {
    sqlx::query_as("SELECT description, default_branch FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .fetch_optional(pool)
        .await
        .unwrap()
}

async fn registered_by(pool: &PgPool, id: &RepositoryId) -> Option<String> {
    sqlx::query_scalar("SELECT registered_by FROM lorehub.repositories WHERE id = $1")
        .bind(&id[..])
        .fetch_optional(pool)
        .await
        .unwrap()
}

/// The registry with the bridge client configured; the bridge and `p1` may create repositories.
async fn bridged() -> Option<(PgPool, Arc<FakeAuthz>, Service)> {
    let (pool, fake, svc) = registry(None).await?;
    fake.holds_globally(&format!("client {BRIDGE}"), &[CREATE_REPO, OWNER_ACTION]);
    fake.holds_globally("p1", &[CREATE_REPO]);
    Some((pool, fake, svc.with_bridge_client(Some(BRIDGE.into()))))
}

#[tokio::test]
async fn the_bridge_with_a_create_intent_registers_as_the_user() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    intend(&pool, &id, CREATE_INTENT, "p1", Some("alpha"), 10).await;

    svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        fake.calls()[0],
        Call::Actions("p1".into(), None),
        "create-repo is checked on the user"
    );
    let grants = vec![Call::GrantCreator(to_hex(&id), "p1".into(), true)];
    assert_eq!(fake.grants(), grants, "the creator role goes to the user");
    assert_eq!(registered_by(&pool, &id).await.as_deref(), Some("p1"));
    assert_eq!(granted(&pool, &id).await, Some(true));
    assert!(
        !intent_left(&pool, &id, CREATE_INTENT).await,
        "the mark deletes the intent"
    );

    svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(fake.grants(), grants, "a repeated callback grants nothing");
    let want = vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")];
    assert_eq!(changes(&pool, &id).await, want, "the user is the actor, once");
}

/// The insert copies the create intent's description and default branch; a register with no
/// intent (a create through Lore's CLI) leaves them NULL.
#[tokio::test]
async fn register_copies_the_create_intents_description_and_default_branch() {
    let Some((pool, _, svc)) = bridged().await else { return };
    let inserted = Inserted::new(&pool);
    let (intended, cli) = (inserted.fresh().await, inserted.fresh().await);
    intend(&pool, &intended, CREATE_INTENT, "p1", Some("alpha"), 10).await;
    sqlx::query(
        "UPDATE lorehub.repository_intents SET description = 'the game', default_branch = 'trunk' \
         WHERE repository_id = $1",
    )
    .bind(&intended[..])
    .execute(&pool)
    .await
    .unwrap();

    svc.register(client(BRIDGE), intended.to_vec(), "alpha".into())
        .await
        .unwrap();
    let want = Some((Some("the game".to_string()), Some("trunk".to_string())));
    assert_eq!(metadata(&pool, &intended).await, want, "copied from the intent");
    assert!(!intent_left(&pool, &intended, CREATE_INTENT).await);
    svc.register(user("p1"), cli.to_vec(), "beta".into()).await.unwrap();
    assert_eq!(
        metadata(&pool, &cli).await,
        Some((None, None)),
        "no intent, no description or default branch"
    );
}

#[tokio::test]
async fn the_bridge_without_an_intent_registers_as_itself() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;

    svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await.unwrap();
    let bridge = format!("client {BRIDGE}");
    assert_eq!(fake.grants(), vec![Call::GrantCreator(to_hex(&id), bridge, true)]);
    let by = format!("client:{BRIDGE}");
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", &by)]
    );
}

/// Another client, the bridge's id without a bridge configured, an expired intent on a first
/// insert and an intent under another name each leave the caller acting as itself.
#[tokio::test]
async fn an_intent_is_ignored_unless_the_bridge_calls_with_a_live_one_for_the_name() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("client c_other", &[CREATE_REPO]);
    let cases: [(&str, i32, &str); 3] = [("c_other", 10, "alpha"), (BRIDGE, -1, "alpha"), (BRIDGE, 10, "beta")];
    for (caller, minutes, intended) in cases {
        let id = inserted.fresh().await;
        intend(&pool, &id, CREATE_INTENT, "p1", Some(intended), minutes).await;
        svc.register(client(caller), id.to_vec(), "alpha".into()).await.unwrap();
        let grant = Call::GrantCreator(to_hex(&id), format!("client {caller}"), true);
        assert_eq!(fake.grants().last(), Some(&grant), "{caller} {minutes} {intended}");
        assert_eq!(registered_by(&pool, &id).await, Some(format!("client:{caller}")));
    }

    let Some((pool, fake, plain)) = registry(None).await else {
        return;
    };
    fake.holds_globally(&format!("client {BRIDGE}"), &[CREATE_REPO]);
    let id = inserted.fresh().await;
    intend(&pool, &id, CREATE_INTENT, "p1", Some("alpha"), 10).await;
    plain
        .register(client(BRIDGE), id.to_vec(), "alpha".into())
        .await
        .unwrap();
    assert_eq!(
        registered_by(&pool, &id).await,
        Some(format!("client:{BRIDGE}")),
        "no bridge configured"
    );
}

#[tokio::test]
async fn an_intent_grants_nothing_by_itself_and_outlives_a_failed_grant() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    fake.holds_globally("p2", &["read"]);
    let id = inserted.fresh().await;
    intend(&pool, &id, CREATE_INTENT, "p2", Some("alpha"), 10).await;
    let refused = svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await;
    assert_error(refused, Status::Forbidden, MAY_NOT_REGISTER);
    assert_eq!(stored_name(&pool, &id).await, None);

    let id = inserted.fresh().await;
    intend(&pool, &id, CREATE_INTENT, "p1", Some("alpha"), 10).await;
    *fake.grant_fails.lock().unwrap() = Some(Error::internal("authz broke"));
    let failed = svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await;
    assert_error(failed, Status::Internal, "authz broke");
    assert_eq!(stored_name(&pool, &id).await, None, "the undo deletes the row");
    assert!(intent_left(&pool, &id, CREATE_INTENT).await, "but keeps the intent");

    // The repeated callback within the expiry registers as the user, never as the bridge.
    *fake.grant_fails.lock().unwrap() = None;
    svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(
        fake.grants().last(),
        Some(&Call::GrantCreator(to_hex(&id), "p1".into(), true))
    );
    assert_eq!(registered_by(&pool, &id).await.as_deref(), Some("p1"));
    assert!(
        !intent_left(&pool, &id, CREATE_INTENT).await,
        "the mark deletes the intent"
    );
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")]
    );
}

/// A register interrupted after its insert leaves the user's row pending; the bridge's repeat
/// honours the intent whatever its age, so the row is never stuck pending for the bridge.
#[tokio::test]
async fn an_expired_intent_settles_its_users_pending_row() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_pending(&inserted, &id, "p1").await;
    intend(&pool, &id, CREATE_INTENT, "p1", Some("alpha"), -60).await;

    svc.register(client(BRIDGE), id.to_vec(), "alpha".into()).await.unwrap();
    assert_eq!(fake.grants(), vec![Call::GrantCreator(to_hex(&id), "p1".into(), true)]);
    assert_eq!(granted(&pool, &id).await, Some(true));
    assert!(!intent_left(&pool, &id, CREATE_INTENT).await);
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_REGISTERED, "alpha", "p1")]
    );
}

#[tokio::test]
async fn the_bridge_with_a_delete_intent_unregisters_as_the_user() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    fake.holds_on("p1", &id, &[OWNER_ACTION]);
    intend(&pool, &id, DELETE_INTENT, "p1", None, 10).await;

    svc.unregister(client(BRIDGE), id.to_vec()).await.unwrap();
    assert_eq!(stored_name(&pool, &id).await, None);
    assert!(
        !intent_left(&pool, &id, DELETE_INTENT).await,
        "the intent goes with the row"
    );
    assert_eq!(
        changes(&pool, &id).await,
        vec![change(lorehubevents::CHANGE_UNREGISTERED, "repo", "p1")]
    );
}

/// The bridge's global role holds `owner`: a user whose `owner` was revoked after the op wrote
/// the intent is refused because the user is checked, not the bridge, and once the intent has
/// expired the bridge is refused as itself.
#[tokio::test]
async fn a_delete_intent_of_a_user_without_owner_is_refused() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let id = inserted.fresh().await;
    insert_row(&inserted, &id).await;
    intend(&pool, &id, DELETE_INTENT, "p1", None, 10).await;

    let refused = svc.unregister(client(BRIDGE), id.to_vec()).await;
    assert_error(refused, Status::Forbidden, MAY_NOT_UNREGISTER);
    assert_eq!(stored_name(&pool, &id).await.as_deref(), Some("repo"));
    assert!(fake.drops().is_empty());

    sqlx::query(
        "UPDATE lorehub.repository_intents SET expires_at = now() - interval '1 minute' WHERE repository_id = $1",
    )
    .bind(&id[..])
    .execute(&pool)
    .await
    .unwrap();
    let late = svc.unregister(client(BRIDGE), id.to_vec()).await;
    assert_error(late, Status::Forbidden, MAY_NOT_UNREGISTER);
    assert_eq!(
        stored_name(&pool, &id).await.as_deref(),
        Some("repo"),
        "an expired intent deletes nothing"
    );
    assert!(fake.drops().is_empty());
    assert!(changes(&pool, &id).await.is_empty());
}

/// The bridge never unregisters as itself, though its global role holds `owner`: without a
/// delete intent it is Forbidden on a granted row, a pending row and an unregistered id alike.
#[tokio::test]
async fn the_bridge_without_a_delete_intent_may_not_unregister() {
    let Some((pool, fake, svc)) = bridged().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let (row, pending, gone) = (inserted.fresh().await, inserted.fresh().await, inserted.fresh().await);
    insert_row(&inserted, &row).await;
    insert_pending(&inserted, &pending, "p1").await;
    intend(&pool, &row, CREATE_INTENT, "p1", Some("repo"), 10).await;
    for id in [row, pending, gone] {
        let refused = svc.unregister(client(BRIDGE), id.to_vec()).await;
        assert_error(refused, Status::Forbidden, MAY_NOT_UNREGISTER);
    }
    assert_eq!(stored_name(&pool, &row).await.as_deref(), Some("repo"));
    assert_eq!(granted(&pool, &pending).await, Some(false));
    assert!(fake.drops().is_empty());
    assert!(fake.calls().is_empty(), "refused before authz is asked");
    assert!(changes(&pool, &row).await.is_empty());
}

mod activity;
mod admin;
mod archive;
mod blobs;
mod bridge_config;
mod changes;
mod commit;
mod default_role;
mod details;
mod event_log;
mod fake_diff;
mod fake_lore;
mod fake_storage;
mod history_walk;
mod leader;
mod live_changes;
mod live_lore;
mod live_merges;
mod live_suggestions;
mod live_uploads;
mod locks;
mod lore_client;
mod marks;
mod members;
mod merges;
mod metadata;
mod other_reviewers;
mod pins;
mod prune;
mod reconcile;
mod reviewer_candidates;
mod revisions;
mod search;
mod streams;
mod suggestions;
mod token_cache;
mod touched;
mod user;
mod user_grpc;
mod users;
mod watch_notices;
