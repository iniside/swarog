//! A fake authz answering per user and resource, shared by the op and worker tests.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, GrantsPage, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use opsapi::Error;

/// Actions per `(user, resource)`; a user with none holds nothing.
#[derive(Default)]
pub(crate) struct FakeAuthz {
    held: Mutex<HashMap<(String, String), Vec<String>>>,
    outage: AtomicBool,
    before_answer: Mutex<Option<Pin<Box<dyn Future<Output = ()> + Send>>>>,
}

impl FakeAuthz {
    pub(crate) fn grant(&self, user: &str, resource: &str, actions: &[&str]) {
        self.held.lock().unwrap().insert(
            (user.to_string(), resource.to_string()),
            actions.iter().map(|a| a.to_string()).collect(),
        );
    }

    /// While set, every answer is Unavailable.
    pub(crate) fn set_outage(&self, on: bool) {
        self.outage.store(on, Ordering::SeqCst);
    }

    /// Runs `hook` once, before the next `actions` answer is read.
    pub(crate) fn before_next_answer(&self, hook: impl Future<Output = ()> + Send + 'static) {
        *self.before_answer.lock().unwrap() = Some(Box::pin(hook));
    }
}

#[async_trait]
impl AuthzQuery for FakeAuthz {
    async fn actions(&self, principal: Principal, _: String, resource: Option<String>) -> Result<Actions, Error> {
        let hook = self.before_answer.lock().unwrap().take();
        if let Some(hook) = hook {
            hook.await;
        }
        if self.outage.load(Ordering::SeqCst) {
            return Err(Error::unavailable("authz is down"));
        }
        let resource = resource.expect("webhooks always asks on the resource");
        let held = self
            .held
            .lock()
            .unwrap()
            .get(&(principal.id, resource))
            .cloned()
            .unwrap_or_default();
        Ok(Actions {
            global: Vec::new(),
            resource: held,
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
        unimplemented!()
    }
    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        unimplemented!()
    }
    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unimplemented!()
    }
    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unimplemented!()
    }
    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        unimplemented!()
    }
    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        unimplemented!()
    }
    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unimplemented!()
    }
    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        unimplemented!()
    }
}
