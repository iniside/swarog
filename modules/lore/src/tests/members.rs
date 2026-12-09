//! The member ops over the local Postgres, an authz double that answers actions from stored roles
//! and an accounts double: members and add_member, with no bridge configured.

use super::player::{as_player, assert_refused, insert_named};
use super::*;
use crate::catalog::{role_decls, PUBLIC_ROLE, REPO_CREATOR_ROLE};
use crate::client::LazyClient;
use crate::members::{
    ABOVE_LEVEL, ALREADY_MEMBER, MALFORMED_HANDLE, MALFORMED_ROLE, MAY_NOT_MANAGE, NEEDS_OWNER, NOT_A_ROLE,
    UNKNOWN_HANDLE,
};
use crate::player::LorePlayer;
use crate::service::{Service, READ};
use crate::store::Store;
use accountsapi::Directory;
use authzapi::{AuthzQuery, AuthzWrite, GrantsPage, CREATOR_ROLE};
use loreapi::{Member, Members, Player, MAX_HANDLE_BYTES, MAX_ROLE_BYTES};
use std::sync::Mutex;

/// The anonymous client a public repository grants `public-viewer`.
const ANONYMOUS: &str = "c_anonymous";

/// A `grant_checked` as `(resource, principal, expected, role)`, the principal keyed by [`who`].
type CheckedGrant = (String, String, Option<String>, String);

/// Authz over stored roles: `actions` answers the actions of the principal's global role and of its
/// role on the resource, `holders` the grants on the resource and the global roles (flagged
/// `global`), `grant_checked` writes as authz does with `expected` None. Each principal is keyed
/// by [`who`]. Also accounts' player directory over `players` (id, handle).
#[derive(Default)]
struct MemberAuthz {
    roles: Mutex<Vec<RoleInfo>>,
    global: Mutex<HashMap<String, String>>,
    on: Mutex<HashMap<(String, String), String>>,
    checked: Mutex<Vec<CheckedGrant>>,
    players: Vec<(String, String)>,
}

impl MemberAuthz {
    /// lore's declared roles and authz's creator role, which holds the whole catalog.
    fn declared(players: &[(&str, &str)]) -> MemberAuthz {
        let mut roles: Vec<RoleInfo> =
            role_decls().into_iter().map(|d| RoleInfo { name: d.name, actions: d.actions }).collect();
        roles.push(RoleInfo { name: CREATOR_ROLE.into(), actions: ACTIONS.iter().map(|a| a.to_string()).collect() });
        let players = players.iter().map(|(id, handle)| (id.to_string(), handle.to_string())).collect();
        MemberAuthz { roles: Mutex::new(roles), players, ..MemberAuthz::default() }
    }

    /// Declares `name` with `actions`, replacing a role of that name.
    fn role(&self, name: &str, actions: &[&str]) {
        let mut roles = self.roles.lock().unwrap();
        roles.retain(|r| r.name != name);
        roles.push(RoleInfo { name: name.into(), actions: actions.iter().map(|a| a.to_string()).collect() });
    }

    fn grant_on(&self, principal: &str, id: &RepositoryId, role: &str) {
        self.on.lock().unwrap().insert((principal.into(), to_hex(id)), role.into());
    }

    fn grant_globally(&self, principal: &str, role: &str) {
        self.global.lock().unwrap().insert(principal.into(), role.into());
    }

    fn actions_of(&self, role: Option<&String>) -> Vec<String> {
        let roles = self.roles.lock().unwrap();
        role.and_then(|role| roles.iter().find(|r| r.name == *role)).map(|r| r.actions.clone()).unwrap_or_default()
    }

    fn checked(&self) -> Vec<CheckedGrant> {
        self.checked.lock().unwrap().clone()
    }

    fn summary(&self, id: &str, handle: &str) -> PlayerSummary {
        PlayerSummary {
            player_id: id.into(),
            display_name: handle.split('#').next().unwrap_or_default().into(),
            handle: handle.into(),
            online_until: String::new(),
        }
    }
}

fn principal_of(key: &str) -> Principal {
    match key.strip_prefix("client ") {
        Some(id) => Principal { kind: PrincipalKind::Client, id: id.into() },
        None => Principal { kind: PrincipalKind::User, id: key.into() },
    }
}

#[async_trait]
impl AuthzQuery for MemberAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        assert_eq!(kind, KIND);
        let key = who(&principal);
        let global = self.actions_of(self.global.lock().unwrap().get(&key));
        let on = resource.and_then(|resource| self.on.lock().unwrap().get(&(key, resource)).cloned());
        Ok(Actions { global, resource: self.actions_of(on.as_ref()) })
    }

    async fn resources_for(&self, _: Principal, _: String, _: String, _: Option<String>, _: u32) -> Result<Resources, Error> {
        unreachable!("the member ops list no resources")
    }

    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        assert_eq!(kind, KIND);
        Ok(self.roles.lock().unwrap().clone())
    }

    async fn holders(&self, kind: String, resource: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        assert_eq!(kind, KIND);
        let on = self.on.lock().unwrap();
        let mut holders: Vec<Holder> = on
            .iter()
            .filter(|((_, held), _)| *held == resource)
            .map(|((key, _), role)| Holder { principal: principal_of(key), role: role.clone(), global: false })
            .collect();
        let global = self.global.lock().unwrap();
        holders.extend(global.iter().map(|(key, role)| Holder { principal: principal_of(key), role: role.clone(), global: true }));
        Ok(HoldersPage { holders, next: None })
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the member ops list no holders of the kind")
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
        unreachable!("add_member revokes nothing")
    }

    async fn grant_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        expected: Option<String>,
        role: String,
    ) -> Result<(), Error> {
        assert_eq!((kind.as_str(), expected.as_deref()), (KIND, None), "add_member expects no role");
        let key = (who(&principal), resource.clone());
        if self.on.lock().unwrap().contains_key(&key) {
            return Err(Error::conflict(authzapi::ALREADY_GRANTED));
        }
        self.checked.lock().unwrap().push((resource, key.0.clone(), expected, role.clone()));
        self.on.lock().unwrap().insert(key, role);
        Ok(())
    }

    async fn revoke_checked(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("add_member revokes nothing")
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
    async fn players_by_id(&self, ids: Vec<String>) -> Result<Vec<PlayerSummary>, Error> {
        let found = self.players.iter().filter(|(id, _)| ids.contains(id));
        Ok(found.map(|(id, handle)| self.summary(id, handle)).collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<PlayerSummary>, Error> {
        let found = self.players.iter().find(|(_, held)| held.eq_ignore_ascii_case(&handle));
        Ok(found.map(|(id, handle)| self.summary(id, handle)))
    }
}

struct Ops {
    pool: PgPool,
    authz: Arc<MemberAuthz>,
    player: LorePlayer,
}

/// The player ops with no bridge over a migrated pool and `players` as accounts knows them; `None`
/// without a local Postgres.
async fn ops(players: &[(&str, &str)]) -> Option<Ops> {
    let pool = test_pool().await?;
    let dsn = std::env::var("DATABASE_URL")
        .unwrap_or_else(|_| "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable".into());
    asyncevents::Plane::new(pool.clone(), dsn).unwrap().migrate().await.unwrap();
    Lore::with_env(login_env()).migrate(&Context::with_db(pool.clone())).await.unwrap();
    let authz = Arc::new(MemberAuthz::declared(players));
    let player = LorePlayer {
        svc: Arc::new(Service::new(pool.clone(), Arc::new(bus::Bus::new()), authz.clone(), authz.clone())),
        store: Store::new(pool.clone()),
        query: authz.clone(),
        write: authz.clone(),
        bridge: None,
        client: LazyClient::default(),
        public_client: Some(ANONYMOUS.into()),
        players: authz.clone(),
    };
    Some(Ops { pool, authz, player })
}

const PLAYERS: [(&str, &str); 4] =
    [("p-admin", "Ada#0001"), ("p-dev", "bob#0002"), ("p-lead", "Cy#0003"), ("p-new", "Dee#0004")];

/// A granted repository the caller manages, with `role` there.
async fn managed_by(t: &Ops, caller: &str, role: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.pool, &id, "games/members").await;
    t.authz.grant_on(caller, &id, role);
    id
}

fn strings(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

// Members.

#[tokio::test]
async fn members_names_player_holders_by_handle_without_a_bridge_and_leaves_out_clients_and_global_roles() {
    let Some(t) = ops(&PLAYERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "developer");
    t.authz.grant_on("p-gone", &id, "viewer");
    t.authz.grant_on(&format!("client {ANONYMOUS}"), &id, PUBLIC_ROLE);
    t.authz.grant_on("client c_tool", &id, "developer");
    t.authz.grant_globally("p-lead", "lead");

    let members = t.player.members(as_player("p-admin"), to_hex(&id)).await.unwrap();
    let member = |player: &str, handle: &str, role: &str| Member { player: player.into(), handle: handle.into(), role: role.into() };
    assert_eq!(
        members.members,
        vec![
            member("p-gone", "a deleted player", "viewer"),
            member("p-admin", "Ada#0001", "admin"),
            member("p-dev", "bob#0002", "developer"),
        ],
        "players on the repository by handle, case-insensitively; no client and no global role",
    );
    assert_eq!(
        members.grantable,
        strings(&["viewer", "developer", "lead", "admin", CREATOR_ROLE]),
        "the admin preset holds owner: every offered role, never {REPO_CREATOR_ROLE} or {PUBLIC_ROLE}",
    );
}

#[tokio::test]
async fn a_caller_below_owner_is_offered_only_presets_at_or_below_its_level() {
    let Some(t) = ops(&PLAYERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "admin"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    let members = t.player.members(as_player("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(members.grantable, strings(&["viewer", "developer"]), "level developer, no owner");
}

#[tokio::test]
async fn the_level_follows_the_stored_preset_actions_not_the_preset_names() {
    let Some(t) = ops(&PLAYERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "admin"]);
    t.authz.role("developer", &[READ, "presign", "write", "migrate"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    let members = t.player.members(as_player("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(members.grantable, strings(&["viewer"]), "the edited developer holds migrate, which the caller lacks");
    let added = t.player.add_member(as_player("p-admin"), to_hex(&id), "Dee#0004".into(), "developer".into()).await;
    assert_refused(added, Status::Forbidden, ABOVE_LEVEL);
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn global_roles_count_toward_reading_managing_and_the_level() {
    let Some(t) = ops(&PLAYERS).await else { return };
    let id = fresh_id(&t.pool).await;
    insert_named(&t.pool, &id, "games/global").await;
    t.authz.grant_globally("p-admin", "admin");

    let members = t.player.members(as_player("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(members, Members { members: Vec::new(), grantable: strings(&["viewer", "developer", "lead", "admin", CREATOR_ROLE]) });
}

#[tokio::test]
async fn a_reader_without_admin_or_owner_may_not_manage_members() {
    let Some(t) = ops(&PLAYERS).await else { return };
    let id = managed_by(&t, "p-lead", "lead").await;

    assert_refused(t.player.members(as_player("p-lead"), to_hex(&id)).await, Status::Forbidden, MAY_NOT_MANAGE);
    let added = t.player.add_member(as_player("p-lead"), to_hex(&id), "Dee#0004".into(), "viewer".into()).await;
    assert_refused(added, Status::Forbidden, MAY_NOT_MANAGE);
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn another_players_unknown_or_pending_repository_is_not_found() {
    let Some(t) = ops(&PLAYERS).await else { return };
    let theirs = managed_by(&t, "p-dev", "admin").await;
    let unknown = fresh_id(&t.pool).await;
    let pending = fresh_id(&t.pool).await;
    sqlx::query("INSERT INTO lore.repositories (id, name, registered_by, granted) VALUES ($1, 'games/pending', 'p0', false)")
        .bind(&pending[..])
        .execute(&t.pool)
        .await
        .unwrap();
    t.authz.grant_on("p-admin", &pending, "admin");

    for id in [theirs, unknown, pending] {
        let members = t.player.members(as_player("p-admin"), to_hex(&id)).await;
        assert_refused(members, Status::NotFound, UNKNOWN_REPOSITORY);
        let added = t.player.add_member(as_player("p-admin"), to_hex(&id), "Dee#0004".into(), "viewer".into()).await;
        assert_refused(added, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    assert_refused(t.player.members(as_player("p-admin"), "zz".into()).await, Status::Invalid, MALFORMED_ID);
    assert!(t.authz.checked().is_empty());
}

// Add member.

#[tokio::test]
async fn add_member_grants_the_role_to_the_handles_player_through_the_checked_grant() {
    let Some(t) = ops(&PLAYERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "admin"]);
    let id = managed_by(&t, "p-admin", "manager").await;

    let added = t.player.add_member(as_player("p-admin"), to_hex(&id), "dee#0004".into(), "developer".into()).await.unwrap();
    assert_eq!(added, Member { player: "p-new".into(), handle: "Dee#0004".into(), role: "developer".into() });
    assert_eq!(t.authz.checked(), vec![(to_hex(&id), "p-new".to_string(), None, "developer".to_string())]);
}

#[tokio::test]
async fn add_member_refuses_a_role_above_the_level_holding_owner_or_outside_the_presets_without_owner() {
    let Some(t) = ops(&PLAYERS).await else { return };
    t.authz.role("manager", &[READ, "presign", "write", "admin"]);
    t.authz.role("tester", &[READ]);
    let id = managed_by(&t, "p-admin", "manager").await;

    for (role, refusal) in [("lead", ABOVE_LEVEL), ("admin", NEEDS_OWNER), (CREATOR_ROLE, NEEDS_OWNER), ("tester", NEEDS_OWNER)] {
        let added = t.player.add_member(as_player("p-admin"), to_hex(&id), "Dee#0004".into(), role.into()).await;
        assert_refused(added, Status::Forbidden, refusal);
    }
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn an_owner_gives_a_role_outside_the_presets_and_the_creator_role() {
    let Some(t) = ops(&PLAYERS).await else { return };
    t.authz.role("tester", &[READ]);
    let id = managed_by(&t, "p-admin", CREATOR_ROLE).await;

    let members = t.player.members(as_player("p-admin"), to_hex(&id)).await.unwrap();
    assert_eq!(members.grantable, strings(&["viewer", "developer", "lead", "admin", CREATOR_ROLE, "tester"]));
    t.player.add_member(as_player("p-admin"), to_hex(&id), "Dee#0004".into(), "tester".into()).await.unwrap();
    t.player.add_member(as_player("p-admin"), to_hex(&id), "bob#0002".into(), CREATOR_ROLE.into()).await.unwrap();
    assert_eq!(t.authz.checked().len(), 2);
}

#[tokio::test]
async fn add_member_refuses_an_unknown_handle_or_role_and_over_long_input() {
    let Some(t) = ops(&PLAYERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    let add = |handle: String, role: &str| t.player.add_member(as_player("p-admin"), to_hex(&id), handle, role.into());

    assert_refused(add("Nobody#9999".into(), "viewer").await, Status::Invalid, UNKNOWN_HANDLE);
    for role in ["", "nonsense", REPO_CREATOR_ROLE, PUBLIC_ROLE] {
        assert_refused(add("Dee#0004".into(), role).await, Status::Invalid, NOT_A_ROLE);
    }
    assert_refused(add("a".repeat(MAX_HANDLE_BYTES + 1), "viewer").await, Status::Invalid, MALFORMED_HANDLE);
    assert_refused(add("Dee#0004".into(), &"a".repeat(MAX_ROLE_BYTES + 1)).await, Status::Invalid, MALFORMED_ROLE);
    assert!(t.authz.checked().is_empty());
}

#[tokio::test]
async fn add_member_refuses_a_player_who_already_holds_a_role_with_a_reload_message() {
    let Some(t) = ops(&PLAYERS).await else { return };
    let id = managed_by(&t, "p-admin", "admin").await;
    t.authz.grant_on("p-dev", &id, "viewer");

    for role in ["viewer", "developer"] {
        let added = t.player.add_member(as_player("p-admin"), to_hex(&id), "bob#0002".into(), role.into()).await;
        assert_refused(added, Status::Conflict, ALREADY_MEMBER);
    }
    assert!(t.authz.checked().is_empty());
}
