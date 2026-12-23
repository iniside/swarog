use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use opsapi::{Error, Identity};
use sqlx::PgPool;
use storeapi::{Orders, Storefront};
use wishesapi::{ImportAnswer, MyList, Wish, Wishlist};

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) orders: OnceLock<Arc<dyn Orders>>,
    pub(crate) storefront: OnceLock<Arc<dyn Storefront>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service {
            pool,
            orders: OnceLock::new(),
            storefront: OnceLock::new(),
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

/// The product id as `store` writes it; `None` for one of another shape.
pub(crate) fn product_key(id: &str) -> Option<String> {
    let b = id.as_bytes();
    let uuid = b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        });
    uuid.then(|| id.to_ascii_lowercase())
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
