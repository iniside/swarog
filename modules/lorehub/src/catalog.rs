//! The `lorehub` resource kind and, when configured, its resource server: declared with authz from
//! `start`, the kind first, each retried until authz accepts it.

use std::ffi::OsString;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use authzapi::{AuthzCatalog, ResourceServer, RoleDecl};
use opsapi::{Error, Status};

use crate::service::{CREATE_REPO, READ, SET_PROTECTED};
use lorehubapi::{ADMIN_ACTION, OWNER_ACTION, REVIEW_ACTION};

pub(crate) const KIND: &str = lorehubapi::AUTHZ_KIND;
pub(crate) const OWNER: &str = "lorehub";
pub(crate) const ACTIONS: [&str; 11] = [
    READ,
    "write",
    OWNER_ACTION,
    ADMIN_ACTION,
    "migrate",
    "push-protected",
    "obliterate",
    "presign",
    CREATE_REPO,
    SET_PROTECTED,
    REVIEW_ACTION,
];

/// The preset roles lorehub declares with its kind, each with the actions it holds: `viewer` reads,
/// `reviewer` also reviews merge requests without writing, `developer` reads, writes and reviews, so
/// every role holding write also holds review, `lead` also pushes to protected branches, `admin` also owns, administers, migrates, obliterates and sets or
/// clears a branch's protection. A repository's creator holds authz's own creator role instead.
pub(crate) const PRESET_ROLES: [(&str, &[&str]); 5] = [
    ("viewer", &[READ, "presign"]),
    ("reviewer", &[READ, "presign", REVIEW_ACTION]),
    ("developer", &[READ, "presign", "write", REVIEW_ACTION]),
    ("lead", &[READ, "presign", "write", REVIEW_ACTION, "push-protected"]),
    (
        "admin",
        &[
            READ,
            "presign",
            "write",
            REVIEW_ACTION,
            "push-protected",
            OWNER_ACTION,
            ADMIN_ACTION,
            "migrate",
            "obliterate",
            SET_PROTECTED,
        ],
    ),
];
/// The global role that only lets its holder register repositories (`create-repo`).
pub(crate) const REPO_CREATOR_ROLE: &str = "repo-creator";
/// The role that makes a repository public: the anonymous client holds it there. Its own role, so
/// editing `viewer` never widens anonymous access; the admin refuses Make public while it holds any
/// action beyond [`PUBLIC_ACTIONS`].
pub(crate) const PUBLIC_ROLE: &str = "public-viewer";
/// The actions [`PUBLIC_ROLE`] is declared with, all an anonymous visitor may ever hold.
pub(crate) const PUBLIC_ACTIONS: [&str; 2] = [READ, "presign"];

/// The roles lorehub declares: [`PRESET_ROLES`], [`REPO_CREATOR_ROLE`] and [`PUBLIC_ROLE`].
pub(crate) fn role_decls() -> Vec<RoleDecl> {
    let role = |name: &str, actions: &[&str]| RoleDecl {
        name: name.to_string(),
        actions: actions.iter().map(|action| action.to_string()).collect(),
    };
    let mut roles: Vec<RoleDecl> = PRESET_ROLES.iter().map(|(name, actions)| role(name, actions)).collect();
    roles.push(role(REPO_CREATOR_ROLE, &[CREATE_REPO]));
    roles.push(role(PUBLIC_ROLE, &PUBLIC_ACTIONS));
    roles
}

/// The `/readyz` check that is red until the kind and its roles are declared.
pub(crate) const READY_CHECK: &str = "lorehub-catalog";
/// The `/readyz` check that is red until the resource server is declared; absent when lorehub
/// declares none.
pub(crate) const SERVER_READY_CHECK: &str = "lorehub-resource-server";
pub(crate) const FIRST_BACKOFF: Duration = Duration::from_secs(1);
pub(crate) const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The resource server's token audience, an `http` or `https` URL.
pub(crate) const AUDIENCE_VAR: &str = "LORE_AUDIENCE";
/// The URL of a repository, with `{id}` in place of its id.
pub(crate) const RESOURCE_TEMPLATE_VAR: &str = "LORE_RESOURCE_TEMPLATE";
/// The resource server's root domains, comma-separated, which every token for it carries so a
/// Lore client sends it to hosts under them.
pub(crate) const ROOT_DOMAINS_VAR: &str = "LORE_ROOT_DOMAINS";
/// How a Lore server names a repository in a token.
pub(crate) const RESOURCE_ID_TEMPLATE: &str = "urc-{id}";
/// How a Lore server names every repository in a token.
pub(crate) const RESOURCE_WILDCARD: &str = "urc-*";

/// `Ok` once a declaration has landed; until then the reason it has not.
pub(crate) struct CatalogState(Mutex<Result<(), String>>);

impl CatalogState {
    pub(crate) fn new(pending: String) -> CatalogState {
        CatalogState(Mutex::new(Err(pending)))
    }

    pub(crate) fn get(&self) -> Result<(), String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub(crate) fn set(&self, verdict: Result<(), String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = verdict;
    }
}

pub(crate) fn readiness_check(name: &'static str, state: Arc<CatalogState>) -> httpmw::ReadyCheck {
    httpmw::ReadyCheck::new(name, move || {
        let state = state.clone();
        async move { state.get() }
    })
}

/// The resource server lorehub declares, read from [`AUDIENCE_VAR`], [`RESOURCE_TEMPLATE_VAR`] and
/// [`ROOT_DOMAINS_VAR`] through `env`: `None` when none is set, an error when one of the pair is
/// set alone, the root domains are set without the pair, a value is not UTF-8, or the pair or the
/// domains break a rule of [`ResourceServer::validate`]. The domains are the comma-separated
/// entries of [`ROOT_DOMAINS_VAR`] as written (an empty entry or a space is refused), none when it
/// is unset. Its actions are [`ACTIONS`] without [`CREATE_REPO`], a global action no repository
/// token carries.
pub(crate) fn resource_server(env: &dyn Fn(&str) -> Option<OsString>) -> anyhow::Result<Option<ResourceServer>> {
    let read = |var: &str| {
        env(var)
            .map(|raw| {
                raw.into_string()
                    .map_err(|_| anyhow::anyhow!("invalid {var}: value is not valid UTF-8"))
            })
            .transpose()
    };
    let root_domains = read(ROOT_DOMAINS_VAR)?;
    let (audience, resource_template) = match (read(AUDIENCE_VAR)?, read(RESOURCE_TEMPLATE_VAR)?) {
        (None, None) if root_domains.is_none() => return Ok(None),
        (None, None) => {
            anyhow::bail!("{ROOT_DOMAINS_VAR} is set but {AUDIENCE_VAR} and {RESOURCE_TEMPLATE_VAR} are not")
        }
        (Some(_), None) => anyhow::bail!("{AUDIENCE_VAR} is set but {RESOURCE_TEMPLATE_VAR} is not"),
        (None, Some(_)) => anyhow::bail!("{RESOURCE_TEMPLATE_VAR} is set but {AUDIENCE_VAR} is not"),
        (Some(audience), Some(template)) => (audience, template),
    };
    let mut server = ResourceServer {
        audience,
        resource_template,
        resource_id_template: RESOURCE_ID_TEMPLATE.into(),
        resource_wildcard: RESOURCE_WILDCARD.into(),
        required_action: READ.into(),
        actions: ACTIONS
            .iter()
            .filter(|action| **action != CREATE_REPO)
            .map(|action| action.to_string())
            .collect(),
        root_domains: Vec::new(),
    };
    server
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid {AUDIENCE_VAR} or {RESOURCE_TEMPLATE_VAR}: {e}"))?;
    if let Some(root_domains) = root_domains {
        server.root_domains = root_domains.split(',').map(String::from).collect();
        server
            .validate()
            .map_err(|e| anyhow::anyhow!("invalid {ROOT_DOMAINS_VAR}: {e}"))?;
    }
    Ok(Some(server))
}

/// Declares the kind and then its roles until authz accepts both, waiting `sleep(backoff)` after each failure;
/// the backoff doubles from [`FIRST_BACKOFF`] up to [`MAX_BACKOFF`]. Every failure is retried:
/// an outage ends on its own, a Conflict (another owner holds the kind) when an operator
/// clears it. A failed roles declaration declares the kind again, which authz answers the same.
/// The state turns Ok only when both have landed.
pub(crate) async fn declare_until_done<S, F>(catalog: &dyn AuthzCatalog, state: &CatalogState, sleep: S)
where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
{
    let actions: Vec<String> = ACTIONS.iter().map(|action| action.to_string()).collect();
    let roles = role_decls();
    until_done("resource kind and roles", state, sleep, || async {
        catalog.declare_kind(KIND.into(), OWNER.into(), actions.clone()).await?;
        catalog.declare_roles(KIND.into(), OWNER.into(), roles.clone()).await
    })
    .await;
}

/// Declares `server` as the kind's resource server until authz accepts it, retrying as
/// [`declare_until_done`] does; a Conflict (another kind holds the audience or an overlapping
/// template) ends when an operator clears it.
pub(crate) async fn declare_server_until_done<S, F>(
    catalog: &dyn AuthzCatalog,
    server: &ResourceServer,
    state: &CatalogState,
    sleep: S,
) where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
{
    until_done("resource server", state, sleep, || {
        catalog.declare_resource_server(KIND.into(), OWNER.into(), server.clone())
    })
    .await;
}

pub(crate) async fn until_done<S, F, D, A>(what: &str, state: &CatalogState, mut sleep: S, mut declare: D)
where
    S: FnMut(Duration) -> F,
    F: Future<Output = ()>,
    D: FnMut() -> A,
    A: Future<Output = Result<(), Error>>,
{
    let mut backoff = FIRST_BACKOFF;
    loop {
        match declare().await {
            Ok(()) => {
                state.set(Ok(()));
                tracing::info!(kind = KIND, "lorehub: {what} declared");
                return;
            }
            Err(e) => {
                if e.status == Status::Conflict {
                    tracing::error!(kind = KIND, error = %e, retry_in = ?backoff, "lorehub: authz refuses the {what}");
                } else {
                    tracing::warn!(kind = KIND, error = %e, retry_in = ?backoff, "lorehub: declaring the {what} failed");
                }
                state.set(Err(format!("lorehub {what} not declared: {e}")));
            }
        }
        sleep(backoff).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}
