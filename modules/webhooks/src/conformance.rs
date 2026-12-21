//! Minimal factual probes consumed by `tools/conformance`. The byte-cap probes drive the `User`
//! ops themselves against a pool that cannot connect: an at-cap value passes the cap and fails at
//! the first statement as Unavailable, an over-cap value is Invalid before any statement.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use authzapi::{Actions, AuthzQuery, GrantsPage, HoldersPage, Principal, ResourceAccess, Resources, RoleInfo};
use opsapi::{Error, Identity, Status};
use outbound::{Allowlist, Guard};
use sealing::Kek;
use webhooksapi::User;

use crate::send::Outbound;
use crate::store::{Catalog, CatalogSource, CatalogType};
use crate::user::WebhooksUser;

/// The byte cap of a subscription's `kind`.
pub const KIND_CAP: usize = crate::projection::MAX_NAME_BYTES;
/// The byte cap of a subscription's `resource`.
pub const RESOURCE_CAP: usize = crate::projection::MAX_RESOURCE_BYTES;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_USER: &str = "00000000-0000-4000-8000-000000000000";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";
/// Standard base64 of the bytes 0..32; the probes never seal anything under it.
const PROBE_KEK: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=";

/// An authz whose every call answers Unavailable, as a remote authz-svc that is down does.
struct UnavailableAuthz;

fn down<T>() -> Result<T, Error> {
    Err(Error::new(Status::Unavailable, "authz offline"))
}

#[async_trait]
impl AuthzQuery for UnavailableAuthz {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        down()
    }
    async fn resources_for(
        &self,
        _: Principal,
        _: String,
        _: String,
        _: Option<String>,
        _: u32,
    ) -> Result<Resources, Error> {
        down()
    }
    async fn roles(&self, _: String) -> Result<Vec<RoleInfo>, Error> {
        down()
    }
    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        down()
    }
    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        down()
    }
    async fn grants_of(&self, _: Principal, _: String, _: Option<String>, _: u32) -> Result<GrantsPage, Error> {
        down()
    }
    async fn global_role(&self, _: Principal, _: String) -> Result<Option<String>, Error> {
        down()
    }
    async fn resource_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        down()
    }
    async fn audience_access(&self, _: Principal, _: String) -> Result<ResourceAccess, Error> {
        down()
    }
}

/// The ops over a pool that cannot connect and an authz that is down.
fn user() -> WebhooksUser {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    let kek = Kek::parse("PROBE_KEK", PROBE_KEK).expect("a 32-byte probe KEK");
    WebhooksUser::new(
        pool,
        Arc::new(OnceLock::from(kek)),
        Arc::new(UnavailableAuthz),
        Arc::new(Outbound::new(Guard::new(Allowlist::default()), Vec::new())),
    )
}

fn rejected<F, T>(call: impl FnOnce(WebhooksUser) -> F) -> bool
where
    F: std::future::Future<Output = Result<T, Error>>,
{
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("current-thread runtime");
    let user = {
        let _guard = rt.enter();
        user()
    };
    matches!(rt.block_on(call(user)), Err(e) if e.status == Status::Invalid)
}

fn text(len: usize) -> String {
    "a".repeat(len)
}

fn create_rejected(kind: String, resource: String, url: String, description: String) -> bool {
    rejected(|u| async move {
        u.create(
            Identity::user(PROBE_USER),
            kind,
            resource,
            url,
            vec!["t".into()],
            description,
        )
        .await
    })
}

fn update_rejected(url: Option<String>, description: Option<String>) -> bool {
    rejected(|u| async move {
        u.update(
            Identity::user(PROBE_USER),
            PROBE_ID.into(),
            1,
            url,
            None,
            description,
            None,
        )
        .await
    })
}

#[doc(hidden)]
pub fn conformance_create_kind_rejected(len: usize) -> bool {
    create_rejected(text(len), "r".into(), "u".into(), String::new())
}

#[doc(hidden)]
pub fn conformance_create_resource_rejected(len: usize) -> bool {
    create_rejected("k".into(), text(len), "u".into(), String::new())
}

#[doc(hidden)]
pub fn conformance_create_url_rejected(len: usize) -> bool {
    create_rejected("k".into(), "r".into(), text(len), String::new())
}

#[doc(hidden)]
pub fn conformance_create_description_rejected(len: usize) -> bool {
    create_rejected("k".into(), "r".into(), "u".into(), text(len))
}

#[doc(hidden)]
pub fn conformance_list_kind_rejected(len: usize) -> bool {
    rejected(|u| async move { u.list(Identity::user(PROBE_USER), text(len), "r".into()).await })
}

#[doc(hidden)]
pub fn conformance_list_resource_rejected(len: usize) -> bool {
    rejected(|u| async move { u.list(Identity::user(PROBE_USER), "k".into(), text(len)).await })
}

#[doc(hidden)]
pub fn conformance_update_url_rejected(len: usize) -> bool {
    update_rejected(Some(text(len)), None)
}

#[doc(hidden)]
pub fn conformance_update_description_rejected(len: usize) -> bool {
    update_rejected(None, Some(text(len)))
}

/// The manager check every op runs, over an authz that answers Unavailable. It is driven with a
/// catalog in hand because the ops load the catalog from Postgres first.
#[doc(hidden)]
pub async fn conformance_authz_outage() -> Result<(), Error> {
    let catalog = Catalog(vec![CatalogSource {
        source: "probe".into(),
        manage_actions: vec!["admin".into()],
        types: vec![CatalogType {
            name: "probe.changed".into(),
            version: 1,
            description: String::new(),
            read_action: "read".into(),
        }],
    }]);
    user().managed(PROBE_USER, "k", "r", &catalog).await.map(|_| ())
}
