use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use opinionsapi::{Author, MyReview};
use opsapi::{Error, Identity};
use sqlx::PgPool;
use storeapi::Orders;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) orders: OnceLock<Arc<dyn Orders>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service {
            pool,
            orders: OnceLock::new(),
        }
    }
}

#[async_trait]
impl Author for Service {
    async fn my_review(&self, identity: Identity, product_id: String) -> Result<Option<MyReview>, Error> {
        self.read_my_review(&identity, product_id).await
    }
}

pub(crate) fn caller<'a>(identity: &'a Identity, what: &str) -> Result<&'a str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid(format!("{what} needs the caller's identity")))
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "opinions: database error");
    Error::internal("opinions: database error")
}

pub(crate) fn is_uuid_text(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}
