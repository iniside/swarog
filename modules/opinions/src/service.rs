use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use opinionsapi::{Author, MyReview, ReviewDraft, ReviewPage, ReviewSort, Reviews, SentVersion};
use opsapi::{Error, Identity};
use sqlx::PgPool;
use storeapi::{Orders, Storefront};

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
            .ok_or_else(|| Error::internal("opinions: store orders are not wired"))
    }

    pub(crate) fn storefront(&self) -> Result<&Arc<dyn Storefront>, Error> {
        self.storefront
            .get()
            .ok_or_else(|| Error::internal("opinions: the storefront is not wired"))
    }
}

#[async_trait]
impl Reviews for Service {
    async fn list_reviews(
        &self,
        product_id: String,
        sort: Option<ReviewSort>,
        cursor: String,
        limit: i64,
    ) -> Result<ReviewPage, Error> {
        self.public_reviews(product_id, sort.unwrap_or_default(), &cursor, limit)
            .await
    }
}

#[async_trait]
impl Author for Service {
    async fn my_review(&self, identity: Identity, product_id: String) -> Result<Option<MyReview>, Error> {
        self.read_my_review(&identity, product_id).await
    }

    async fn save_review(
        &self,
        identity: Identity,
        product_id: String,
        review: ReviewDraft,
    ) -> Result<SentVersion, Error> {
        self.write_review(&identity, product_id, review).await
    }

    async fn delete_review(&self, identity: Identity, product_id: String) -> Result<(), Error> {
        self.remove_review(&identity, product_id).await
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

/// The product id as `store` writes it; `None` for one of another shape.
pub(crate) fn product_key(id: &str) -> Option<String> {
    is_uuid_text(id).then(|| id.to_ascii_lowercase())
}

pub(crate) fn is_uuid_text(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}
