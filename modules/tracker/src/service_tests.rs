//! The project ops against the local Postgres and an in-memory authz double.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use authzapi::{
    Actions, AuthzQuery, AuthzWrite, GrantsPage, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo,
};
use opsapi::{Error, Identity, Status};
use pgpipe::Pipe;
use trackerapi::{User, ADMIN, CREATE_PROJECT, READ};

use crate::schema::migrate;
use crate::schema_tests::DB_LOCK;
use crate::service::{
    Projects, CONFIRM_MISMATCH, KIND_NOT_DECLARED, MALFORMED_CURSOR, MAY_NOT_ADMINISTER, MAY_NOT_CREATE,
    NEGATIVE_LIMIT, REGISTRATION_PENDING, UNKNOWN_PROJECT, VISIBILITY_CHANGED, VISIBILITY_UNCHANGED,
};
use crate::store::{self, ProjectRow};

const ALICE: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
const CAROL: &str = "00000000-0000-4000-8000-00000000000c";
const PROJECT_ACTIONS: [&str; 4] = ["read", "write", "decide", "admin"];

/// Global roles and per-project grants by user id. `grant_answers` answers `grant_creator` first
/// and `drop_answers` `drop_resource`; `down` answers every query with `down`'s error.
#[derive(Default)]
struct FakeAuthz {
    global: Mutex<HashMap<String, Vec<String>>>,
    on: Mutex<HashMap<(String, String), Vec<String>>>,
    grant_answers: Mutex<Vec<Error>>,
    drop_answers: Mutex<Vec<Error>>,
    down: Mutex<Option<Error>>,
    dropped: Mutex<Vec<String>>,
}

impl FakeAuthz {
    fn holds_globally(&self, user: &str, actions: &[&str]) {
        self.global.lock().unwrap().insert(user.into(), actions.iter().map(|a| a.to_string()).collect());
    }

    fn holds_on(&self, user: &str, project: &str, actions: &[&str]) {
        let actions = actions.iter().map(|a| a.to_string()).collect();
        self.on.lock().unwrap().insert((user.into(), project.into()), actions);
    }

    fn held_on(&self, user: &str, project: &str) -> Option<Vec<String>> {
        self.on.lock().unwrap().get(&(user.to_string(), project.to_string())).cloned()
    }

    fn down(&self) -> Result<(), Error> {
        match self.down.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl AuthzWrite for FakeAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the project ops write no unchecked grant")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the project ops revoke nothing")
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
        unreachable!("the project ops write no checked grant")
    }

    async fn revoke_checked(&self, _: String, _: String, _: Principal, _: String, _: Option<String>) -> Result<(), Error> {
        unreachable!("the project ops write no checked revoke")
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        unreachable!("the project ops write no global role")
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the project ops write no global role")
    }

    async fn grant_creator(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        if let Some(e) = self.grant_answers.lock().unwrap().pop() {
            return Err(e);
        }
        self.holds_on(&principal.id, &resource, &trackerapi::ACTIONS);
        Ok(())
    }

    async fn drop_resource(&self, kind: String, resource: String) -> Result<(), Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        if let Some(e) = self.drop_answers.lock().unwrap().pop() {
            return Err(e);
        }
        self.on.lock().unwrap().retain(|(_, on), _| *on != resource);
        self.dropped.lock().unwrap().push(resource);
        Ok(())
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, kind: String, resource: Option<String>) -> Result<Actions, Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        let global = self.global.lock().unwrap().get(&principal.id).cloned().unwrap_or_default();
        let resource = resource.and_then(|on| self.held_on(&principal.id, &on)).unwrap_or_default();
        Ok(Actions { global, resource })
    }

    async fn resources_for(
        &self,
        principal: Principal,
        kind: String,
        action: String,
        cursor: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        if self.global.lock().unwrap().get(&principal.id).is_some_and(|held| held.contains(&action)) {
            return Ok(Resources::All);
        }
        let mut resources: Vec<String> = self
            .on
            .lock()
            .unwrap()
            .iter()
            .filter(|((user, _), held)| *user == principal.id && held.contains(&action))
            .map(|((_, on), _)| on.clone())
            .collect();
        resources.sort();
        // One resource a page, so a caller that reads one page only misses the rest.
        let start: usize = cursor.map_or(0, |at| at.parse().unwrap());
        let end = (start + 1).min(resources.len());
        let next = (end < resources.len()).then(|| end.to_string());
        Ok(Resources::Only { resources: resources[start..end].to_vec(), next })
    }

    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unreachable!("the project ops ask for no roles")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the project ops ask for no holders")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the project ops ask for no holders")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("the project ops ask for no global role")
    }

    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unreachable!("the project ops ask for no grants of a principal")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the project ops ask for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the project ops ask for no audience access")
    }
}

struct Fixture {
    projects: Projects,
    authz: Arc<FakeAuthz>,
    pipe: Pipe,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

/// An empty `tracker.projects`, held for the test against the schema tests' drops.
async fn fixture() -> Fixture {
    let lock = DB_LOCK.lock().await;
    assert!(!testdb::skip_allowed(), "tracker tests require strict testdb");
    let pool = testdb::test_pool().await.expect("live Postgres required");
    migrate(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.projects").execute(&pool).await.unwrap();
    let pipe = testdb::test_pipe().await.expect("live Postgres required");
    let authz = Arc::new(FakeAuthz::default());
    authz.holds_globally(ALICE, &[CREATE_PROJECT]);
    let projects = Projects { pipe: pipe.clone(), query: authz.clone(), write: authz.clone() };
    Fixture { projects, authz, pipe, _lock: lock }
}

fn who(user: &str) -> Identity {
    Identity::user(user)
}

impl Fixture {
    async fn create(&self, user: &str, key: &str, public: bool) -> Result<trackerapi::Project, Error> {
        self.projects.create(who(user), key.into(), format!("{key} name"), String::new(), public).await
    }

    async fn row(&self, key: &str) -> Option<ProjectRow> {
        store::by_key(&self.pipe, key).await.unwrap()
    }

    /// A pending row of `ALICE`: her create whose grant answered Unavailable.
    async fn pending(&self, key: &str, public: bool) -> ProjectRow {
        self.authz.grant_answers.lock().unwrap().push(Error::unavailable("authz down"));
        let err = self.create(ALICE, key, public).await.unwrap_err();
        assert_eq!(err.status, Status::Unavailable);
        let row = self.row(key).await.expect("the unanswered grant leaves the row");
        assert!(!row.granted);
        row
    }
}

fn assert_refused(result: Result<impl std::fmt::Debug, Error>, status: Status, msg: &str) {
    let err = result.unwrap_err();
    assert_eq!((err.status, err.msg.as_str()), (status, msg));
}

#[tokio::test]
async fn create_grants_the_creator_and_marks_the_row() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    assert_eq!((created.key.as_str(), created.public), ("SWG", false));
    assert_eq!(created.actions, PROJECT_ACTIONS);
    assert!(f.row("SWG").await.unwrap().granted);
    assert!(f.authz.held_on(ALICE, &created.id).is_some());
    assert_eq!(f.projects.get(who(ALICE), created.id.clone()).await.unwrap(), created);
}

#[tokio::test]
async fn create_without_create_project_is_forbidden_and_writes_nothing() {
    let f = fixture().await;
    f.authz.holds_globally(BOB, &[READ, ADMIN]);
    assert_refused(f.create(BOB, "SWG", false).await, Status::Forbidden, MAY_NOT_CREATE);
    assert!(f.row("SWG").await.is_none());
}

#[tokio::test]
async fn a_duplicate_key_is_invalid_naming_the_key() {
    let f = fixture().await;
    f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    for user in [ALICE, BOB] {
        let err = f.create(user, "SWG", true).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid);
        assert!(err.msg.contains("SWG"), "{}", err.msg);
    }
}

#[tokio::test]
async fn the_same_callers_repeat_finishes_a_pending_create() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    assert_eq!(created.id, pending.id, "the repeat finishes the row, never a second one");
    assert!(f.row("SWG").await.unwrap().granted);
    assert!(f.authz.held_on(ALICE, &pending.id).is_some());
}

#[tokio::test]
async fn an_unanswered_creator_grant_keeps_the_row_pending() {
    let f = fixture().await;
    f.authz.grant_answers.lock().unwrap().push(Error::unavailable("authz down"));
    assert_refused(f.create(ALICE, "SWG", true).await, Status::Unavailable, "authz down");
    let row = f.row("SWG").await.expect("the unanswered grant may have landed, so the row stays");
    assert_eq!((row.granted, row.registered_by.as_str(), row.public), (false, ALICE, true));
    assert!(f.authz.held_on(ALICE, &row.id).is_none());
}

#[tokio::test]
async fn the_same_callers_changed_repeat_finishes_a_pending_create_with_its_fields() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    let created = f
        .projects
        .create(who(ALICE), "SWG".into(), "Swarog".into(), "the backend".into(), true)
        .await
        .unwrap();
    assert_eq!(created.id, pending.id, "the repeat finishes the row, never a second one");
    assert_eq!((created.name.as_str(), created.description.as_str(), created.public), ("Swarog", "the backend", true));
    let row = f.row("SWG").await.unwrap();
    assert_eq!((row.id.as_str(), row.name.as_str(), row.granted), (pending.id.as_str(), "Swarog", true));
    assert!(f.authz.held_on(ALICE, &pending.id).is_some());
}

#[tokio::test]
async fn another_callers_create_of_a_pending_key_is_unavailable() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    assert_refused(f.create(BOB, "SWG", false).await, Status::Unavailable, REGISTRATION_PENDING);
    assert_eq!(f.row("SWG").await, Some(pending), "the pending row stays ALICE's");
}

#[tokio::test]
async fn a_refused_creator_grant_deletes_the_pending_row() {
    let f = fixture().await;
    f.authz.grant_answers.lock().unwrap().push(Error::not_found(authzapi::UNKNOWN_USER));
    assert_refused(f.create(ALICE, "SWG", false).await, Status::NotFound, authzapi::UNKNOWN_USER);
    assert!(f.row("SWG").await.is_none());
}

#[tokio::test]
async fn a_pending_row_is_deleted_by_a_global_admin_and_hidden_from_others() {
    let f = fixture().await;
    let pending = f.pending("SWG", false).await;
    assert_refused(f.projects.get(who(ALICE), pending.id.clone()).await, Status::NotFound, UNKNOWN_PROJECT);
    let public = f.pending("PUB", true).await;
    assert_refused(f.projects.get(who(BOB), public.id).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(
        f.projects.delete(who(ALICE), pending.id.clone(), "SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    f.authz.holds_globally(CAROL, &[READ, ADMIN]);
    assert_refused(f.projects.get(who(CAROL), pending.id.clone()).await, Status::Unavailable, REGISTRATION_PENDING);
    f.projects.delete(who(CAROL), pending.id.clone(), "SWG".into()).await.unwrap();
    assert!(f.row("SWG").await.is_none());
    assert_eq!(*f.authz.dropped.lock().unwrap(), [pending.id.as_str()]);
    // ALICE's repeat now inserts a new project under a new id.
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    assert_ne!(created.id, pending.id);
}

#[tokio::test]
async fn delete_needs_admin_and_the_key_then_drops_the_resource() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.holds_on(BOB, &created.id, &[READ]);
    assert_refused(
        f.projects.delete(who(BOB), created.id.clone(), "SWG".into()).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
    assert_refused(
        f.projects.delete(who(ALICE), created.id.clone(), "SW".into()).await,
        Status::Invalid,
        CONFIRM_MISMATCH,
    );
    assert!(f.row("SWG").await.is_some());
    f.projects.delete(who(ALICE), created.id.clone(), "SWG".into()).await.unwrap();
    assert!(f.row("SWG").await.is_none());
    assert_eq!(*f.authz.dropped.lock().unwrap(), [created.id.as_str()]);
    assert!(f.authz.held_on(ALICE, &created.id).is_none());
}

#[tokio::test]
async fn an_admins_repeat_delete_drops_the_grants_a_failed_drop_left() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    f.authz.drop_answers.lock().unwrap().push(Error::unavailable("authz down"));
    assert_refused(
        f.projects.delete(who(ALICE), created.id.clone(), "SWG".into()).await,
        Status::Unavailable,
        "authz down",
    );
    assert!(f.row("SWG").await.is_none());
    assert!(f.authz.held_on(ALICE, &created.id).is_some(), "the failed drop left the grants");
    f.authz.holds_on(BOB, &created.id, &[READ]);
    assert_refused(
        f.projects.delete(who(BOB), created.id.clone(), "SWG".into()).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    assert!(f.authz.dropped.lock().unwrap().is_empty(), "a non-admin drops nothing");
    f.projects.delete(who(ALICE), created.id.clone(), "SWG".into()).await.unwrap();
    assert_eq!(*f.authz.dropped.lock().unwrap(), [created.id.as_str()]);
    assert!(f.authz.held_on(ALICE, &created.id).is_none());
}

#[tokio::test]
async fn a_private_project_is_not_found_for_a_non_member() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    let id = created.id.clone();
    assert_refused(f.projects.get(who(BOB), id.clone()).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(f.projects.delete(who(BOB), id.clone(), "SWG".into()).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(
        f.projects.set_visibility(who(BOB), id.clone(), true, false).await,
        Status::NotFound,
        UNKNOWN_PROJECT,
    );
    let missing = "00000000-0000-4000-8000-000000000999".to_string();
    assert_refused(f.projects.get(who(BOB), missing).await, Status::NotFound, UNKNOWN_PROJECT);
    assert_refused(f.projects.get(who(BOB), "not-a-uuid".into()).await, Status::NotFound, UNKNOWN_PROJECT);
}

#[tokio::test]
async fn a_public_project_is_read_by_anyone_and_administered_by_its_admins_only() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", true).await.unwrap();
    let seen = f.projects.get(who(BOB), created.id.clone()).await.unwrap();
    assert!(seen.public);
    assert!(seen.actions.is_empty(), "visibility grants no action");
    assert_refused(
        f.projects.set_visibility(who(BOB), created.id.clone(), false, true).await,
        Status::Forbidden,
        MAY_NOT_ADMINISTER,
    );
}

#[tokio::test]
async fn set_visibility_needs_admin_and_refuses_a_stale_form() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", false).await.unwrap();
    let id = created.id.clone();
    f.authz.holds_on(BOB, &id, &[READ]);
    assert_refused(f.projects.set_visibility(who(BOB), id.clone(), true, false).await, Status::Forbidden, MAY_NOT_ADMINISTER);
    assert_refused(
        f.projects.set_visibility(who(ALICE), id.clone(), true, true).await,
        Status::Invalid,
        VISIBILITY_UNCHANGED,
    );
    assert_refused(
        f.projects.set_visibility(who(ALICE), id.clone(), false, true).await,
        Status::Conflict,
        VISIBILITY_CHANGED,
    );
    assert!(!f.row("SWG").await.unwrap().public);
    f.projects.set_visibility(who(ALICE), id.clone(), true, false).await.unwrap();
    assert!(f.row("SWG").await.unwrap().public);
}

#[tokio::test]
async fn an_unreachable_authz_or_an_undeclared_kind_allows_nothing() {
    let f = fixture().await;
    let created = f.create(ALICE, "SWG", true).await.unwrap();
    for (e, msg) in [
        (Error::unavailable("authz down"), "authz down"),
        (Error::not_found(authzapi::UNKNOWN_KIND), KIND_NOT_DECLARED),
    ] {
        *f.authz.down.lock().unwrap() = Some(e);
        assert_refused(f.create(ALICE, "OTHER", false).await, Status::Unavailable, msg);
        assert_refused(f.projects.get(who(BOB), created.id.clone()).await, Status::Unavailable, msg);
        assert_refused(f.projects.list(who(BOB), String::new(), 0).await, Status::Unavailable, msg);
    }
    assert!(f.row("OTHER").await.is_none());
}

#[tokio::test]
async fn list_pages_the_readable_granted_projects_by_key() {
    let f = fixture().await;
    f.authz.holds_globally(BOB, &[CREATE_PROJECT]);
    let mine_a = f.create(ALICE, "AAA", false).await.unwrap();
    let mine_c = f.create(ALICE, "CCC", false).await.unwrap();
    f.create(BOB, "BBB", false).await.unwrap();
    let public = f.create(BOB, "DDD", true).await.unwrap();
    f.pending("EEE", true).await;
    f.authz.holds_on(CAROL, &mine_c.id, &[READ]);

    let mut seen = Vec::new();
    let mut cursor = String::new();
    loop {
        let page = f.projects.list(who(ALICE), cursor, 1).await.unwrap();
        assert!(page.projects.len() <= 1);
        seen.extend(page.projects.iter().map(|p| p.key.clone()));
        if page.next.is_empty() {
            break;
        }
        cursor = page.next;
    }
    assert_eq!(seen, ["AAA", "CCC", "DDD"]);

    let carol = f.projects.list(who(CAROL), String::new(), 0).await.unwrap();
    let keys: Vec<&str> = carol.projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys, ["CCC", "DDD"], "every read grant, past the first authz page, and the public one");
    assert_eq!(carol.projects[0].actions, ["read"]);
    assert!(carol.next.is_empty());

    f.authz.holds_globally(CAROL, &[READ]);
    let all = f.projects.list(who(CAROL), String::new(), 0).await.unwrap();
    let keys: Vec<&str> = all.projects.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys, ["AAA", "BBB", "CCC", "DDD"], "a global reader reads every granted project");
    assert_eq!((mine_a.public, public.public), (false, true));
}

#[tokio::test]
async fn list_refuses_a_negative_limit_and_a_malformed_cursor() {
    let f = fixture().await;
    assert_refused(f.projects.list(who(ALICE), String::new(), -1).await, Status::Invalid, NEGATIVE_LIMIT);
    for cursor in ["swg", "A", &"A".repeat(300)] {
        assert_refused(f.projects.list(who(ALICE), cursor.to_string(), 0).await, Status::Invalid, MALFORMED_CURSOR);
    }
}
