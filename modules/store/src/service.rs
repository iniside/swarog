use std::sync::{Arc, RwLock};
use std::time::Duration;

use bus::Bus;
use sqlx::PgPool;

use opsapi::{Error, Identity};

use crate::payments::Providers;
use crate::return_url::ReturnOrigins;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
    pub(crate) providers: RwLock<Providers>,
    pub(crate) auto_refund_after: Option<Duration>,
    pub(crate) return_origins: RwLock<ReturnOrigins>,
}

impl Service {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>, auto_refund_after: Option<Duration>) -> Service {
        Service {
            pool,
            bus,
            providers: RwLock::new(Providers::default()),
            auto_refund_after,
            return_origins: RwLock::new(ReturnOrigins::default()),
        }
    }

    pub fn set_return_origins(&self, origins: ReturnOrigins) {
        if let Ok(mut slot) = self.return_origins.write() {
            *slot = origins;
        }
    }
}

pub(crate) fn caller(identity: &Identity, what: &str) -> Result<String, Error> {
    identity
        .user_id()
        .map(str::to_owned)
        .ok_or_else(|| Error::invalid(format!("{what} needs the caller's identity")))
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "store: database error");
    Error::internal("store: database error")
}

/// The SQLSTATE and constraint of a database error, when it is one.
pub(crate) fn db_code(e: &sqlx::Error) -> Option<(String, Option<String>)> {
    match e {
        sqlx::Error::Database(db) => Some((
            db.code().map(|c| c.into_owned()).unwrap_or_default(),
            db.constraint().map(str::to_owned),
        )),
        _ => None,
    }
}
