use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use authzapi::{AuthzCatalog, ResourceServer, RoleDecl};
use opsapi::Error;
use trackerapi::{AUTHZ_KIND, CREATE_PROJECT, PROJECT_CREATOR_ROLE};

use crate::catalog::{declare_until_done, CatalogState, FIRST_BACKOFF, MAX_BACKOFF, OWNER};

/// Answers each declaration from its queue, Ok once the queue is empty, recording the order and
/// whether the state was still red at each call.
#[derive(Default)]
struct FakeCatalog {
    kind_answers: Mutex<VecDeque<Result<(), Error>>>,
    role_answers: Mutex<VecDeque<Result<(), Error>>>,
    calls: Mutex<Vec<&'static str>>,
    roles: Mutex<Vec<RoleDecl>>,
}

#[async_trait]
impl AuthzCatalog for FakeCatalog {
    async fn declare_kind(&self, kind: String, owner: String, actions: Vec<String>) -> Result<(), Error> {
        assert_eq!((kind.as_str(), owner.as_str()), (AUTHZ_KIND, OWNER));
        assert_eq!(actions, trackerapi::ACTIONS.map(String::from));
        self.calls.lock().unwrap().push("kind");
        self.kind_answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }

    async fn declare_resource_server(&self, _: String, _: String, _: ResourceServer) -> Result<(), Error> {
        unreachable!("the tracker declares no resource server")
    }

    async fn declare_roles(&self, kind: String, owner: String, roles: Vec<RoleDecl>) -> Result<(), Error> {
        assert_eq!((kind.as_str(), owner.as_str()), (AUTHZ_KIND, OWNER));
        self.calls.lock().unwrap().push("roles");
        *self.roles.lock().unwrap() = roles;
        self.role_answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
}

#[tokio::test]
async fn the_kind_and_roles_are_retried_until_both_land() {
    let catalog = FakeCatalog::default();
    catalog
        .kind_answers
        .lock()
        .unwrap()
        .extend([Err(Error::unavailable("authz down"))]);
    catalog
        .role_answers
        .lock()
        .unwrap()
        .extend([Err(Error::unavailable("authz down"))]);
    let state = CatalogState::new();
    let slept = Mutex::new(Vec::new());
    let states = Mutex::new(Vec::new());
    declare_until_done(&catalog, &state, |backoff| {
        slept.lock().unwrap().push(backoff);
        states.lock().unwrap().push(state.get().is_ok());
        async {}
    })
    .await;
    assert_eq!(
        *catalog.calls.lock().unwrap(),
        ["kind", "kind", "roles", "kind", "roles"]
    );
    assert_eq!(*slept.lock().unwrap(), [FIRST_BACKOFF, FIRST_BACKOFF * 2]);
    assert_eq!(
        *states.lock().unwrap(),
        [false, false],
        "red while a declaration failed"
    );
    assert!(state.get().is_ok());
}

#[tokio::test]
async fn the_backoff_is_capped() {
    let catalog = FakeCatalog::default();
    catalog
        .kind_answers
        .lock()
        .unwrap()
        .extend((0..8).map(|_| Err(Error::unavailable("authz down"))));
    let state = CatalogState::new();
    let slept = Mutex::new(Vec::new());
    declare_until_done(&catalog, &state, |backoff: Duration| {
        slept.lock().unwrap().push(backoff);
        async {}
    })
    .await;
    assert_eq!(slept.lock().unwrap().last(), Some(&MAX_BACKOFF));
}

#[tokio::test]
async fn the_roles_hold_the_project_roles_and_the_global_project_creator() {
    let catalog = FakeCatalog::default();
    declare_until_done(&catalog, &CatalogState::new(), |_| async {}).await;
    let roles = catalog.roles.lock().unwrap().clone();
    let mut expected: Vec<RoleDecl> = trackerapi::DEFAULT_ROLES
        .iter()
        .map(|(name, actions)| RoleDecl {
            name: name.to_string(),
            actions: actions.iter().map(|a| a.to_string()).collect(),
        })
        .collect();
    expected.push(RoleDecl {
        name: PROJECT_CREATOR_ROLE.into(),
        actions: vec![CREATE_PROJECT.into()],
    });
    assert_eq!(roles, expected);
}
