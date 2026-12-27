//! The member ops over the local Postgres, an authz double that answers actions from stored roles
//! and an accounts double: members, add_member, change_member and remove_member, with no bridge
//! configured.

use super::user::{as_user, assert_refused, insert_named};
use super::*;
use crate::catalog::{role_decls, PUBLIC_ROLE, REPO_CREATOR_ROLE};
use crate::client::LazyClient;
use crate::members::{
    ALREADY_MEMBER, LAST_OWNER, MALFORMED_HANDLE, MALFORMED_ROLE, MALFORMED_USER, MAY_NOT_MANAGE, MEMBER_CHANGED,
    MEMBER_ROLE_NOT_HELD, NOT_A_ROLE, ROLE_NOT_HELD, UNKNOWN_HANDLE,
};
use crate::service::{Service, READ};
use crate::store::Store;
use crate::user::LorehubUser;
use accountsapi::Directory;
use authzapi::{AuthzQuery, AuthzWrite, GrantsPage, CREATOR_ROLE};
use lorehubapi::{Member, Members, User, MAX_HANDLE_BYTES, MAX_ROLE_BYTES, MAX_USER_ID_BYTES};
use std::sync::Mutex;

/// The anonymous client a public repository grants `public-viewer`.
const ANONYMOUS: &str = "c_anonymous";

/// A `grant_checked` as `(resource, principal, expected, role)`, the principal keyed by [`who`].
type CheckedGrant = (String, String, Option<String>, String);

/// A `revoke_checked` as `(resource, principal, shown)`, the principal keyed by [`who`].
type CheckedRevoke = (String, String, String);

/// Authz over stored roles: `actions` answers the actions of the principal's global role and of its
/// role on the resource, `holders` the grants on the resource and the global roles (flagged
/// `global`), `grant_checked` and `revoke_checked` write as authz does, after applying an
/// [`MemberAuthz::interfere`] grant or a [`MemberAuthz::drop_before_write`] drop first, and refuse
/// with [`authzapi::LAST_HOLDER`] as authz does a write given `keep` that leaves no user holding
/// that action on the resource where one did. Each principal is keyed by [`who`]. Also accounts'
/// user directory over `users` (id, handle).
#[derive(Default)]
pub(super) struct MemberAuthz {
    roles: Mutex<Vec<RoleInfo>>,
    global: Mutex<HashMap<String, String>>,
    on: Mutex<HashMap<(String, String), String>>,
    checked: Mutex<Vec<CheckedGrant>>,
    revoked: Mutex<Vec<CheckedRevoke>>,
    /// The `keep` of every checked grant and revoke, in order, refused ones included.
    keeps: Mutex<Vec<Option<String>>>,
    /// A grant another writer (the admin Access tab) lands just before the next checked write.
    interfering: Mutex<Option<(String, String, String)>>,
    /// A resource another writer (the repository's delete) drops just before the next checked write.
    dropping: Mutex<Option<String>>,
    dropped: Mutex<Vec<String>>,
    pub(super) users: Vec<(String, String)>,
    /// A second role authz lists for a principal on a resource, as `(principal, resource, role)`.
    pub(super) second: Mutex<Vec<(String, String, String)>>,
    /// Every read but `actions`, in order; `users_by_id` with its number of ids.
    pub(super) reads: Mutex<Vec<String>>,
    /// The read (`actions`, `roles`, `holders` or `users_by_id`) that fails with this error.
    pub(super) fails: Mutex<Option<(&'static str, Error)>>,
}

impl MemberAuthz {
    /// lorehub's declared roles and authz's creator role, which holds the whole catalog.
    fn declared(users: &[(&str, &str)]) -> MemberAuthz {
        let mut roles: Vec<RoleInfo> = role_decls()
            .into_iter()
            .map(|d| RoleInfo {
                name: d.name,
                actions: d.actions,
            })
            .collect();
        roles.push(RoleInfo {
            name: CREATOR_ROLE.into(),
            actions: ACTIONS.iter().map(|a| a.to_string()).collect(),
        });
        let users = users
            .iter()
            .map(|(id, handle)| (id.to_string(), handle.to_string()))
            .collect();
        MemberAuthz {
            roles: Mutex::new(roles),
            users,
            ..MemberAuthz::default()
        }
    }

    fn read(&self, method: &'static str, detail: String) -> Result<(), Error> {
        self.reads.lock().unwrap().push(format!("{method}{detail}"));
        self.failing(method)
    }

    fn failing(&self, method: &'static str) -> Result<(), Error> {
        match &*self.fails.lock().unwrap() {
            Some((failing, e)) if *failing == method => Err(e.clone()),
            _ => Ok(()),
        }
    }

    /// Declares `name` with `actions`, replacing a role of that name.
    pub(super) fn role(&self, name: &str, actions: &[&str]) {
        let mut roles = self.roles.lock().unwrap();
        roles.retain(|r| r.name != name);
        roles.push(RoleInfo {
            name: name.into(),
            actions: actions.iter().map(|a| a.to_string()).collect(),
        });
    }

    pub(super) fn grant_on(&self, principal: &str, id: &RepositoryId, role: &str) {
        self.on
            .lock()
            .unwrap()
            .insert((principal.into(), to_hex(id)), role.into());
    }

    pub(super) fn grant_globally(&self, principal: &str, role: &str) {
        self.global.lock().unwrap().insert(principal.into(), role.into());
    }

    fn actions_of(&self, role: Option<&String>) -> Vec<String> {
        let roles = self.roles.lock().unwrap();
        role.and_then(|role| roles.iter().find(|r| r.name == *role))
            .map(|r| r.actions.clone())
            .unwrap_or_default()
    }

    fn checked(&self) -> Vec<CheckedGrant> {
        self.checked.lock().unwrap().clone()
    }

    fn revoked(&self) -> Vec<CheckedRevoke> {
        self.revoked.lock().unwrap().clone()
    }

    fn keeps(&self) -> Vec<Option<String>> {
        self.keeps.lock().unwrap().clone()
    }

    /// Whether a user (never a client) holds on `resource`, in `on`, a role holding `action`.
    fn user_holds(&self, on: &HashMap<(String, String), String>, resource: &str, action: &str) -> bool {
        on.iter().any(|((key, held), role)| {
            held == resource && !key.starts_with("client ") && self.actions_of(Some(role)).iter().any(|a| a == action)
        })
    }

    /// authz's `keep`: Conflict [`authzapi::LAST_HOLDER`] when `next` leaves no user holding
    /// `keep` on `resource` where the stored grants have one.
    fn kept(&self, keep: Option<&str>, resource: &str, next: &HashMap<(String, String), String>) -> Result<(), Error> {
        let Some(action) = keep else { return Ok(()) };
        let before = self.user_holds(&self.on.lock().unwrap(), resource, action);
        if before && !self.user_holds(next, resource, action) {
            return Err(Error::conflict(authzapi::LAST_HOLDER));
        }
        Ok(())
    }

    fn role_on(&self, principal: &str, id: &RepositoryId) -> Option<String> {
        self.on
            .lock()
            .unwrap()
            .get(&(principal.to_string(), to_hex(id)))
            .cloned()
    }

    /// Gives `principal` `role` on `id` just before the next checked write reaches authz.
    fn interfere(&self, principal: &str, id: &RepositoryId, role: &str) {
        *self.interfering.lock().unwrap() = Some((principal.into(), to_hex(id), role.into()));
    }

    /// Drops `id` with its grants just before the next checked write reaches authz.
    fn drop_before_write(&self, id: &RepositoryId) {
        *self.dropping.lock().unwrap() = Some(to_hex(id));
    }

    fn land_interfering(&self) {
        if let Some((principal, resource, role)) = self.interfering.lock().unwrap().take() {
            self.on.lock().unwrap().insert((principal, resource), role);
        }
        if let Some(resource) = self.dropping.lock().unwrap().take() {
            self.on.lock().unwrap().retain(|(_, held), _| *held != resource);
            self.dropped.lock().unwrap().push(resource);
        }
    }

    fn summary(&self, id: &str, handle: &str) -> UserSummary {
        UserSummary {
            user_id: id.into(),
            display_name: handle.split('#').next().unwrap_or_default().into(),
            handle: handle.into(),
            ..UserSummary::default()
        }
    }
}

fn principal_of(key: &str) -> Principal {
    match key.strip_prefix("client ") {
        Some(id) => Principal {
            kind: PrincipalKind::Client,
            id: id.into(),
        },
        None => Principal {
            kind: PrincipalKind::User,
            id: key.into(),
        },
    }
}

#[async_trait]
impl AuthzQuery for MemberAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        assert_eq!(kind, KIND);
        self.failing("actions")?;
        let key = who(&principal);
        let global = self.actions_of(self.global.lock().unwrap().get(&key));
        let on = resource.and_then(|resource| self.on.lock().unwrap().get(&(key, resource)).cloned());
        Ok(Actions {
            global,
            resource: self.actions_of(on.as_ref()),
        })
    }

    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        unreachable!("the member ops list no resources")
    }

    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        assert_eq!(kind, KIND);
        self.read("roles", String::new())?;
        Ok(self.roles.lock().unwrap().clone())
    }

    async fn holders(
        &self,
        kind: String,
        resource: String,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<HoldersPage, Error> {
        assert_eq!(kind, KIND);
        self.read("holders", String::new())?;
        let on = self.on.lock().unwrap();
        let mut holders: Vec<Holder> = on
            .iter()
            .filter(|((_, held), _)| *held == resource)
            .map(|((key, _), role)| Holder {
                principal: principal_of(key),
                role: role.clone(),
                global: false,
            })
            .collect();
        let second = self.second.lock().unwrap();
        holders.extend(
            second
                .iter()
                .filter(|(_, on, _)| *on == resource)
                .map(|(key, _, role)| Holder {
                    principal: principal_of(key),
                    role: role.clone(),
                    global: false,
                }),
        );
        holders.sort_by_key(|h| (who(&h.principal), !h.global, h.role.clone()));
        let from: usize = cursor.map_or(0, |cursor| cursor.parse().unwrap());
        let to = holders.len().min(from + limit as usize);
        let next = (to < holders.len()).then(|| to.to_string());
        let holders = holders[from..to].to_vec();
        Ok(HoldersPage { holders, next })
    }

    async fn holders_of_kind(&self, kind: String, cursor: Option<String>, limit: u32) -> Result<HoldersPage, Error> {
        assert_eq!(kind, KIND);
        self.read("holders_of_kind", String::new())?;
        let holder = |key: &str, role: &str, global| Holder {
            principal: principal_of(key),
            role: role.to_string(),
            global,
        };
        let mut holders: Vec<Holder> = Vec::new();
        holders.extend(
            self.global
                .lock()
                .unwrap()
                .iter()
                .map(|(key, role)| holder(key, role, true)),
        );
        holders.extend(
            self.on
                .lock()
                .unwrap()
                .iter()
                .map(|((key, _), role)| holder(key, role, false)),
        );
        holders.sort_by_key(|h| (h.principal.clone(), !h.global, h.role.clone()));
        holders.dedup();
        let from: usize = cursor.map_or(0, |cursor| cursor.parse().unwrap());
        let to = holders.len().min(from + limit as usize);
        let next = (to < holders.len()).then(|| to.to_string());
        let holders = holders[from..to].to_vec();
        Ok(HoldersPage { holders, next })
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("the member ops ask for no global role")
    }

    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unreachable!("the member ops ask for no grants of a principal")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the member ops ask for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the member ops ask for no audience access")
    }
}

#[async_trait]
impl AuthzWrite for MemberAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the member ops write no unchecked grant")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the member ops write no unchecked revoke")
    }

    async fn grant_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
        keep: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!(kind, KIND);
        self.keeps.lock().unwrap().push(keep.clone());
        self.land_interfering();
        if self.dropped.lock().unwrap().contains(&resource) {
            return Err(Error::conflict(authzapi::RESOURCE_DROPPED));
        }
        let key = (who(&principal), resource.clone());
        let held = self.on.lock().unwrap().get(&key).cloned();
        match (&expected, held) {
            (None, Some(_)) => return Err(Error::conflict(authzapi::ALREADY_GRANTED)),
            (Some(expected), held) if held.as_ref() != Some(expected) => {
                return Err(Error::conflict(authzapi::GRANT_CHANGED))
            }
            _ => {}
        }
        let mut next = self.on.lock().unwrap().clone();
        next.insert(key.clone(), role.clone());
        self.kept(keep.as_deref(), &resource, &next)?;
        self.checked
            .lock()
            .unwrap()
            .push((resource, key.0.clone(), expected, role.clone()));
        self.on.lock().unwrap().insert(key, role);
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
        assert_eq!(kind, KIND);
        self.keeps.lock().unwrap().push(keep.clone());
        self.land_interfering();
        let key = (who(&principal), resource.clone());
        if self.on.lock().unwrap().get(&key) != Some(&shown) {
            return Err(Error::conflict(authzapi::GRANT_CHANGED));
        }
        let mut next = self.on.lock().unwrap().clone();
        next.remove(&key);
        self.kept(keep.as_deref(), &resource, &next)?;
        self.revoked.lock().unwrap().push((resource, key.0.clone(), shown));
        self.on.lock().unwrap().remove(&key);
        Ok(())
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        unreachable!("the member ops write no global role")
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the member ops write no global role")
    }

    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the member ops grant no creator")
    }

    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        unreachable!("the member ops drop no resource")
    }
}

#[async_trait]
impl Directory for MemberAuthz {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        assert!(
            ids.len() <= accountsapi::MAX_LOOKUP_IDS,
            "{} ids in one lookup",
            ids.len()
        );
        self.read("users_by_id", format!(" {}", ids.len()))?;
        let found = self.users.iter().filter(|(id, _)| ids.contains(id));
        Ok(found.map(|(id, handle)| self.summary(id, handle)).collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<UserSummary>, Error> {
        let found = self.users.iter().find(|(_, held)| held.eq_ignore_ascii_case(&handle));
        Ok(found.map(|(id, handle)| self.summary(id, handle)))
    }
}

pub(super) struct Ops {
    pub(super) pool: PgPool,
    pub(super) rows: Inserted,
    pub(super) authz: Arc<MemberAuthz>,
    pub(super) user: LorehubUser,
}

/// The user ops with no bridge over a migrated pool and `users` as accounts knows them; `None`
/// without a local Postgres.
pub(super) async fn ops(users: &[(&str, &str)]) -> Option<Ops> {
    let pool = test_pool().await?;
    asyncevents::Plane::new(pool.clone(), dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
    Lorehub::with_env(login_env())
        .migrate(&Context::with_db(pool.clone()))
        .await
        .unwrap();
    let authz = Arc::new(MemberAuthz::declared(users));
    let user = user_over(&pool, pool.clone(), &authz);
    Some(Ops {
        rows: Inserted::new(&pool),
        pool,
        authz,
        user,
    })
}

fn dsn() -> String {
    std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into())
}

/// The user ops with no bridge, their store over `store`.
pub(super) fn user_over(pool: &PgPool, store: PgPool, authz: &Arc<MemberAuthz>) -> LorehubUser {
    LorehubUser {
        svc: Arc::new(Service::new(
            pool.clone(),
            Arc::new(bus::Bus::new()),
            authz.clone(),
            authz.clone(),
        )),
        store: Store::new(store),
        query: authz.clone(),
        write: authz.clone(),
        bridge: None,
        client: LazyClient::default(),
        public_client: Some(ANONYMOUS.into()),
        users: authz.clone(),
        agents: Arc::new(Unused),
        merges: Arc::default(),
    }
}

const USERS: [(&str, &str); 4] = [
    ("p-admin", "Ada#0001"),
    ("p-dev", "bob#0002"),
    ("p-lead", "Cy#0003"),
    ("p-new", "Dee#0004"),
];

/// A granted repository the caller manages, with `role` there.
async fn managed_by(t: &Ops, caller: &str, role: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/members").await;
    t.authz.grant_on(caller, &id, role);
    id
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

// Members.

#[tokio::test]
async fn members_names_user_holders_by_handle_without_a_bridge_and_leaves_out_clients_and_global_roles() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "developer");
    t.authz.grant_on("p-gone", &id, "viewer");
    t.authz.grant_on(&format!("client {ANONYMOUS}"), &id, PUBLIC_ROLE);
    t.authz.grant_on("client c_tool", &id, "developer");
    t.authz.grant_globally("p-lead", "lead");

    let members = t.user.members(as_user("p-admin"), to_hex(&id)).await.unwrap();
    let member = |user: &str, handle: &str, role: &str| Member {
        user: user.into(),
        handle: handle.into(),
        role: role.into(),
    };
    assert_eq!(
        members.members,
        vec![
            member("p-gone", "a deleted user", "viewer"),
            member("p-admin", "Ada#0001", "admin"),
            member("p-dev", "bob#0002", "developer"),
        ],
        "users on the repository by handle, case-insensitively; no client and no global role",
    );
    assert_eq!(
        members.grantable,
        strings(&["viewer", "reviewer", "developer", "lead", "admin"]),
        "every offered role whose actions the admin preset all holds: not {CREATOR_ROLE}, which holds create-repo; \
         never {REPO_CREATOR_ROLE} or {PUBLIC_ROLE}",
    );
}

#[tokio::test]
async fn the_grantable_roles_are_those_whose_actions_the_caller_all_holds_custom_ones_included() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("tester", &[READ]);
    t.authz.role("migrator", &[READ, "migrate"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    let members = t.user.members(as_user("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(
        members.grantable,
        strings(&["viewer", "reviewer", "developer", "manager", "tester"])
    );
    t.user
        .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "tester".into())
        .await
        .unwrap();
    assert_eq!(
        t.authz.checked(),
        vec![(to_hex(&id), "p-new".to_string(), None, "tester".to_string())]
    );
}

#[tokio::test]
async fn an_edited_preset_is_given_by_its_stored_actions_not_its_name() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("developer", &[READ, "presign", "write", "migrate"]);
    t.authz.role("admin", &[READ, "presign"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    let members = t.user.members(as_user("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(
        members.grantable,
        strings(&["viewer", "reviewer", "admin", "manager"]),
        "developer now holds migrate, admin only reads"
    );
    let added = t
        .user
        .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "developer".into())
        .await;
    assert_refused(added, Status::Forbidden, ROLE_NOT_HELD);
    t.user
        .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "admin".into())
        .await
        .unwrap();
    assert_eq!(t.authz.checked().len(), 1);
}

#[tokio::test]
async fn global_roles_count_toward_reading_managing_and_the_actions_held() {
    let Some(t) = ops(&USERS).await else { return };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, "games/global").await;
    t.authz.grant_globally("p-admin", "admin");

    let members = t.user.members(as_user("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(
        members,
        Members {
            members: Vec::new(),
            grantable: strings(&["viewer", "reviewer", "developer", "lead", "admin"])
        }
    );
}

#[tokio::test]
async fn a_reader_without_admin_or_owner_may_not_manage_members() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-lead", "lead").await;

    assert_refused(
        t.user.members(as_user("p-lead"), to_hex(&id)).await,
        Status::Forbidden,
        MAY_NOT_MANAGE,
    );
    let added = t
        .user
        .add_member(as_user("p-lead"), to_hex(&id), "Dee#0004".into(), "viewer".into())
        .await;
    assert_refused(added, Status::Forbidden, MAY_NOT_MANAGE);
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn another_users_unknown_or_pending_repository_is_not_found() {
    let Some(t) = ops(&USERS).await else { return };
    let theirs = managed_by(&t, "p-dev", "admin").await;
    let unknown = fresh_id(&t.pool).await;
    let pending = fresh_id(&t.pool).await;
    t.rows.insert(&pending, "games/pending", false).await;
    t.authz.grant_on("p-admin", &pending, "admin");

    for id in [theirs, unknown, pending] {
        let members = t.user.members(as_user("p-admin"), to_hex(&id)).await;
        assert_refused(members, Status::NotFound, UNKNOWN_REPOSITORY);
        let added = t
            .user
            .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "viewer".into())
            .await;
        assert_refused(added, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    assert_refused(
        t.user.members(as_user("p-admin"), "zz".into()).await,
        Status::Invalid,
        MALFORMED_ID,
    );
    assert!(t.authz.checked().is_empty());
}

// Add member.

#[tokio::test]
async fn add_member_grants_the_role_to_the_handles_user_through_the_checked_grant() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    let added = t
        .user
        .add_member(as_user("p-admin"), to_hex(&id), "dee#0004".into(), "developer".into())
        .await
        .unwrap();
    assert_eq!(
        added,
        Member {
            user: "p-new".into(),
            handle: "Dee#0004".into(),
            role: "developer".into()
        }
    );
    assert_eq!(
        t.authz.checked(),
        vec![(to_hex(&id), "p-new".to_string(), None, "developer".to_string())]
    );
}

#[tokio::test]
async fn a_repository_admin_who_is_not_its_creator_grants_reviewer() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;

    let added = t
        .user
        .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "reviewer".into())
        .await
        .unwrap();
    assert_eq!(
        added,
        Member {
            user: "p-new".into(),
            handle: "Dee#0004".into(),
            role: "reviewer".into()
        }
    );
    assert_eq!(
        t.authz.checked(),
        vec![(to_hex(&id), "p-new".to_string(), None, "reviewer".to_string())]
    );
}

#[tokio::test]
async fn add_member_refuses_a_role_with_an_action_the_caller_does_not_hold() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("migrator", &[READ, "migrate"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    for role in ["lead", "admin", CREATOR_ROLE, "migrator"] {
        let added = t
            .user
            .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), role.into())
            .await;
        assert_refused(added, Status::Forbidden, ROLE_NOT_HELD);
    }
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn a_creator_holding_every_action_gives_every_offered_role() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("tester", &[READ]);
    let id = managed_by(&t, "p-admin", CREATOR_ROLE).await;

    let members = t.user.members(as_user("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(
        members.grantable,
        strings(&[
            "viewer",
            "reviewer",
            "developer",
            "lead",
            "admin",
            CREATOR_ROLE,
            "tester"
        ])
    );
    t.user
        .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "tester".into())
        .await
        .unwrap();
    t.user
        .add_member(as_user("p-admin"), to_hex(&id), "bob#0002".into(), CREATOR_ROLE.into())
        .await
        .unwrap();
    assert_eq!(t.authz.checked().len(), 2);
}

#[tokio::test]
async fn add_member_refuses_an_unknown_handle_or_role_and_over_long_input() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    let add = |handle: String, role: &str| t.user.add_member(as_user("p-admin"), to_hex(&id), handle, role.into());

    assert_refused(
        add("Nobody#9999".into(), "viewer").await,
        Status::Invalid,
        UNKNOWN_HANDLE,
    );
    for role in ["", "nonsense", REPO_CREATOR_ROLE, PUBLIC_ROLE] {
        assert_refused(add("Dee#0004".into(), role).await, Status::Invalid, NOT_A_ROLE);
    }
    assert_refused(
        add("a".repeat(MAX_HANDLE_BYTES + 1), "viewer").await,
        Status::Invalid,
        MALFORMED_HANDLE,
    );
    assert_refused(
        add("Dee#0004".into(), &"a".repeat(MAX_ROLE_BYTES + 1)).await,
        Status::Invalid,
        MALFORMED_ROLE,
    );
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn add_member_refuses_a_user_who_already_holds_a_role_with_a_reload_message() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "viewer");

    for role in ["viewer", "developer"] {
        let added = t
            .user
            .add_member(as_user("p-admin"), to_hex(&id), "bob#0002".into(), role.into())
            .await;
        assert_refused(added, Status::Conflict, ALREADY_MEMBER);
    }
    assert!(t.authz.checked().is_empty());
}

// Change and remove a member.

/// `caller` changes `user`'s role on `id` from `shown` to `role`.
async fn change(
    t: &Ops,
    caller: &str,
    id: &RepositoryId,
    user: &str,
    role: &str,
    shown: &str,
) -> Result<Member, Error> {
    t.user
        .change_member(as_user(caller), to_hex(id), user.into(), role.into(), shown.into())
        .await
}

/// `caller` removes `user`'s role `shown` on `id`.
async fn remove(t: &Ops, caller: &str, id: &RepositoryId, user: &str, shown: &str) -> Result<(), Error> {
    t.user
        .remove_member(as_user(caller), to_hex(id), user.into(), shown.into())
        .await
}

fn untouched(t: &Ops) {
    assert!(t.authz.checked().is_empty(), "no grant may be written");
    assert!(t.authz.revoked().is_empty(), "no revoke may be written");
}

#[tokio::test]
async fn change_and_remove_write_through_the_checked_grant_and_revoke_without_a_bridge() {
    let Some(t) = ops(&USERS).await else { return };
    assert!(t.user.bridge.is_none());
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    let id = managed_by(&t, "p-admin", "manager").await;
    t.authz.grant_on("p-dev", &id, "viewer");
    t.authz.grant_on("p-new", &id, "developer");

    let changed = change(&t, "p-admin", &id, "p-dev", "developer", "viewer")
        .await
        .unwrap();
    assert_eq!(
        changed,
        Member {
            user: "p-dev".into(),
            handle: "bob#0002".into(),
            role: "developer".into()
        }
    );
    assert_eq!(
        t.authz.checked(),
        vec![(
            to_hex(&id),
            "p-dev".to_string(),
            Some("viewer".to_string()),
            "developer".to_string()
        )]
    );
    remove(&t, "p-admin", &id, "p-new", "developer").await.unwrap();
    assert_eq!(
        t.authz.revoked(),
        vec![(to_hex(&id), "p-new".to_string(), "developer".to_string())]
    );
    assert_eq!(t.authz.role_on("p-new", &id), None);

    let same = change(&t, "p-admin", &id, "p-dev", "developer", "developer")
        .await
        .unwrap();
    assert_eq!(same.role, "developer");
    assert_eq!(t.authz.checked().len(), 1, "the shown role itself writes nothing");
}

#[tokio::test]
async fn change_refuses_a_new_role_with_an_action_the_caller_does_not_hold_or_not_a_role() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("migrator", &[READ, "migrate"]);
    let id = managed_by(&t, "p-admin", "manager").await;
    t.authz.grant_on("p-dev", &id, "viewer");

    for role in ["lead", "admin", CREATOR_ROLE, "migrator"] {
        assert_refused(
            change(&t, "p-admin", &id, "p-dev", role, "viewer").await,
            Status::Forbidden,
            ROLE_NOT_HELD,
        );
    }
    for role in ["nonsense", REPO_CREATOR_ROLE, PUBLIC_ROLE] {
        assert_refused(
            change(&t, "p-admin", &id, "p-dev", role, "viewer").await,
            Status::Invalid,
            NOT_A_ROLE,
        );
    }
    untouched(&t);
}

#[tokio::test]
async fn a_member_whose_role_has_an_action_the_caller_does_not_hold_is_neither_changed_nor_removed() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("migrator", &[READ, "migrate"]);
    let id = managed_by(&t, "p-admin", "manager").await;
    t.authz.grant_on("p-lead", &id, "lead");
    t.authz.grant_on("p-dev", &id, "admin");
    t.authz.grant_on("p-new", &id, "migrator");

    for (user, shown) in [("p-lead", "lead"), ("p-dev", "admin"), ("p-new", "migrator")] {
        assert_refused(
            change(&t, "p-admin", &id, user, "viewer", shown).await,
            Status::Forbidden,
            MEMBER_ROLE_NOT_HELD,
        );
        assert_refused(
            remove(&t, "p-admin", &id, user, shown).await,
            Status::Forbidden,
            MEMBER_ROLE_NOT_HELD,
        );
    }
    untouched(&t);
}

#[tokio::test]
async fn a_member_of_a_custom_role_the_caller_holds_is_changed_and_removed() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("tester", &[READ]);
    let id = managed_by(&t, "p-admin", "manager").await;
    t.authz.grant_on("p-dev", &id, "tester");
    t.authz.grant_on("p-new", &id, "tester");

    change(&t, "p-admin", &id, "p-dev", "developer", "tester")
        .await
        .unwrap();
    remove(&t, "p-admin", &id, "p-new", "tester").await.unwrap();
    assert_eq!(t.authz.role_on("p-dev", &id).as_deref(), Some("developer"));
    assert_eq!(t.authz.role_on("p-new", &id), None);
}

#[tokio::test]
async fn a_members_edited_preset_is_judged_by_its_stored_actions() {
    let Some(t) = ops(&USERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "review", "admin"]);
    t.authz.role("developer", &[READ, "presign", "write", "migrate"]);
    t.authz.role("lead", &[READ, "presign"]);
    let id = managed_by(&t, "p-admin", "manager").await;
    t.authz.grant_on("p-dev", &id, "developer");
    t.authz.grant_on("p-lead", &id, "lead");

    let changed = change(&t, "p-admin", &id, "p-dev", "viewer", "developer").await;
    assert_refused(changed, Status::Forbidden, MEMBER_ROLE_NOT_HELD);
    assert_refused(
        remove(&t, "p-admin", &id, "p-dev", "developer").await,
        Status::Forbidden,
        MEMBER_ROLE_NOT_HELD,
    );
    untouched(&t);
    change(&t, "p-admin", &id, "p-lead", "viewer", "lead").await.unwrap();
    assert_eq!(t.authz.role_on("p-lead", &id).as_deref(), Some("viewer"));
}

#[tokio::test]
async fn a_stale_shown_role_or_a_user_without_a_role_asks_for_a_reload() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "developer");

    assert_refused(
        change(&t, "p-admin", &id, "p-dev", "lead", "viewer").await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    assert_refused(
        remove(&t, "p-admin", &id, "p-dev", "viewer").await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    assert_refused(
        change(&t, "p-admin", &id, "p-new", "lead", "viewer").await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    assert_refused(
        remove(&t, "p-admin", &id, "p-new", "viewer").await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    untouched(&t);

    // An Access tab write landing between the holder read and the checked write.
    t.authz.interfere("p-dev", &id, "viewer");
    assert_refused(
        change(&t, "p-admin", &id, "p-dev", "lead", "developer").await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    t.authz.interfere("p-dev", &id, "lead");
    assert_refused(
        remove(&t, "p-admin", &id, "p-dev", "viewer").await,
        Status::Conflict,
        MEMBER_CHANGED,
    );
    assert_eq!(t.authz.role_on("p-dev", &id).as_deref(), Some("lead"));
    untouched(&t);
}

#[tokio::test]
async fn the_last_owner_is_neither_demoted_nor_removed_and_a_global_owner_does_not_count() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", CREATOR_ROLE).await;
    t.authz.grant_on("p-dev", &id, "lead");
    t.authz.grant_globally("p-lead", CREATOR_ROLE);
    t.authz.role("keeper", &[READ, "owner"]);

    assert_refused(
        change(&t, "p-admin", &id, "p-admin", "lead", CREATOR_ROLE).await,
        Status::Conflict,
        LAST_OWNER,
    );
    assert_refused(
        remove(&t, "p-admin", &id, "p-admin", CREATOR_ROLE).await,
        Status::Conflict,
        LAST_OWNER,
    );
    untouched(&t);
    // A role that keeps owner is no demotion.
    change(&t, "p-admin", &id, "p-admin", "keeper", CREATOR_ROLE)
        .await
        .unwrap();
    assert_refused(
        remove(&t, "p-admin", &id, "p-admin", "keeper").await,
        Status::Conflict,
        LAST_OWNER,
    );
    assert_eq!(t.authz.role_on("p-admin", &id).as_deref(), Some("keeper"));
    // authz keeps the last owner: every change and remove asks it to keep `owner`.
    let owner = Some("owner".to_string());
    assert_eq!(
        t.authz.keeps(),
        vec![owner.clone(), owner.clone(), owner.clone(), owner]
    );
}

#[tokio::test]
async fn of_two_owners_one_is_removed_and_then_the_other_is_the_last() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "admin");

    remove(&t, "p-dev", &id, "p-admin", "admin").await.unwrap();
    assert_refused(
        change(&t, "p-dev", &id, "p-dev", "lead", "admin").await,
        Status::Conflict,
        LAST_OWNER,
    );
    assert_refused(
        remove(&t, "p-dev", &id, "p-dev", "admin").await,
        Status::Conflict,
        LAST_OWNER,
    );
    assert_eq!(t.authz.revoked().len(), 1);
    assert_eq!(t.authz.keeps(), vec![Some("owner".to_string()); 3]);
}

#[tokio::test]
async fn an_owner_demotes_itself_while_another_owner_remains() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, CREATOR_ROLE);

    change(&t, "p-admin", &id, "p-admin", "developer", "admin")
        .await
        .unwrap();
    assert_eq!(t.authz.role_on("p-admin", &id).as_deref(), Some("developer"));
}

#[tokio::test]
async fn change_and_remove_answer_not_found_forbidden_and_invalid_as_the_other_member_ops() {
    let Some(t) = ops(&USERS).await else { return };
    let theirs = managed_by(&t, "p-dev", "admin").await;
    t.authz.grant_on("p-new", &theirs, "viewer");
    assert_refused(
        change(&t, "p-admin", &theirs, "p-new", "developer", "viewer").await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );
    assert_refused(
        remove(&t, "p-admin", &theirs, "p-new", "viewer").await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );

    let read_only = managed_by(&t, "p-lead", "lead").await;
    t.authz.grant_on("p-new", &read_only, "viewer");
    assert_refused(
        change(&t, "p-lead", &read_only, "p-new", "viewer", "viewer").await,
        Status::Forbidden,
        MAY_NOT_MANAGE,
    );
    assert_refused(
        remove(&t, "p-lead", &read_only, "p-new", "viewer").await,
        Status::Forbidden,
        MAY_NOT_MANAGE,
    );

    let id = managed_by(&t, "p-admin", "admin").await;
    let long_user = "p".repeat(MAX_USER_ID_BYTES + 1);
    let long_role = "a".repeat(MAX_ROLE_BYTES + 1);
    for user in ["", long_user.as_str()] {
        assert_refused(
            change(&t, "p-admin", &id, user, "viewer", "viewer").await,
            Status::Invalid,
            MALFORMED_USER,
        );
        assert_refused(
            remove(&t, "p-admin", &id, user, "viewer").await,
            Status::Invalid,
            MALFORMED_USER,
        );
    }
    assert_refused(
        change(&t, "p-admin", &id, "p-new", &long_role, "viewer").await,
        Status::Invalid,
        MALFORMED_ROLE,
    );
    assert_refused(
        change(&t, "p-admin", &id, "p-new", "viewer", &long_role).await,
        Status::Invalid,
        MALFORMED_ROLE,
    );
    assert_refused(
        remove(&t, "p-admin", &id, "p-new", &long_role).await,
        Status::Invalid,
        MALFORMED_ROLE,
    );
    let malformed = t
        .user
        .remove_member(as_user("p-admin"), "zz".into(), "p-new".into(), "viewer".into())
        .await;
    assert_refused(malformed, Status::Invalid, MALFORMED_ID);
    untouched(&t);
}

/// A member holding a role lorehub never offers is judged by that role's stored actions, not as a
/// role holding nothing: `repo-creator` holds `create-repo`, which `admin` lacks.
#[tokio::test]
async fn a_member_holding_a_role_never_offered_is_changed_only_by_a_caller_holding_its_actions() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-lead", &id, CREATOR_ROLE);
    t.authz.grant_on("p-dev", &id, REPO_CREATOR_ROLE);
    t.authz.grant_on("p-new", &id, REPO_CREATOR_ROLE);

    let refused = change(&t, "p-admin", &id, "p-dev", "viewer", REPO_CREATOR_ROLE).await;
    assert_refused(refused, Status::Forbidden, MEMBER_ROLE_NOT_HELD);
    assert_refused(
        remove(&t, "p-admin", &id, "p-dev", REPO_CREATOR_ROLE).await,
        Status::Forbidden,
        MEMBER_ROLE_NOT_HELD,
    );
    untouched(&t);

    // The creator role holds the whole catalog, `create-repo` included.
    assert_eq!(
        change(&t, "p-lead", &id, "p-dev", "viewer", REPO_CREATOR_ROLE)
            .await
            .unwrap()
            .role,
        "viewer"
    );
    remove(&t, "p-lead", &id, "p-new", REPO_CREATOR_ROLE).await.unwrap();
    assert_eq!(t.authz.role_on("p-dev", &id).as_deref(), Some("viewer"));
    assert_eq!(t.authz.role_on("p-new", &id), None);
}

/// No call holds a pooled connection while it takes another: a change and a remove each finish
/// over a pool of one.
#[tokio::test]
async fn a_change_and_a_remove_each_hold_one_pooled_connection() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "viewer");
    t.authz.grant_on("p-new", &id, "viewer");
    let one = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(2))
        .connect(&dsn())
        .await
        .unwrap();
    let user = user_over(&t.pool, one, &t.authz);

    let changed = user.change_member(
        as_user("p-admin"),
        to_hex(&id),
        "p-dev".into(),
        "developer".into(),
        "viewer".into(),
    );
    assert_eq!(changed.await.unwrap().role, "developer");
    user.remove_member(as_user("p-admin"), to_hex(&id), "p-new".into(), "viewer".into())
        .await
        .unwrap();
    assert_eq!(t.authz.role_on("p-new", &id), None);
}

#[tokio::test]
async fn a_repository_dropped_during_a_member_write_is_not_found() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "viewer");

    t.authz.drop_before_write(&id);
    let added = t
        .user
        .add_member(as_user("p-admin"), to_hex(&id), "Dee#0004".into(), "viewer".into())
        .await;
    assert_refused(added, Status::NotFound, UNKNOWN_REPOSITORY);
    t.authz.grant_on("p-admin", &id, "admin");
    t.authz.grant_on("p-dev", &id, "viewer");
    t.authz.drop_before_write(&id);
    assert_refused(
        change(&t, "p-admin", &id, "p-dev", "developer", "viewer").await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );
    untouched(&t);
}

#[tokio::test]
async fn a_client_holding_owner_does_not_count_toward_the_last_owner() {
    let Some(t) = ops(&USERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("client c_bridge", &id, CREATOR_ROLE);

    assert_refused(
        change(&t, "p-admin", &id, "p-admin", "lead", "admin").await,
        Status::Conflict,
        LAST_OWNER,
    );
    assert_refused(
        remove(&t, "p-admin", &id, "p-admin", "admin").await,
        Status::Conflict,
        LAST_OWNER,
    );
    untouched(&t);
}
