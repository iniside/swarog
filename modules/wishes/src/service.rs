use async_trait::async_trait;
use opsapi::{Error, Identity};
use sqlx::PgPool;
use wishesapi::{MyList, Wishlist};

pub(crate) struct Service {
    pub(crate) pool: PgPool,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service { pool }
    }
}

#[async_trait]
impl Wishlist for Service {
    async fn my_list(&self, identity: Identity) -> Result<MyList, Error> {
        self.read_my_list(&identity).await
    }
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
