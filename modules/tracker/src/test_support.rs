//! The project, member, area and item ops' fixture: the local Postgres, an in-memory authz and an
//! in-memory accounts directory.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use accountsapi::{AgentParent, Agents, Directory, UserSummary, MAX_LOOKUP_IDS};
use async_trait::async_trait;
use authzapi::{
    Actions, AuthzQuery, AuthzWrite, GrantsPage, Holder, HoldersPage, Principal, PrincipalKind, ResourceAccess,
    Resources, RoleInfo, CREATOR_ROLE,
};
use opsapi::{Error, Identity, Status};
use pgpipe::Pipe;
use trackerapi::{DocSection, DocStep, Items, User, ACTIONS, CREATE_PROJECT, DEFAULT_ROLES, PROJECT_CREATOR_ROLE};

use crate::items::CreateItem;
use crate::schema::migrate;
use crate::schema_tests::DB_LOCK;
use crate::service::Projects;
use crate::store::{self, ProjectRow};

pub(crate) const ALICE: &str = "00000000-0000-4000-8000-00000000000a";
pub(crate) const BOB: &str = "00000000-0000-4000-8000-00000000000b";
pub(crate) const CAROL: &str = "00000000-0000-4000-8000-00000000000c";
/// A user with a handle who is nobody's agent until a test calls [`FakeAgents::owns`].
pub(crate) const AGENT: &str = "00000000-0000-4000-8000-00000000000d";
/// A second user with a handle who is nobody's agent until a test calls [`FakeAgents::owns`].
pub(crate) const AGENT2: &str = "00000000-0000-4000-8000-00000000ad02";
pub(crate) const PROJECT_ACTIONS: [&str; 4] = ["read", "write", "decide", "admin"];

/// Global actions and per-project roles by user id, and the kind's roles; `lore_global` and
/// `lore_on` answer the lorehub kind's actions by user id (and repository), and `lore_undeclared`
/// answers it as authz does before lorehub declares it. `grant_answers` answers
/// `grant_creator` first and `drop_answers` `drop_resource`; `down` answers every query with
/// `down`'s error. The checked writes keep `keep` as authz does: a write leaving no user holding
/// that action on the project where one did is Conflict `LAST_HOLDER`.
pub(crate) struct FakeAuthz {
    pub(crate) global: Mutex<HashMap<String, Vec<String>>>,
    on: Mutex<HashMap<(String, String), String>>,
    pub(crate) roles: Mutex<Vec<RoleInfo>>,
    pub(crate) grant_answers: Mutex<Vec<Error>>,
    pub(crate) drop_answers: Mutex<Vec<Error>>,
    pub(crate) down: Mutex<Option<Error>>,
    pub(crate) dropped: Mutex<Vec<String>>,
    pub(crate) lore_global: Mutex<HashMap<String, Vec<String>>>,
    pub(crate) lore_on: Mutex<HashMap<(String, String), Vec<String>>>,
    pub(crate) lore_undeclared: AtomicBool,
}

impl Default for FakeAuthz {
    fn default() -> Self {
        let role = |name: &str, actions: &[&str]| RoleInfo {
            name: name.to_string(),
            actions: actions.iter().map(|a| a.to_string()).collect(),
        };
        let mut roles = vec![
            role(CREATOR_ROLE, &ACTIONS),
            role(PROJECT_CREATOR_ROLE, &[CREATE_PROJECT]),
        ];
        roles.extend(DEFAULT_ROLES.iter().map(|(name, actions)| role(name, actions)));
        FakeAuthz {
            global: Mutex::default(),
            on: Mutex::default(),
            roles: Mutex::new(roles),
            grant_answers: Mutex::default(),
            drop_answers: Mutex::default(),
            down: Mutex::default(),
            dropped: Mutex::default(),
            lore_global: Mutex::default(),
            lore_on: Mutex::default(),
            lore_undeclared: AtomicBool::new(false),
        }
    }
}

impl FakeAuthz {
    pub(crate) fn holds_globally(&self, user: &str, actions: &[&str]) {
        self.global
            .lock()
            .unwrap()
            .insert(user.into(), actions.iter().map(|a| a.to_string()).collect());
    }

    pub(crate) fn holds_lore_on(&self, user: &str, repository: &str, actions: &[&str]) {
        let actions = actions.iter().map(|a| a.to_string()).collect();
        self.lore_on
            .lock()
            .unwrap()
            .insert((user.into(), repository.into()), actions);
    }

    pub(crate) fn grants(&self, user: &str, project: &str, role: &str) {
        self.on
            .lock()
            .unwrap()
            .insert((user.into(), project.into()), role.into());
    }

    pub(crate) fn revokes(&self, user: &str, project: &str) {
        self.on.lock().unwrap().remove(&(user.to_string(), project.to_string()));
    }

    pub(crate) fn role_on(&self, user: &str, project: &str) -> Option<String> {
        self.on
            .lock()
            .unwrap()
            .get(&(user.to_string(), project.to_string()))
            .cloned()
    }

    /// The actions of `user`'s role on `project`; `None` without one.
    pub(crate) fn held_on(&self, user: &str, project: &str) -> Option<Vec<String>> {
        self.role_on(user, project).map(|role| self.actions_of(&role))
    }

    fn actions_of(&self, role: &str) -> Vec<String> {
        let roles = self.roles.lock().unwrap();
        roles
            .iter()
            .find(|r| r.name == role)
            .map(|r| r.actions.clone())
            .unwrap_or_default()
    }

    fn down(&self) -> Result<(), Error> {
        match self.down.lock().unwrap().clone() {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// The users holding `action` on `project` were `user`'s role there `role`.
    fn keepers(&self, project: &str, user: &str, role: Option<&str>, action: &str) -> usize {
        let on = self.on.lock().unwrap().clone();
        let mut held: HashMap<String, String> = on
            .into_iter()
            .filter(|((_, p), _)| p == project)
            .map(|((u, _), r)| (u, r))
            .collect();
        match role {
            Some(role) => held.insert(user.to_string(), role.to_string()),
            None => held.remove(user),
        };
        held.values()
            .filter(|role| self.actions_of(role).iter().any(|a| a == action))
            .count()
    }

    /// Writes `role` (or none) for `principal` on `resource` unless `keep` refuses it.
    fn write_checked(
        &self,
        resource: &str,
        principal: &Principal,
        role: Option<&str>,
        keep: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!(principal.kind, PrincipalKind::User);
        if self.dropped.lock().unwrap().iter().any(|d| d == resource) {
            return Err(Error::conflict(authzapi::RESOURCE_DROPPED));
        }
        if let Some(action) = keep {
            let before = self.role_on(&principal.id, resource);
            let now = self.keepers(resource, &principal.id, before.as_deref(), &action);
            if now > 0 && self.keepers(resource, &principal.id, role, &action) == 0 {
                return Err(Error::conflict(authzapi::LAST_HOLDER));
            }
        }
        let key = (principal.id.clone(), resource.to_string());
        match role {
            Some(role) => self.on.lock().unwrap().insert(key, role.to_string()),
            None => self.on.lock().unwrap().remove(&key),
        };
        Ok(())
    }
}

#[async_trait]
impl AuthzWrite for FakeAuthz {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the tracker writes no unchecked grant")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the tracker writes no unchecked revoke")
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
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        match (self.role_on(&principal.id, &resource), expected) {
            (Some(_), None) => return Err(Error::conflict(authzapi::ALREADY_GRANTED)),
            (held, Some(expected)) if held.as_deref() != Some(expected.as_str()) || expected == role => {
                return Err(Error::conflict(authzapi::GRANT_CHANGED));
            }
            _ => {}
        }
        self.write_checked(&resource, &principal, Some(&role), keep)
    }

    async fn revoke_checked(
        &self,
        kind: String,
        resource: String,
        principal: Principal,
        shown: String,
        keep: Option<String>,
    ) -> Result<(), Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        if self.role_on(&principal.id, &resource).as_deref() != Some(shown.as_str()) {
            return Err(Error::conflict(authzapi::GRANT_CHANGED));
        }
        self.write_checked(&resource, &principal, None, keep)
    }

    async fn grant_global_checked(&self, _: String, _: Principal, _: Option<String>, _: String) -> Result<(), Error> {
        unreachable!("the tracker writes no global role")
    }

    async fn revoke_global_checked(&self, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the tracker writes no global role")
    }

    async fn grant_creator(&self, kind: String, resource: String, principal: Principal) -> Result<(), Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        if let Some(e) = self.grant_answers.lock().unwrap().pop() {
            return Err(e);
        }
        self.grants(&principal.id, &resource, CREATOR_ROLE);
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
        if kind == lorehubapi::AUTHZ_KIND {
            self.down()?;
            if self.lore_undeclared.load(Ordering::SeqCst) {
                return Err(Error::not_found(authzapi::UNKNOWN_KIND));
            }
            let global = self
                .lore_global
                .lock()
                .unwrap()
                .get(&principal.id)
                .cloned()
                .unwrap_or_default();
            let on = resource.and_then(|on| self.lore_on.lock().unwrap().get(&(principal.id.clone(), on)).cloned());
            return Ok(Actions {
                global,
                resource: on.unwrap_or_default(),
            });
        }
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        let global = self
            .global
            .lock()
            .unwrap()
            .get(&principal.id)
            .cloned()
            .unwrap_or_default();
        let resource = resource
            .and_then(|on| self.held_on(&principal.id, &on))
            .unwrap_or_default();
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
        if self
            .global
            .lock()
            .unwrap()
            .get(&principal.id)
            .is_some_and(|held| held.contains(&action))
        {
            return Ok(Resources::All);
        }
        let on = self.on.lock().unwrap().clone();
        let mut resources: Vec<String> = on
            .into_iter()
            .filter(|((user, _), role)| *user == principal.id && self.actions_of(role).contains(&action))
            .map(|((_, on), _)| on)
            .collect();
        resources.sort();
        Ok(one_a_page(resources, cursor, |resources, next| Resources::Only {
            resources,
            next,
        }))
    }

    async fn roles(&self, kind: String) -> Result<Vec<RoleInfo>, Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        Ok(self.roles.lock().unwrap().clone())
    }

    /// The project's holders and, as authz lists them too, every global holder.
    async fn holders(
        &self,
        kind: String,
        resource: String,
        cursor: Option<String>,
        _: u32,
    ) -> Result<HoldersPage, Error> {
        assert_eq!(kind, trackerapi::AUTHZ_KIND);
        self.down()?;
        let user = |id: &str| Principal {
            kind: PrincipalKind::User,
            id: id.to_string(),
        };
        let mut holders: Vec<Holder> = self
            .on
            .lock()
            .unwrap()
            .iter()
            .filter(|((_, on), _)| *on == resource)
            .map(|((id, _), role)| Holder {
                principal: user(id),
                role: role.clone(),
                global: false,
            })
            .collect();
        let global = self.global.lock().unwrap().keys().cloned().collect::<Vec<_>>();
        holders.extend(global.iter().map(|id| Holder {
            principal: user(id),
            role: PROJECT_CREATOR_ROLE.into(),
            global: true,
        }));
        holders.sort_by(|a, b| (&a.principal.id, a.global).cmp(&(&b.principal.id, b.global)));
        Ok(one_a_page(holders, cursor, |holders, next| HoldersPage {
            holders,
            next,
        }))
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the tracker asks for no holders of the kind")
    }

    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unreachable!("the tracker asks for no global role")
    }

    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unreachable!("the tracker asks for no grants of a principal")
    }

    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the tracker asks for no resource access")
    }

    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unreachable!("the tracker asks for no audience access")
    }
}

/// One item a page, so a caller that reads one page only misses the rest.
fn one_a_page<T: Clone, P>(items: Vec<T>, cursor: Option<String>, page: impl Fn(Vec<T>, Option<String>) -> P) -> P {
    let start: usize = cursor.map_or(0, |at| at.parse().unwrap());
    let end = (start + 1).min(items.len());
    let next = (end < items.len()).then(|| end.to_string());
    page(items[start..end].to_vec(), next)
}

/// Users by id with their handles.
#[derive(Default)]
pub(crate) struct FakeDirectory {
    pub(crate) users: Mutex<HashMap<String, String>>,
}

impl FakeDirectory {
    pub(crate) fn knows(&self, id: &str, handle: &str) {
        self.users.lock().unwrap().insert(id.into(), handle.into());
    }
}

#[async_trait]
impl Directory for FakeDirectory {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        assert!(ids.len() <= MAX_LOOKUP_IDS);
        let users = self.users.lock().unwrap();
        let found = ids
            .iter()
            .filter_map(|id| users.get(id).map(|handle| summary(id, handle)));
        Ok(found.collect())
    }

    async fn find_by_handle(&self, handle: String) -> Result<Option<UserSummary>, Error> {
        let users = self.users.lock().unwrap();
        Ok(users.iter().find(|(_, h)| **h == handle).map(|(id, h)| summary(id, h)))
    }
}

/// Agents by id with their parents; with `down` set every lookup answers Unavailable.
#[derive(Default)]
pub(crate) struct FakeAgents {
    pub(crate) parents: Mutex<HashMap<String, String>>,
    pub(crate) down: AtomicBool,
}

impl FakeAgents {
    pub(crate) fn owns(&self, parent: &str, agent: &str) {
        self.parents.lock().unwrap().insert(agent.into(), parent.into());
    }

    pub(crate) fn go_down(&self) {
        self.down.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl Agents for FakeAgents {
    async fn parents_of(&self, user_ids: Vec<String>) -> Result<Vec<AgentParent>, Error> {
        assert!(user_ids.len() <= MAX_LOOKUP_IDS);
        if self.down.load(Ordering::SeqCst) {
            return Err(Error::unavailable("accounts down"));
        }
        let parents = self.parents.lock().unwrap();
        let found = user_ids.iter().filter_map(|id| {
            parents.get(id).map(|p| AgentParent {
                agent_id: id.clone(),
                parent_id: p.clone(),
            })
        });
        Ok(found.collect())
    }
}

fn summary(id: &str, handle: &str) -> UserSummary {
    UserSummary {
        user_id: id.into(),
        handle: handle.into(),
        ..UserSummary::default()
    }
}

pub(crate) struct Fixture {
    pub(crate) projects: Projects,
    pub(crate) authz: Arc<FakeAuthz>,
    pub(crate) agents: Arc<FakeAgents>,
    pub(crate) pipe: Pipe,
    _lock: tokio::sync::MutexGuard<'static, ()>,
}

/// An empty `tracker.links`, `tracker.items` (and so comments) and `tracker.projects`, held for the test against the schema tests' drops. `ALICE` holds
/// the global create-project; ALICE, BOB, CAROL, AGENT and AGENT2 have handles.
pub(crate) async fn fixture() -> Fixture {
    let lock = DB_LOCK.lock().await;
    assert!(!testdb::skip_allowed(), "tracker tests require strict testdb");
    let pool = testdb::test_pool().await.expect("live Postgres required");
    migrate(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.links").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.items").execute(&pool).await.unwrap();
    sqlx::query("DELETE FROM tracker.projects")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM tracker.purged_users")
        .execute(&pool)
        .await
        .unwrap();
    let pipe = testdb::test_pipe().await.expect("live Postgres required");
    let authz = Arc::new(FakeAuthz::default());
    authz.holds_globally(ALICE, &[CREATE_PROJECT]);
    let users = Arc::new(FakeDirectory::default());
    for (id, handle) in [
        (ALICE, "Alice#0001"),
        (BOB, "Bob#0002"),
        (CAROL, "Carol#0003"),
        (AGENT, "Agent#0004"),
        (AGENT2, "Agent#0005"),
    ] {
        users.knows(id, handle);
    }
    let agents = Arc::new(FakeAgents::default());
    let projects = Projects {
        pipe: pipe.clone(),
        query: authz.clone(),
        write: authz.clone(),
        users,
        agents: agents.clone(),
    };
    Fixture {
        projects,
        authz,
        agents,
        pipe,
        _lock: lock,
    }
}

impl Fixture {
    /// The fixture with ops on a pipe whose lock and statement waits outlast `lock_waiter_for`'s
    /// window, for a test that holds a row until ops wait behind it: `testdb::test_pipe`'s 250 ms lock timeout ends a
    /// wait before the waiter sees it.
    pub(crate) fn patient(mut self) -> Self {
        let pipe = patient_pipe();
        self.projects.pipe = pipe.clone();
        self.pipe = pipe;
        self
    }

    /// The fixture's ops on a pipe of their own (as [`Self::patient`]'s), for a test that needs two statements waiting
    /// in two backends at once.
    pub(crate) fn second_projects(&self) -> Projects {
        Projects {
            pipe: patient_pipe(),
            query: self.projects.query.clone(),
            write: self.projects.write.clone(),
            users: self.projects.users.clone(),
            agents: self.projects.agents.clone(),
        }
    }
}

/// A pipe whose lock and statement waits outlast `lock_waiter_for`'s window.
fn patient_pipe() -> Pipe {
    let config = pgpipe::Config {
        clients: 2,
        tx_connections: 2,
        connect_timeout: std::time::Duration::from_secs(10),
        tx_wait_timeout: std::time::Duration::from_secs(10),
        lock_timeout: std::time::Duration::from_secs(90),
        statement_timeout: std::time::Duration::from_secs(90),
    };
    Pipe::new(&testdb::dsn(), config).expect("the test DSN builds a pipe")
}

pub(crate) fn who(user: &str) -> Identity {
    Identity::user(user)
}

impl Fixture {
    pub(crate) async fn create(&self, user: &str, key: &str, public: bool) -> Result<trackerapi::Project, Error> {
        self.projects
            .create(
                who(user),
                key.into(),
                format!("{key} name"),
                String::new(),
                public,
                String::new(),
            )
            .await
    }

    pub(crate) async fn row(&self, key: &str) -> Option<ProjectRow> {
        store::by_key(&self.pipe, key).await.unwrap()
    }

    /// `new` through `Items::create_item` as `user`.
    pub(crate) async fn create_checked(&self, user: &str, new: CreateItem) -> Result<trackerapi::CreateResult, Error> {
        let CreateItem {
            project,
            title,
            body,
            item_type,
            priority,
            flags,
            area,
            owner,
            delegate,
            on_behalf_of,
            model,
            distinct_because,
            claim_token,
            milestone,
        } = new;
        let items: &dyn Items = &self.projects;
        items
            .create_item(
                who(user),
                project,
                title,
                body,
                item_type,
                priority,
                flags,
                area,
                owner,
                delegate,
                on_behalf_of,
                model,
                distinct_because,
                claim_token,
                milestone,
            )
            .await
    }

    /// [`Self::create_checked`], the item it created; panics on candidates.
    pub(crate) async fn create_item(&self, user: &str, new: CreateItem) -> Result<trackerapi::Item, Error> {
        let result = self.create_checked(user, new).await?;
        Ok(result
            .created
            .unwrap_or_else(|| panic!("candidates instead of an item: {:?}", result.candidates)))
    }

    /// A pending row of `ALICE`: her create whose grant answered Unavailable.
    pub(crate) async fn pending(&self, key: &str, public: bool) -> ProjectRow {
        self.authz
            .grant_answers
            .lock()
            .unwrap()
            .push(Error::unavailable("authz down"));
        let err = self.create(ALICE, key, public).await.unwrap_err();
        assert_eq!(err.status, Status::Unavailable);
        let row = self.row(key).await.expect("the unanswered grant leaves the row");
        assert!(!row.granted);
        row
    }
}

/// A `bug` titled `title` in `project`, every other field not given.
pub(crate) fn new_item(project: &str, title: &str) -> CreateItem {
    CreateItem {
        project: project.into(),
        title: title.into(),
        body: String::new(),
        item_type: "bug".into(),
        priority: String::new(),
        flags: Vec::new(),
        area: String::new(),
        owner: String::new(),
        delegate: String::new(),
        on_behalf_of: String::new(),
        model: String::new(),
        distinct_because: String::new(),
        claim_token: String::new(),
        milestone: None,
    }
}

pub(crate) fn assert_refused(result: Result<impl std::fmt::Debug, Error>, status: Status, msg: &str) {
    let err = result.unwrap_err();
    assert_eq!((err.status, err.msg.as_str()), (status, msg));
}

/// A plan titled `title` in the layout `planmarkdown::render` writes: `Priority:` and `Area:` when set, one `Steps`
/// section opening with `intro`, then each step (id, key, title, text) tagged `t`. The body, its steps as a sync
/// takes them (each text's byte range) and its sections. A step text is not empty and does not end in whitespace.
pub(crate) fn plan_body(
    title: &str,
    priority: &str,
    area: &str,
    intro: &str,
    steps: &[(&str, &str, &str, &str)],
) -> (String, Vec<DocStep>, Vec<DocSection>) {
    let mut body = format!("# {title}\n\n");
    if !priority.is_empty() {
        body.push_str(&format!("Priority: {priority}\n"));
    }
    if !area.is_empty() {
        body.push_str(&format!("Area: {area}\n"));
    }
    if !priority.is_empty() || !area.is_empty() {
        body.push('\n');
    }
    body.push_str("## Steps\n\n");
    if !intro.is_empty() {
        body.push_str(intro);
        body.push_str("\n\n");
    }
    let mut out = Vec::with_capacity(steps.len());
    for (id, key, step_title, text) in steps {
        let keyed = if key.is_empty() {
            String::new()
        } else {
            format!(" ({key})")
        };
        body.push_str(&format!("### Step {id}{keyed}: {step_title} [t]\n\n"));
        let start = body.len() as i64;
        body.push_str(text);
        let end = body.len() as i64;
        body.push_str("\n\n");
        out.push(DocStep {
            id: (*id).into(),
            key: (*key).into(),
            title: (*step_title).into(),
            start,
            end,
            tags: vec!["t".into()],
        });
    }
    body.truncate(body.trim_end().len());
    body.push('\n');
    (
        body,
        out,
        vec![DocSection {
            title: "Steps".into(),
            body: intro.into(),
        }],
    )
}
