//! The factual probe `tools/conformance` consumes.

use std::sync::Arc;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use opsapi::{Error, Identity};
use storeapi::{Order, Orders, ReceivedProduct};
use wishesapi::Wishlist;

use crate::service::Service;

const DEAD_DSN: &str = "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable";
const PROBE_ID: &str = "00000000-0000-4000-8000-000000000001";

struct UnavailableOrders;

fn offline<T>() -> Result<T, Error> {
    Err(Error::unavailable("peer offline"))
}

#[async_trait]
impl Orders for UnavailableOrders {
    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        offline()
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<Order>, Error> {
        offline()
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<ReceivedProduct>, Error> {
        offline()
    }

    async fn family_product_ids(&self, _product_id: String) -> Result<Vec<String>, Error> {
        offline()
    }
}

struct UnavailableContacts;

#[async_trait]
impl Contacts for UnavailableContacts {
    async fn contact_of(&self, _user_id: String) -> Result<UserContact, Error> {
        offline()
    }
}

fn service() -> Service {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy(DEAD_DSN)
        .expect("lazy pool from a well-formed DSN");
    Service::new(pool, None)
}

/// The address of an alert mail asked of an `accounts` that answers Unavailable: an error, never "no address".
#[doc(hidden)]
pub async fn conformance_accounts_outage() -> Result<(), Error> {
    let svc = service();
    let _ = svc.contacts.set(Arc::new(UnavailableContacts) as Arc<dyn Contacts>);
    svc.contact_for_mail(PROBE_ID).await.map(|_| ())
}

/// `Wishlist::add_wish` over a `store` that answers Unavailable and a pool that cannot connect.
#[doc(hidden)]
pub async fn conformance_store_outage() -> Result<(), Error> {
    let svc = service();
    let _ = svc.orders.set(Arc::new(UnavailableOrders) as Arc<dyn Orders>);
    svc.add_wish(Identity::user(PROBE_ID), PROBE_ID.into())
        .await
        .map(|_| ())
}
