//! The user ops over the local Postgres, an in-memory authz double and the fake loreserver,
//! which calls the registry back as loreserver does: list, create, delete, protect and
//! set_visibility.

use super::bridge_config::{bridge_vars, config_of};
use super::fake_lore::FakeLore;
use super::token_cache::{token, Mint};
use super::*;
use crate::admin::{
    protect_error, protect_invalid_for_operator, NO_SUCH_BRANCH, PUBLIC_NOT_CONFIGURED, PUBLIC_ROLE_MISSING,
    PUBLIC_ROLE_TOO_BROAD, SEVERAL_BRANCHES, VISIBILITY_CHANGED,
};
use crate::bridge::Bridge;
use crate::catalog::{PUBLIC_ACTIONS, PUBLIC_ROLE};
use crate::client::{answered, LazyClient, NO_LORESERVER};
use crate::service::{Service, READ, SET_PROTECTED};
use crate::store::Store;
use crate::token::SetupError;
use crate::user::{
    protect_invalid_for_user, LorehubUser, MALFORMED_BRANCH, MAY_NOT_PROTECT, MAY_NOT_SET_VISIBILITY, MISSING_USER,
    NAME_MISMATCH, NAME_TAKEN, VISIBILITY_UNCHANGED,
};
use authzapi::{AuthzQuery, AuthzWrite, GrantsPage};
use lorehubapi::{Created, Repository, RepositoryPage, User, Visibility, MAX_BRANCH_NAME_BYTES, MAX_CURSOR_BYTES};
use opsapi::Identity;
use std::sync::Mutex;

/// The bridge client of [`bridge_vars`].
const BRIDGE_CLIENT: &str = "lore-bridge";
/// The anonymous client of a public repository.
pub(super) const ANONYMOUS: &str = "c_anonymous";

/// A `grant_checked` as `(resource, principal, expected, role)`, the principal keyed by [`who`].
type CheckedGrant = (String, String, Option<String>, String);

/// `AuthzQuery` + `AuthzWrite` over in-memory grants, each principal keyed by [`who`]:
/// `global` per principal, `on` per principal and resource. `resources_for` answers `All` when
/// `global` holds the action, else the resources `on` grants it on, in one page (or in pages of
/// [`UserAuthz::resources_page`]); `grant_checked` records the write and
/// `holders` answers the recorded writes on the resource. The checked writes refuse as authz's:
/// `grant_checked` with no expected role while the principal holds one there is Conflict
/// `ALREADY_GRANTED`; `revoke_checked` removes the recorded grant only while its role is the one
/// shown, else Conflict `GRANT_CHANGED`.
#[derive(Default)]
pub(super) struct UserAuthz {
    global: Mutex<HashMap<String, Vec<String>>>,
    on: Mutex<HashMap<(String, String), Vec<String>>>,
    roles: Mutex<Vec<RoleInfo>>,
    /// Set: `grant_checked` answers it.
    checked_fails: Mutex<Option<Error>>,
    /// Set: `grant_checked` records the write, then answers Unavailable, as a lost answer.
    checked_lost: Mutex<bool>,
    checked: Mutex<Vec<CheckedGrant>>,
    /// Set: `holders` answers it.
    holders_fail: Mutex<Option<Error>>,
    /// Set: `resources_for` answers this many resources a page, its cursor the index of the next.
    pub(super) resources_page: Mutex<Option<usize>>,
    /// `actions` calls answered.
    actions_asked: Mutex<usize>,
    /// Set: `actions` answers it.
    pub(super) actions_fail: Mutex<Option<Error>>,
    /// Set: every `actions` notifies the first and waits for the second before it answers.
    actions_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl UserAuthz {
    pub(super) fn holds_globally(&self, principal: &str, actions: &[&str]) {
        let actions = actions.iter().map(|action| action.to_string()).collect();
        self.global.lock().unwrap().insert(principal.into(), actions);
    }

    pub(super) fn holds_on(&self, principal: &str, id: &RepositoryId, actions: &[&str]) {
        let actions = actions.iter().map(|action| action.to_string()).collect();
        self.on.lock().unwrap().insert((principal.into(), to_hex(id)), actions);
    }

    /// Parks every later `actions` call: `asked` fires inside it, `answer` lets it go on.
    pub(super) fn park_actions(&self) -> (Arc<Notify>, Arc<Notify>) {
        let gate = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        *self.actions_gate.lock().unwrap() = Some(gate.clone());
        gate
    }

    pub(super) fn actions_asked(&self) -> usize {
        *self.actions_asked.lock().unwrap()
    }

    fn held_on(&self, principal: &str, id: &RepositoryId) -> Option<Vec<String>> {
        self.on
            .lock()
            .unwrap()
            .get(&(principal.to_string(), to_hex(id)))
            .cloned()
    }

    /// The `public-viewer` role as lorehub declares it.
    fn declares_public_viewer(&self) {
        let actions = PUBLIC_ACTIONS.iter().map(|action| action.to_string()).collect();
        *self.roles.lock().unwrap() = vec![RoleInfo {
            name: PUBLIC_ROLE.into(),
            actions,
        }];
    }
}

#[async_trait]
impl AuthzWrite for UserAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the user ops write no unchecked grant")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the user ops revoke nothing")
    }

    async fn grant_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
        _: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!(kind, KIND);
        if let Some(e) = self.checked_fails.lock().unwrap().clone() {
            return Err(e);
        }
        let key = who(&principal);
        let holds = self
            .checked
            .lock()
            .unwrap()
            .iter()
            .any(|(on, held_by, ..)| *on == resource && *held_by == key);
        if expected.is_none() && holds {
            return Err(Error::conflict(authzapi::ALREADY_GRANTED));
        }
        self.checked.lock().unwrap().push((resource, key, expected, role));
        if *self.checked_lost.lock().unwrap() {
            return Err(Error::unavailable("the grant's answer was lost"));
        }
        Ok(())
    }

    async fn revoke_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        shown: String,
        keep: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!((kind.as_str(), keep), (KIND, None));
        let key = who(&principal);
        // Only set_visibility revokes: create, delete and protect never do.
        assert_eq!(
            (key.as_str(), shown.as_str()),
            (format!("client {ANONYMOUS}").as_str(), PUBLIC_ROLE)
        );
        let mut checked = self.checked.lock().unwrap();
        let before = checked.len();
        checked.retain(|(on, held_by, _, role)| !(*on == resource && *held_by == key && *role == shown));
        if checked.len() == before {
            return Err(Error::conflict(authzapi::GRANT_CHANGED));
        }
        Ok(())
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        unreachable!("the user ops write no global role")
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the user ops write no global role")
    }

    async fn grant_creator(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        assert_eq!(kind, KIND);
        self.on
            .lock()
            .unwrap()
            .insert((who(&principal), resource), lore_actions());
        Ok(())
    }

    async fn drop_resource(&self, kind: String, resource: String) -> Result<(), Error> {
        assert_eq!(kind, KIND);
        self.on.lock().unwrap().retain(|(_, held), _| *held != resource);
        Ok(())
    }
}

#[async_trait]
impl AuthzQuery for UserAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        assert_eq!(kind, KIND);
        *self.actions_asked.lock().unwrap() += 1;
        let gate = self.actions_gate.lock().unwrap().clone();
        if let Some((asked, answer)) = gate {
            asked.notify_one();
            answer.notified().await;
        }
        if let Some(e) = self.actions_fail.lock().unwrap().clone() {
            return Err(e);
        }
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
        _: u32,
    ) -> Result<Resources, Error> {
        assert_eq!(kind, KIND);
        let key = who(&principal);
        if self
            .global
            .lock()
            .unwrap()
            .get(&key)
            .is_some_and(|held| held.contains(&action))
        {
            return Ok(Resources::All);
        }
        let mut resources: Vec<String> = self
            .on
            .lock()
            .unwrap()
            .iter()
            .filter(|((held_by, _), actions)| *held_by == key && actions.contains(&action))
            .map(|((_, resource), _)| resource.clone())
            .collect();
        resources.sort();
        let Some(size) = *self.resources_page.lock().unwrap() else {
            return Ok(Resources::Only { resources, next: None });
        };
        let start: usize = cursor.map_or(0, |at| at.parse().unwrap());
        let end = (start + size).min(resources.len());
        let next = (end < resources.len()).then(|| end.to_string());
        Ok(Resources::Only {
            resources: resources[start..end].to_vec(),
            next,
        })
    }

    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        assert_eq!(kind, KIND);
        Ok(self.roles.lock().unwrap().clone())
    }

    async fn holders(&self, kind: String, resource: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        assert_eq!(kind, KIND);
        if let Some(e) = self.holders_fail.lock().unwrap().clone() {
            return Err(e);
        }
        let holders = self
            .checked
            .lock()
            .unwrap()
            .iter()
            .filter(|(on, ..)| *on == resource)
            .map(|(_, key, _, role)| {
                let principal = match key.strip_prefix("client ") {
                    Some(id) => Principal {
                        kind: PrincipalKind::Client,
                        id: id.into(),
                    },
                    None => Principal {
                        kind: PrincipalKind::User,
                        id: key.clone(),
                    },
                };
                authzapi::Holder {
                    principal,
                    role: role.clone(),
                    global: false,
                }
            })
            .collect();
        Ok(HoldersPage { holders, next: None })
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the user ops list no holders of the kind")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("the user ops ask for no global role")
    }

    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unreachable!("the user ops ask for no grants of a principal")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the user ops ask for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the user ops ask for no audience access")
    }
}

/// What stands behind the ops' bridge.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Loreserver {
    /// No bridge configured.
    Absent,
    /// The fake loreserver, which answers without calling the registry back.
    Silent,
    /// The fake loreserver, which registers and unregisters with the registry before it answers.
    Registering,
}

pub(super) struct Ops {
    pub(super) pool: PgPool,
    pub(super) rows: Inserted,
    pub(super) authz: Arc<UserAuthz>,
    pub(super) fake: FakeLore,
    pub(super) user: LorehubUser,
}

/// The user ops over a migrated pool, a real durable plane and `loreserver`, with `public` as
/// `LOREHUB_PUBLIC_CLIENT_ID`; the bridge client may create and own repositories globally, as
/// operators set it up. `None` without a local Postgres.
pub(super) async fn ops(loreserver: Loreserver, public: Option<&str>) -> Option<Ops> {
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
    let authz = Arc::new(UserAuthz::default());
    authz.holds_globally(&format!("client {BRIDGE_CLIENT}"), &[CREATE_REPO, OWNER_ACTION]);
    let svc = Service::new(pool.clone(), ctx.bus().clone(), authz.clone(), authz.clone());
    let svc = Arc::new(svc.with_bridge_client(Some(BRIDGE_CLIENT.into())));
    let fake = FakeLore::default();
    let bridge = match loreserver {
        Loreserver::Absent => None,
        Loreserver::Silent | Loreserver::Registering => {
            if loreserver == Loreserver::Registering {
                fake.state.lock().unwrap().registry = Some((svc.clone(), BRIDGE_CLIENT.into()));
            }
            let addr = fake.serve(None).await;
            let config = config_of(&bridge_vars(&format!("http://{addr}"))).unwrap().unwrap();
            Some(Arc::new(Bridge::new(
                config,
                Mint::answering(vec![token("t1"), token("t2")]),
            )))
        }
    };
    let user = LorehubUser {
        svc,
        store: Store::new(pool.clone()),
        query: authz.clone(),
        write: authz.clone(),
        bridge,
        client: LazyClient::default(),
        public_client: public.map(str::to_owned),
        users: Arc::new(Unused),
        agents: Arc::new(Unused),
        merges: Arc::default(),
    };
    Some(Ops {
        rows: Inserted::new(&pool),
        pool,
        authz,
        fake,
        user,
    })
}

impl Drop for Ops {
    /// Owns every repository the fake loreserver was asked to create, before `rows` drops, so a
    /// row the registry wrote outlives no test, one whose create answered an error included.
    fn drop(&mut self) {
        let state = self
            .fake
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ids: Vec<RepositoryId> = state
            .created
            .iter()
            .filter_map(|c| c.id.to_vec().try_into().ok())
            .collect();
        drop(state);
        self.rows.own(&ids);
    }
}

pub(super) fn as_user(id: &str) -> Identity {
    Identity::user(id)
}

pub(super) fn assert_refused<T: std::fmt::Debug>(answer: Result<T, Error>, status: Status, msg: &str) {
    let e = answer.expect_err("the op must refuse");
    assert_eq!((e.status, e.msg.as_str()), (status, msg), "{e:?}");
}

/// A granted repository named `name`, deleted when `rows` drops.
pub(super) async fn insert_named(rows: &Inserted, id: &RepositoryId, name: &str) {
    rows.insert(id, name, true).await;
}

/// When the row `id` was registered, as a listing answers it.
pub(super) async fn registered_at(pool: &PgPool, id: &RepositoryId) -> Option<String> {
    sqlx::query_scalar(
        "SELECT to_char(registered_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') \
         FROM lorehub.repositories WHERE id = $1",
    )
    .bind(&id[..])
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `count` locks held in `id` on distinct paths.
async fn lock_rows(pool: &PgPool, id: &RepositoryId, count: u8) {
    for n in 0..count {
        sqlx::query("INSERT INTO lorehub.locks (repository, branch, hash, path, owner) VALUES ($1, $2, $3, $4, 'p1')")
            .bind(&id[..])
            .bind(vec![1u8; 16])
            .bind(vec![n; 32])
            .bind(format!("Content/{n}.umap"))
            .execute(pool)
            .await
            .unwrap();
    }
}

/// accounts' user lookups over a fixed id-to-handle list.
pub(super) struct Handles(pub(super) Vec<(String, String)>);

#[async_trait]
impl Directory for Handles {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        let known = self.0.iter().filter(|(id, _)| ids.contains(id));
        let summary = |(id, handle): &(String, String)| UserSummary {
            user_id: id.clone(),
            handle: handle.clone(),
            ..UserSummary::default()
        };
        Ok(known.map(summary).collect())
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        unreachable!("lorehub.list resolves users by id")
    }
}

/// accounts' user lookups, unreachable.
pub(super) struct NoAccounts;

#[async_trait]
impl Directory for NoAccounts {
    async fn users_by_id(&self, _: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        Err(Error::unavailable("accounts unreachable"))
    }

    async fn find_by_handle(&self, _: String) -> Result<Option<UserSummary>, Error> {
        unreachable!("lorehub.list resolves users by id")
    }
}

/// Whether `id` holds a live intent for `action`.
async fn live_intent(pool: &PgPool, id: &RepositoryId, action: &str) -> bool {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM lorehub.repository_intents \
         WHERE repository_id = $1 AND action = $2 AND expires_at > now())",
    )
    .bind(&id[..])
    .bind(action)
    .fetch_one(pool)
    .await
    .unwrap()
}

fn created_id(created: &Created) -> RepositoryId {
    from_hex(&created.id).expect("the answer names the id in hex")
}

// List.

#[tokio::test]
async fn list_names_each_readable_repository_with_its_actions_and_nobody_elses() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let (mine, theirs) = (fresh_id(&t.pool).await, fresh_id(&t.pool).await);
    insert_named(&t.rows, &mine, "games/mine").await;
    insert_named(&t.rows, &theirs, "games/theirs").await;
    t.authz.holds_on("p1", &mine, &["write", READ]);
    t.authz.holds_on("p2", &theirs, &[READ]);

    lock_rows(&t.pool, &mine, 2).await;

    let page = t.user.list(as_user("p1"), String::new(), 10).await.unwrap();
    let want = Repository {
        id: to_hex(&mine),
        name: "games/mine".into(),
        actions: vec![READ.into(), "write".into()],
        description: None,
        default_branch: None,
        last_push_at: None,
        last_push_by: None,
        last_push_handle: None,
        locks: None,
        topics: Vec::new(),
        registered_at: registered_at(&t.pool, &mine).await,
        stars: 0,
        watchers: 0,
    };
    let page_want = RepositoryPage {
        repositories: vec![want],
        next: String::new(),
    };
    assert_eq!(page, page_want, "actions in catalog order; no bridge, no lock count");
    let page = t.user.list(as_user("p2"), String::new(), 10).await.unwrap();
    let names: Vec<_> = page.repositories.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["games/theirs"]);

    let cursor = "a".repeat(MAX_CURSOR_BYTES + 1);
    assert_refused(
        t.user.list(as_user("p1"), cursor, 10).await,
        Status::Invalid,
        MALFORMED_CURSOR,
    );
    assert_refused(
        t.user.list(Identity::none(), String::new(), 10).await,
        Status::Invalid,
        MISSING_USER,
    );
}

/// With the bridge each row carries its description, default branch, last push with the pusher's
/// handle (a user accounts no longer knows is named as deleted) and its lock count, a repository
/// with none of them its NULLs and zero locks.
#[tokio::test]
async fn list_shows_each_rows_metadata_last_push_and_lock_count() {
    let Some(mut t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    t.user.users = Arc::new(Handles(vec![("p9".into(), "Pusher#0009".into())]));
    let (pushed, gone, bare) = (
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
    );
    for (id, name) in [(&pushed, "games/pushed"), (&gone, "games/gone"), (&bare, "games/bare")] {
        insert_named(&t.rows, id, name).await;
        t.authz.holds_on("p1", id, &[READ]);
    }
    let described = "UPDATE lorehub.repositories SET description = $2, default_branch = 'main', \
                     last_push_at = '2026-12-10 08:00:00.123456+00', last_push_by = $3 WHERE id = $1";
    for (id, by) in [(&pushed, "p9"), (&gone, "p-gone")] {
        sqlx::query(described)
            .bind(&id[..])
            .bind(format!("about {by}"))
            .bind(by)
            .execute(&t.pool)
            .await
            .unwrap();
    }
    lock_rows(&t.pool, &pushed, 3).await;

    let page = t.user.list(as_user("p1"), String::new(), 10).await.unwrap();
    let row = |id: &RepositoryId| {
        page.repositories
            .iter()
            .find(|r| r.id == to_hex(id))
            .expect("listed")
            .clone()
    };
    let want = Repository {
        id: to_hex(&pushed),
        name: "games/pushed".into(),
        actions: vec![READ.into()],
        description: Some("about p9".into()),
        default_branch: Some("main".into()),
        last_push_at: Some("2026-12-10T08:00:00.123456Z".into()),
        last_push_by: Some("p9".into()),
        last_push_handle: Some("Pusher#0009".into()),
        locks: Some(3),
        topics: Vec::new(),
        registered_at: registered_at(&t.pool, &pushed).await,
        stars: 0,
        watchers: 0,
    };
    assert_eq!(row(&pushed), want);
    let deleted = row(&gone);
    assert_eq!(
        deleted.last_push_handle.as_deref(),
        Some(crate::admin::UNKNOWN_USER_NAME)
    );
    assert_eq!(deleted.locks, Some(0));
    let empty = row(&bare);
    let pushed_by = (empty.last_push_by, empty.last_push_handle);
    assert_eq!(
        (empty.description, empty.default_branch, empty.last_push_at),
        (None, None, None)
    );
    assert_eq!(pushed_by, (None, None));
    assert_eq!(empty.locks, Some(0));
}

/// A failed accounts lookup costs only the handles: the page still answers, the pusher's id kept.
#[tokio::test]
async fn list_without_accounts_answers_with_no_pusher_handle() {
    let Some(mut t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    t.user.users = Arc::new(NoAccounts);
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/pushed").await;
    t.authz.holds_on("p1", &id, &[READ]);
    sqlx::query("UPDATE lorehub.repositories SET last_push_at = now(), last_push_by = 'p9' WHERE id = $1")
        .bind(&id[..])
        .execute(&t.pool)
        .await
        .unwrap();

    let page = t
        .user
        .list(as_user("p1"), String::new(), 10)
        .await
        .expect("the list answers without accounts");
    let rows: Vec<_> = page
        .repositories
        .iter()
        .map(|r| {
            (
                r.name.as_str(),
                r.last_push_by.as_deref(),
                r.last_push_handle.as_deref(),
            )
        })
        .collect();
    assert_eq!(rows, [("games/pushed", Some("p9"), None)]);
}

/// `public_list` asks authz as the anonymous client, a client principal: it lists the rows that
/// client reads with `list`'s fields but no actions and no pusher id, never a row only users
/// read, nor one a user whose id is the client's reads.
#[tokio::test]
async fn public_list_names_the_rows_the_anonymous_client_reads_with_their_fields() {
    let Some(mut t) = ops(Loreserver::Silent, Some(ANONYMOUS)).await else {
        return;
    };
    t.user.users = Arc::new(Handles(vec![("p9".into(), "Pusher#0009".into())]));
    let (public, private, namesake) = (
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
    );
    for (id, name) in [
        (&public, "games/public"),
        (&private, "games/private"),
        (&namesake, "games/namesake"),
    ] {
        insert_named(&t.rows, id, name).await;
    }
    t.authz
        .holds_on(&format!("client {ANONYMOUS}"), &public, &PUBLIC_ACTIONS);
    t.authz.holds_on("p1", &private, &[READ, "write"]);
    t.authz.holds_on(ANONYMOUS, &namesake, &[READ]);
    let described = "UPDATE lorehub.repositories SET description = 'open', default_branch = 'main', \
                     last_push_at = '2026-12-10 08:00:00+00', last_push_by = 'p9' WHERE id = $1";
    sqlx::query(described).bind(&public[..]).execute(&t.pool).await.unwrap();
    lock_rows(&t.pool, &public, 2).await;

    let page = t.user.public_list(String::new(), 10).await.unwrap();
    let want = Repository {
        id: to_hex(&public),
        name: "games/public".into(),
        actions: Vec::new(),
        description: Some("open".into()),
        default_branch: Some("main".into()),
        last_push_at: Some("2026-12-10T08:00:00.000000Z".into()),
        last_push_by: None,
        last_push_handle: Some("Pusher#0009".into()),
        locks: Some(2),
        topics: Vec::new(),
        registered_at: registered_at(&t.pool, &public).await,
        stars: 0,
        watchers: 0,
    };
    assert_eq!(
        page,
        RepositoryPage {
            repositories: vec![want],
            next: String::new()
        }
    );

    let cursor = format!("o:{}", "a".repeat(MAX_CURSOR_BYTES - 1));
    assert_refused(t.user.public_list(cursor, 10).await, Status::Invalid, MALFORMED_CURSOR);
    assert_refused(t.user.public_list(String::new(), 0).await, Status::Invalid, ZERO_LIMIT);
}

/// With no anonymous client configured nothing is public: an empty page, not an error. No authz
/// cursor parse runs there, so the over-cap cursor is refused by `list_cursor` alone.
#[tokio::test]
async fn public_list_without_an_anonymous_client_answers_an_empty_page() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/public").await;
    t.authz.holds_on(&format!("client {ANONYMOUS}"), &id, &PUBLIC_ACTIONS);

    let page = t.user.public_list(String::new(), 10).await.unwrap();
    assert_eq!(
        page,
        RepositoryPage {
            repositories: Vec::new(),
            next: String::new()
        }
    );
    assert_refused(t.user.public_list(String::new(), 0).await, Status::Invalid, ZERO_LIMIT);
    let cursor = format!("o:{}", "a".repeat(MAX_CURSOR_BYTES - 1));
    assert_refused(t.user.public_list(cursor, 10).await, Status::Invalid, MALFORMED_CURSOR);
}

// Create.

#[tokio::test]
async fn create_registers_the_repository_as_the_user() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);

    let created = t
        .user
        .create(as_user("p1"), "games/alpha".into(), "the game".into(), false)
        .await
        .unwrap();
    let id = created_id(&created);
    let want = Created {
        id: to_hex(&id),
        name: "games/alpha".into(),
        visibility: Visibility::Private,
    };
    assert_eq!(created, want);
    {
        let state = t.fake.state.lock().unwrap();
        let sent: Vec<_> = state
            .created
            .iter()
            .map(|c| (c.id.to_vec(), c.name.as_str(), c.description.as_str()))
            .collect();
        assert_eq!(sent, [(id.to_vec(), "games/alpha", "the game")]);
        assert_eq!(state.created[0].default_branch_name, crate::user::DEFAULT_BRANCH);
    }
    assert_eq!(
        registered_by(&t.pool, &id).await.as_deref(),
        Some("p1"),
        "the user registered it"
    );
    assert_eq!(granted(&t.pool, &id).await, Some(true));
    let carried = Some((
        Some("the game".to_string()),
        Some(crate::user::DEFAULT_BRANCH.to_string()),
    ));
    assert_eq!(
        metadata(&t.pool, &id).await,
        carried,
        "the intent carried what loreserver was sent"
    );
    assert_eq!(
        t.authz.held_on("p1", &id),
        Some(lore_actions()),
        "the creator role goes to the user"
    );
    assert_eq!(
        t.authz.held_on(&format!("client {BRIDGE_CLIENT}"), &id),
        None,
        "never to the bridge"
    );
    assert!(
        !intent_left(&t.pool, &id, CREATE_INTENT).await,
        "the registration takes the intent"
    );
    let want = vec![change(lorehubevents::CHANGE_REGISTERED, "games/alpha", "p1")];
    assert_eq!(changes(&t.pool, &id).await, want, "the user is the actor");
    assert!(
        t.authz.checked.lock().unwrap().is_empty(),
        "a private repository grants no visibility"
    );
}

#[tokio::test]
async fn create_without_create_repo_is_forbidden_before_loreserver() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[READ, "write"]);

    let answer = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), false)
        .await;
    assert_refused(answer, Status::Forbidden, MAY_NOT_REGISTER);
    assert!(t.fake.seen().is_empty(), "loreserver is never called");
}

#[tokio::test]
async fn a_public_create_without_a_public_client_is_invalid() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.authz.declares_public_viewer();

    let answer = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), true)
        .await;
    assert_refused(answer, Status::Invalid, PUBLIC_NOT_CONFIGURED);
    assert!(t.fake.seen().is_empty(), "loreserver is never called");
}

#[tokio::test]
async fn without_a_bridge_create_and_delete_are_unavailable() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);

    let answer = t
        .user
        .create(as_user("p1"), "games/beta".into(), String::new(), true)
        .await;
    assert_refused(answer, Status::Unavailable, NO_LORESERVER);
    let answer = t.user.delete(as_user("p1"), to_hex(&id), "games/alpha".into()).await;
    assert_refused(answer, Status::Unavailable, NO_LORESERVER);
    assert!(
        !intent_left(&t.pool, &id, DELETE_INTENT).await,
        "no intent without a loreserver to call"
    );
}

#[tokio::test]
async fn a_taken_name_is_conflict() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.fake.state.lock().unwrap().taken.push("games/alpha".into());

    let answer = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), false)
        .await;
    assert_refused(answer, Status::Conflict, NAME_TAKEN);
    assert!(t.fake.state.lock().unwrap().created.is_empty());
}

#[tokio::test]
async fn a_name_loreserver_refuses_is_malformed() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.fake.state.lock().unwrap().repository_answer = Some(Code::InvalidArgument);

    // Every field passes lorehub's own checks, so loreserver's refusal is read as the name's.
    let answer = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), false)
        .await;
    assert_refused(answer, Status::Invalid, lorehubapi::reasons::MALFORMED_NAME);
}

#[tokio::test]
async fn a_name_outside_lores_rule_is_malformed_before_loreserver() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);

    let answer = t.user.create(as_user("p1"), "x; rm".into(), String::new(), false).await;
    assert_refused(answer, Status::Invalid, lorehubapi::reasons::MALFORMED_NAME);
    assert!(
        t.fake.state.lock().unwrap().created.is_empty(),
        "loreserver is never asked"
    );
}

#[tokio::test]
async fn a_public_create_grants_public_viewer_to_the_anonymous_client() {
    let Some(t) = ops(Loreserver::Registering, Some(ANONYMOUS)).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.authz.declares_public_viewer();

    let created = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), true)
        .await
        .unwrap();
    let id = created_id(&created);
    assert_eq!(created.visibility, Visibility::Public, "{created:?}");
    let grants = t.authz.checked.lock().unwrap().clone();
    assert_eq!(
        grants,
        [(
            to_hex(&id),
            format!("client {ANONYMOUS}"),
            None,
            PUBLIC_ROLE.to_string()
        )]
    );
}

#[tokio::test]
async fn a_failed_public_grant_keeps_the_repository_private() {
    let Some(t) = ops(Loreserver::Registering, Some(ANONYMOUS)).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.authz.declares_public_viewer();
    *t.authz.checked_fails.lock().unwrap() = Some(Error::unavailable("authz unreachable"));

    let created = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), true)
        .await
        .unwrap();
    let id = created_id(&created);
    assert_eq!(created.visibility, Visibility::Private, "{created:?}");
    assert_eq!(
        granted(&t.pool, &id).await,
        Some(true),
        "the repository itself is created"
    );

    // A missing public-viewer role refuses the grant before it is written.
    t.authz.roles.lock().unwrap().clear();
    *t.authz.checked_fails.lock().unwrap() = None;
    let other = t
        .user
        .create(as_user("p1"), "games/beta".into(), String::new(), true)
        .await
        .unwrap();
    assert_eq!(other.visibility, Visibility::Private, "{other:?}");
    assert!(t.authz.checked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_public_create_whose_grant_answer_is_lost_reads_the_visibility_back() {
    let Some(t) = ops(Loreserver::Registering, Some(ANONYMOUS)).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.authz.declares_public_viewer();
    *t.authz.checked_lost.lock().unwrap() = true;

    let created = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), true)
        .await
        .unwrap();
    assert_eq!(created.visibility, Visibility::Public, "the grant landed: {created:?}");

    // The read-back fails too: the answer says the visibility is unknown.
    *t.authz.holders_fail.lock().unwrap() = Some(Error::unavailable("holders unreachable"));
    let other = t
        .user
        .create(as_user("p1"), "games/beta".into(), String::new(), true)
        .await
        .unwrap();
    assert_eq!(other.visibility, Visibility::Unknown, "{other:?}");
}

#[tokio::test]
async fn a_public_create_answered_before_its_registration_stays_private() {
    let Some(t) = ops(Loreserver::Silent, Some(ANONYMOUS)).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.authz.declares_public_viewer();

    let created = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), true)
        .await
        .unwrap();
    let id = created_id(&created);
    assert_eq!(created.visibility, Visibility::Private, "{created:?}");
    assert!(
        t.authz.checked.lock().unwrap().is_empty(),
        "nothing is granted to the anonymous client"
    );
    assert_eq!(stored_name(&t.pool, &id).await, None, "loreserver never registered it");
}

/// The user loses `create-repo` between the op's check and loreserver's callback: lorehub's
/// `register` refuses as the user, and loreserver passes that refusal on.
#[tokio::test]
async fn a_create_the_registry_callback_refuses_is_forbidden() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    let authz = t.authz.clone();
    t.fake.state.lock().unwrap().before_registry = Some(Arc::new(move || {
        authz.global.lock().unwrap().remove("p1");
    }));

    let answer = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), false)
        .await;
    assert_refused(answer, Status::Forbidden, MAY_NOT_REGISTER);
    let sent = t.fake.state.lock().unwrap().created.clone();
    let id: RepositoryId = sent[0].id.to_vec().try_into().unwrap();
    assert_eq!(stored_name(&t.pool, &id).await, None, "no registry row");
    assert!(t.authz.on.lock().unwrap().is_empty(), "nothing granted");
}

#[tokio::test]
async fn a_create_loreserver_answers_outside_the_map_is_unavailable() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    t.fake.state.lock().unwrap().repository_answer = Some(Code::FailedPrecondition);

    let e = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), false)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
}

// Delete.

#[tokio::test]
async fn delete_of_a_repository_the_caller_cannot_read_is_not_found() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    let (theirs, pending, unknown) = (
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
    );
    insert_named(&t.rows, &theirs, "games/theirs").await;
    insert_pending(&t.rows, &pending, "p1").await;
    t.authz.holds_on("p1", &theirs, &[]);
    t.authz.holds_on("p1", &pending, &[READ, OWNER_ACTION]);

    let answer = t
        .user
        .delete(as_user("p1"), to_hex(&theirs), "games/theirs".into())
        .await;
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    let answer = t.user.delete(as_user("p1"), to_hex(&pending), "alpha".into()).await;
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    let answer = t.user.delete(as_user("p1"), to_hex(&unknown), "x".into()).await;
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    assert!(!intent_left(&t.pool, &theirs, DELETE_INTENT).await);
    assert!(t.fake.seen().is_empty(), "loreserver is never called");
}

#[tokio::test]
async fn delete_by_a_reader_who_is_not_owner_is_forbidden() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p2", &id, &[READ, "write"]);

    let answer = t.user.delete(as_user("p2"), to_hex(&id), "games/alpha".into()).await;
    assert_refused(answer, Status::Forbidden, MAY_NOT_UNREGISTER);
    assert!(!intent_left(&t.pool, &id, DELETE_INTENT).await);
    assert!(t.fake.seen().is_empty(), "loreserver is never called");
}

#[tokio::test]
async fn delete_with_another_confirm_name_is_invalid() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);

    let answer = t.user.delete(as_user("p1"), to_hex(&id), "games/alph".into()).await;
    assert_refused(answer, Status::Invalid, NAME_MISMATCH);
    assert!(!intent_left(&t.pool, &id, DELETE_INTENT).await);
    assert_eq!(granted(&t.pool, &id).await, Some(true));
}

#[tokio::test]
async fn delete_unregisters_the_repository_as_the_user() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    t.authz.holds_globally("p1", &[CREATE_REPO]);
    let created = t
        .user
        .create(as_user("p1"), "games/alpha".into(), String::new(), false)
        .await
        .unwrap();
    let id = created_id(&created);

    t.user
        .delete(as_user("p1"), created.id.clone(), "games/alpha".into())
        .await
        .unwrap();
    assert_eq!(t.fake.state.lock().unwrap().deleted, [id.to_vec()]);
    assert_eq!(stored_name(&t.pool, &id).await, None, "the registry row is gone");
    assert_eq!(t.authz.held_on("p1", &id), None, "authz dropped the resource");
    assert!(
        !intent_left(&t.pool, &id, DELETE_INTENT).await,
        "the intent goes with the row"
    );
    let want = vec![
        change(lorehubevents::CHANGE_REGISTERED, "games/alpha", "p1"),
        change(lorehubevents::CHANGE_UNREGISTERED, "games/alpha", "p1"),
    ];
    assert_eq!(changes(&t.pool, &id).await, want, "the user is the actor of both");
}

#[tokio::test]
async fn a_repeated_delete_refreshes_the_intent() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);

    t.user
        .delete(as_user("p1"), to_hex(&id), "games/alpha".into())
        .await
        .unwrap();
    assert!(live_intent(&t.pool, &id, DELETE_INTENT).await);
    sqlx::query(
        "UPDATE lorehub.repository_intents SET expires_at = now() - interval '1 minute' WHERE repository_id = $1",
    )
    .bind(&id[..])
    .execute(&t.pool)
    .await
    .unwrap();
    assert!(!live_intent(&t.pool, &id, DELETE_INTENT).await);

    t.user
        .delete(as_user("p1"), to_hex(&id), "games/alpha".into())
        .await
        .unwrap();
    assert!(
        live_intent(&t.pool, &id, DELETE_INTENT).await,
        "the repeat writes a live intent over the expired one"
    );
    assert_eq!(
        t.fake.state.lock().unwrap().deleted.len(),
        2,
        "each delete reaches loreserver"
    );
}

/// The user loses `owner` between the op's check and loreserver's callback: lorehub's
/// `unregister` refuses as the user although the bridge itself holds `owner`.
#[tokio::test]
async fn a_delete_the_registry_callback_refuses_is_forbidden() {
    let Some(t) = ops(Loreserver::Registering, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);
    let (authz, resource) = (t.authz.clone(), to_hex(&id));
    t.fake.state.lock().unwrap().before_registry = Some(Arc::new(move || {
        authz
            .on
            .lock()
            .unwrap()
            .insert(("p1".into(), resource.clone()), vec![READ.into()]);
    }));

    let answer = t.user.delete(as_user("p1"), to_hex(&id), "games/alpha".into()).await;
    assert_refused(answer, Status::Forbidden, MAY_NOT_UNREGISTER);
    assert_eq!(
        t.fake.state.lock().unwrap().deleted,
        [id.to_vec()],
        "loreserver was asked"
    );
    assert_eq!(granted(&t.pool, &id).await, Some(true), "the registry row is kept");
}

#[tokio::test]
async fn a_delete_loreserver_does_not_know_is_not_found() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);
    t.fake.state.lock().unwrap().repository_answer = Some(Code::NotFound);

    let answer = t.user.delete(as_user("p1"), to_hex(&id), "games/alpha".into()).await;
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
}

/// loreserver's text never reaches the user: its INVALID_ARGUMENT is the contract's reason.
#[tokio::test]
async fn a_delete_loreserver_refuses_as_invalid_is_a_malformed_id() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);
    t.fake.state.lock().unwrap().repository_answer = Some(Code::InvalidArgument);

    let answer = t.user.delete(as_user("p1"), to_hex(&id), "games/alpha".into()).await;
    assert_refused(answer, Status::Invalid, lorehubapi::reasons::MALFORMED_ID);
}

// Protect.

/// The branches of `repo` as `(id byte, name)`: each branch id is 16 bytes of its id byte.
async fn branches(pool: &PgPool, repo: &RepositoryId, named: &[(u8, &str)]) {
    for (branch, name) in named {
        sqlx::query("INSERT INTO lorehub.branch_heads (repository, branch, name, head) VALUES ($1, $2, $3, $4)")
            .bind(&repo[..])
            .bind(vec![*branch; 16])
            .bind(*name)
            .bind(vec![*branch; 20])
            .execute(pool)
            .await
            .unwrap();
    }
}

fn protected(t: &Ops) -> Vec<(Vec<u8>, bool)> {
    t.fake.state.lock().unwrap().protected.clone()
}

#[tokio::test]
async fn protect_sets_and_clears_the_named_branch_through_loreserver() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    branches(&t.pool, &id, &[(1, "main"), (2, "dev")]).await;
    t.authz.holds_on("p1", &id, &[READ, SET_PROTECTED]);

    t.user
        .protect(as_user("p1"), to_hex(&id), "main".into(), true)
        .await
        .unwrap();
    t.user
        .protect(as_user("p1"), to_hex(&id), "dev".into(), false)
        .await
        .unwrap();
    assert_eq!(protected(&t), [(vec![1; 16], true), (vec![2; 16], false)]);
}

#[tokio::test]
async fn protect_refuses_a_malformed_repository_or_branch_before_anything() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = to_hex(&fresh_id(&t.pool).await);
    let long = "b".repeat(MAX_BRANCH_NAME_BYTES + 1);
    assert_refused(
        t.user.protect(as_user("p1"), "zz".into(), "main".into(), true).await,
        Status::Invalid,
        MALFORMED_ID,
    );
    assert_refused(
        t.user.protect(as_user("p1"), id.clone(), String::new(), true).await,
        Status::Invalid,
        MALFORMED_BRANCH,
    );
    assert_refused(
        t.user.protect(as_user("p1"), id.clone(), long, true).await,
        Status::Invalid,
        MALFORMED_BRANCH,
    );
    assert_refused(
        t.user.protect(as_user("p1"), id.clone(), "ma\0in".into(), true).await,
        Status::Invalid,
        MALFORMED_BRANCH,
    );
    assert_refused(
        t.user.protect(Identity::none(), id, "main".into(), true).await,
        Status::Invalid,
        MISSING_USER,
    );
    assert!(protected(&t).is_empty());
}

#[tokio::test]
async fn without_a_bridge_protect_is_unavailable() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, SET_PROTECTED]);
    let answer = t.user.protect(as_user("p1"), to_hex(&id), "main".into(), true).await;
    assert_refused(answer, Status::Unavailable, NO_LORESERVER);
    let unknown = fresh_id(&t.pool).await;
    let answer = t
        .user
        .protect(as_user("p2"), to_hex(&unknown), "main".into(), true)
        .await;
    assert_refused(answer, Status::Unavailable, NO_LORESERVER);
}

#[tokio::test]
async fn protect_of_a_repository_the_caller_cannot_read_is_not_found() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let (unknown, pending, theirs) = (
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
    );
    t.rows.insert(&pending, "games/pending", false).await;
    insert_named(&t.rows, &theirs, "games/theirs").await;
    branches(&t.pool, &theirs, &[(1, "main")]).await;
    branches(&t.pool, &pending, &[(1, "main")]).await;
    t.authz.holds_on("p1", &pending, &[READ, SET_PROTECTED]);
    t.authz.holds_on("p2", &theirs, &[READ, SET_PROTECTED]);
    t.authz.holds_globally("p1", &[SET_PROTECTED]);

    for id in [unknown, pending, theirs] {
        let answer = t.user.protect(as_user("p1"), to_hex(&id), "main".into(), true).await;
        assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    let answer = t
        .user
        .protect(as_user("p3"), to_hex(&theirs), "main".into(), true)
        .await;
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    assert!(
        protected(&t).is_empty(),
        "global set-protected without read finds nothing"
    );
}

#[tokio::test]
async fn protect_without_set_protected_is_forbidden_and_a_global_one_allows_it() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    branches(&t.pool, &id, &[(1, "main")]).await;
    t.authz
        .holds_on("lead", &id, &[READ, "presign", "write", "push-protected"]);
    t.authz
        .holds_on("owner", &id, &[READ, OWNER_ACTION, lorehubapi::ADMIN_ACTION]);
    t.authz.holds_on("global", &id, &[READ]);
    t.authz.holds_globally("global", &[SET_PROTECTED]);

    for caller in ["lead", "owner"] {
        let answer = t.user.protect(as_user(caller), to_hex(&id), "main".into(), true).await;
        assert_refused(answer, Status::Forbidden, MAY_NOT_PROTECT);
    }
    assert!(protected(&t).is_empty(), "a refusal never reaches loreserver");
    t.user
        .protect(as_user("global"), to_hex(&id), "main".into(), true)
        .await
        .unwrap();
    assert_eq!(protected(&t), [(vec![1; 16], true)]);
}

#[tokio::test]
async fn protect_of_a_name_no_branch_or_several_branches_have_is_invalid() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    branches(&t.pool, &id, &[(1, "main"), (2, "dup"), (3, "dup")]).await;
    t.authz.holds_on("p1", &id, &[READ, SET_PROTECTED]);

    let none = t.user.protect(as_user("p1"), to_hex(&id), "nope".into(), true).await;
    assert_refused(none, Status::Invalid, NO_SUCH_BRANCH);
    let padded = t.user.protect(as_user("p1"), to_hex(&id), " main".into(), true).await;
    assert_refused(padded, Status::Invalid, NO_SUCH_BRANCH);
    let several = t.user.protect(as_user("p1"), to_hex(&id), "dup".into(), true).await;
    assert_refused(several, Status::Invalid, SEVERAL_BRANCHES);
    assert!(protected(&t).is_empty());
}

#[tokio::test]
async fn a_protect_loreserver_denies_names_the_bridge_client_and_the_role() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    branches(&t.pool, &id, &[(1, "main")]).await;
    t.authz.holds_on("p1", &id, &[READ, SET_PROTECTED]);
    t.fake.state.lock().unwrap().deny_protect = true;

    let e = t
        .user
        .protect(as_user("p1"), to_hex(&id), "main".into(), true)
        .await
        .expect_err("PERMISSION_DENIED");
    assert_eq!(e.status, Status::Unavailable, "{e:?}");
    assert!(
        e.msg.contains("global admin role") && e.msg.contains(BRIDGE_CLIENT),
        "{e:?}"
    );
}

/// loreserver's text never reaches the user: its INVALID_ARGUMENT is the contract's reason.
#[tokio::test]
async fn a_protect_loreserver_refuses_as_invalid_is_a_malformed_id() {
    let Some(t) = ops(Loreserver::Silent, None).await else {
        return;
    };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    branches(&t.pool, &id, &[(1, "main")]).await;
    t.authz.holds_on("p1", &id, &[READ, SET_PROTECTED]);
    t.fake.state.lock().unwrap().invalid_protect = true;

    let answer = t.user.protect(as_user("p1"), to_hex(&id), "main".into(), true).await;
    assert_refused(answer, Status::Invalid, MALFORMED_ID);
}

#[test]
fn a_protect_failure_maps_as_the_admin_form_and_the_user_op_share_it() {
    let status = |code: Code| anyhow::Error::new(answered("BranchProtect", &tonic::Status::new(code, "no")));
    let operator = protect_invalid_for_operator;
    let setup = protect_error(
        anyhow::Error::new(SetupError("the mint refused".into())),
        None,
        operator,
    );
    assert_eq!(setup.status, Status::Unavailable, "{setup:?}");
    let denied = protect_error(status(Code::PermissionDenied), None, operator);
    assert_eq!(denied.status, Status::Unavailable, "{denied:?}");
    assert!(
        denied.msg.contains("global admin role") && denied.msg.contains("docs/reference/lorehub.md"),
        "{denied:?}"
    );
    let detailed = protect_error(status(Code::InvalidArgument), None, operator);
    assert!(
        detailed.status == Status::Invalid && detailed.msg.contains("BranchProtect"),
        "{detailed:?}"
    );
    let user = protect_error(status(Code::InvalidArgument), None, protect_invalid_for_user);
    assert_refused(Err::<(), _>(user), Status::Invalid, MALFORMED_ID);
    assert_eq!(
        protect_error(status(Code::NotFound), None, operator).status,
        Status::Unavailable
    );
    assert_eq!(
        protect_error(status(Code::Internal), None, operator).status,
        Status::Unavailable
    );
}

/// The roles the anonymous client holds on `id`, as the double records them.
fn anonymous_roles(t: &Ops, id: &RepositoryId) -> Vec<String> {
    let anonymous = format!("client {ANONYMOUS}");
    let checked = t.authz.checked.lock().unwrap();
    checked
        .iter()
        .filter(|(on, held_by, ..)| *on == to_hex(id) && *held_by == anonymous)
        .map(|(.., role)| role.clone())
        .collect()
}

/// A granted repository `p1` owns, with `public-viewer` declared as lorehub declares it.
async fn owned(t: &Ops) -> RepositoryId {
    t.authz.declares_public_viewer();
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz.holds_on("p1", &id, &[READ, OWNER_ACTION]);
    id
}

#[tokio::test]
async fn set_visibility_grants_and_revokes_public_viewer_without_a_loreserver() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = owned(&t).await;

    t.user
        .set_visibility(as_user("p1"), to_hex(&id), true, false)
        .await
        .unwrap();
    assert_eq!(anonymous_roles(&t, &id), [PUBLIC_ROLE]);
    assert_eq!(
        t.authz.checked.lock().unwrap()[0].2,
        None,
        "made public only while the anonymous client holds no role"
    );
    t.user
        .set_visibility(as_user("p1"), to_hex(&id), false, true)
        .await
        .unwrap();
    assert!(anonymous_roles(&t, &id).is_empty());
}

#[tokio::test]
async fn a_visibility_changed_since_it_was_shown_is_conflict() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = owned(&t).await;

    for (public, shown) in [(true, true), (false, false)] {
        let answer = t.user.set_visibility(as_user("p1"), to_hex(&id), public, shown).await;
        assert_refused(answer, Status::Invalid, VISIBILITY_UNCHANGED);
    }
    assert!(
        t.authz.checked.lock().unwrap().is_empty(),
        "nothing to change writes nothing"
    );
    let answer = t.user.set_visibility(as_user("p1"), to_hex(&id), false, true).await;
    assert_refused(answer, Status::Conflict, VISIBILITY_CHANGED);
    t.user
        .set_visibility(as_user("p1"), to_hex(&id), true, false)
        .await
        .unwrap();
    let answer = t.user.set_visibility(as_user("p1"), to_hex(&id), true, false).await;
    assert_refused(answer, Status::Conflict, VISIBILITY_CHANGED);
    assert_eq!(
        anonymous_roles(&t, &id),
        [PUBLIC_ROLE],
        "a refused write keeps the grant"
    );
}

#[tokio::test]
async fn make_public_is_refused_while_public_viewer_is_missing_or_widened_and_private_still_works() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = owned(&t).await;

    t.authz.roles.lock().unwrap().clear();
    let answer = t.user.set_visibility(as_user("p1"), to_hex(&id), true, false).await;
    assert_refused(answer, Status::Invalid, PUBLIC_ROLE_MISSING);
    let actions = [READ, "presign", "write"].map(String::from).to_vec();
    *t.authz.roles.lock().unwrap() = vec![RoleInfo {
        name: PUBLIC_ROLE.into(),
        actions,
    }];
    let answer = t.user.set_visibility(as_user("p1"), to_hex(&id), true, false).await;
    assert_refused(answer, Status::Invalid, PUBLIC_ROLE_TOO_BROAD);
    assert!(
        t.authz.checked.lock().unwrap().is_empty(),
        "a refused make public writes nothing"
    );

    let grant = (
        to_hex(&id),
        format!("client {ANONYMOUS}"),
        None,
        PUBLIC_ROLE.to_string(),
    );
    t.authz.checked.lock().unwrap().push(grant);
    t.user
        .set_visibility(as_user("p1"), to_hex(&id), false, true)
        .await
        .unwrap();
    assert!(
        anonymous_roles(&t, &id).is_empty(),
        "make private needs no sound public-viewer"
    );
}

#[tokio::test]
async fn set_visibility_without_a_public_client_is_invalid_before_any_read() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let id = owned(&t).await;
    let unknown = fresh_id(&t.pool).await;

    for (repository, public) in [(id, true), (id, false), (unknown, true)] {
        let answer = t
            .user
            .set_visibility(as_user("p1"), to_hex(&repository), public, !public)
            .await;
        assert_refused(answer, Status::Invalid, PUBLIC_NOT_CONFIGURED);
    }
    let answer = t.user.set_visibility(as_user("p1"), "zz".into(), true, false).await;
    assert_refused(answer, Status::Invalid, MALFORMED_ID);
    let answer = t.user.set_visibility(Identity::none(), to_hex(&id), true, false).await;
    assert_refused(answer, Status::Invalid, MISSING_USER);
    assert!(t.authz.checked.lock().unwrap().is_empty());
}

#[tokio::test]
async fn set_visibility_of_a_repository_the_caller_cannot_read_is_not_found() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    t.authz.declares_public_viewer();
    let (unknown, pending, theirs) = (
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
        fresh_id(&t.pool).await,
    );
    t.rows.insert(&pending, "games/pending", false).await;
    insert_named(&t.rows, &theirs, "games/theirs").await;
    t.authz.holds_on("p1", &pending, &[READ, OWNER_ACTION]);
    t.authz.holds_on("p2", &theirs, &[READ, OWNER_ACTION]);
    t.authz.holds_globally("p1", &[OWNER_ACTION]);

    for id in [unknown, pending, theirs] {
        let answer = t.user.set_visibility(as_user("p1"), to_hex(&id), true, false).await;
        assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    // No grant and no global role: read is checked before owner, so the answer leaks nothing.
    let answer = t.user.set_visibility(as_user("p3"), to_hex(&theirs), true, false).await;
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    assert!(
        t.authz.checked.lock().unwrap().is_empty(),
        "global owner without read finds nothing"
    );
}

#[tokio::test]
async fn set_visibility_without_owner_is_forbidden_and_a_global_one_allows_it() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    t.authz.declares_public_viewer();
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/alpha").await;
    t.authz
        .holds_on("lead", &id, &[READ, "presign", "write", "push-protected"]);
    t.authz.holds_on("admin", &id, &[READ, "admin", SET_PROTECTED]);
    t.authz.holds_on("global", &id, &[READ]);
    t.authz.holds_globally("global", &[OWNER_ACTION]);

    for caller in ["lead", "admin"] {
        let answer = t.user.set_visibility(as_user(caller), to_hex(&id), true, false).await;
        assert_refused(answer, Status::Forbidden, MAY_NOT_SET_VISIBILITY);
    }
    assert!(t.authz.checked.lock().unwrap().is_empty(), "a refusal writes nothing");
    t.user
        .set_visibility(as_user("global"), to_hex(&id), true, false)
        .await
        .unwrap();
    assert_eq!(anonymous_roles(&t, &id), [PUBLIC_ROLE]);
}
