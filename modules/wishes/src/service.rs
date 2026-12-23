use std::sync::{Arc, OnceLock};

use accountsapi::Contacts;
use async_trait::async_trait;
use bus::Bus;
use opsapi::{Error, Identity};
use sqlx::PgPool;
use storeapi::{Orders, Storefront};
use url::Url;
use wishesapi::{Alert, AlertKind, Alerts, ImportAnswer, MyAlerts, MyList, Wish, Wishlist};

use crate::notice::Noticing;
use crate::sending::Sending;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) orders: OnceLock<Arc<dyn Orders>>,
    pub(crate) storefront: OnceLock<Arc<dyn Storefront>>,
    pub(crate) contacts: OnceLock<Arc<dyn Contacts>>,
    pub(crate) bus: OnceLock<Arc<Bus>>,
    /// The shop the alert mails link to; without one no alert is taken.
    pub(crate) shop: Option<Url>,
    pub(crate) noticing: Noticing,
    pub(crate) sending: Sending,
}

impl Service {
    pub(crate) fn new(pool: PgPool, shop: Option<Url>) -> Service {
        Service {
            pool,
            orders: OnceLock::new(),
            storefront: OnceLock::new(),
            contacts: OnceLock::new(),
            bus: OnceLock::new(),
            shop,
            noticing: Noticing::default(),
            sending: Sending::default(),
        }
    }

    pub(crate) fn orders(&self) -> Result<&Arc<dyn Orders>, Error> {
        self.orders
            .get()
            .ok_or_else(|| Error::internal("wishes: store orders are not wired"))
    }

    pub(crate) fn storefront(&self) -> Result<&Arc<dyn Storefront>, Error> {
        self.storefront
            .get()
            .ok_or_else(|| Error::internal("wishes: the storefront is not wired"))
    }

    pub(crate) fn contacts(&self) -> Result<&Arc<dyn Contacts>, Error> {
        self.contacts
            .get()
            .ok_or_else(|| Error::internal("wishes: the contacts of accounts are not wired"))
    }

    pub(crate) fn bus(&self) -> Result<&Arc<Bus>, Error> {
        self.bus
            .get()
            .ok_or_else(|| Error::internal("wishes: the bus is not wired"))
    }
}

#[async_trait]
impl Wishlist for Service {
    async fn my_list(&self, identity: Identity) -> Result<MyList, Error> {
        self.read_my_list(&identity).await
    }

    async fn add_wish(&self, identity: Identity, product_id: String) -> Result<Wish, Error> {
        self.add(&identity, &product_id).await
    }

    async fn remove_wish(&self, identity: Identity, product_id: String) -> Result<(), Error> {
        self.remove(&identity, &product_id).await
    }

    async fn import_wishes(&self, identity: Identity, product_ids: Vec<String>) -> Result<ImportAnswer, Error> {
        self.import(&identity, product_ids).await
    }
}

#[async_trait]
impl Alerts for Service {
    async fn my_alerts(&self, identity: Identity) -> Result<MyAlerts, Error> {
        self.read_my_alerts(&identity).await
    }

    async fn ask_alert(
        &self,
        identity: Identity,
        product_id: String,
        kind: Option<AlertKind>,
        target: Option<i64>,
    ) -> Result<Alert, Error> {
        self.ask(&identity, &product_id, kind, target).await
    }

    async fn stop_alert(&self, identity: Identity, alert_id: String) -> Result<(), Error> {
        self.stop(&identity, &alert_id).await
    }

    async fn stop_alerts_by_link(&self, token: String) -> Result<(), Error> {
        self.stop_by_link(&token).await
    }
}

/// The id of a product or an alert as it is stored; `None` for one of another shape.
pub(crate) fn uuid_key(id: &str) -> Option<String> {
    let b = id.as_bytes();
    let uuid = b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        });
    uuid.then(|| id.to_ascii_lowercase())
}

pub(crate) fn no_product() -> Error {
    Error::not_found("no such product")
}

pub(crate) fn account_deleted() -> Error {
    Error::forbidden("this account was deleted")
}

pub(crate) fn caller<'a>(identity: &'a Identity, what: &str) -> Result<&'a str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid(format!("{what} needs the caller's identity")))
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "wishes: database error");
    Error::internal("wishes: database error")
}
