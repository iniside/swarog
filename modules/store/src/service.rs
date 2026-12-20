use std::sync::{Arc, RwLock};
use std::time::Duration;

use bus::Bus;
use sqlx::PgPool;

use opsapi::Error;

use crate::payments::Providers;

pub struct Service {
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
    pub(crate) providers: RwLock<Providers>,
    pub(crate) auto_refund_after: Option<Duration>,
}

impl Service {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>, auto_refund_after: Option<Duration>) -> Service {
        Service {
            pool,
            bus,
            providers: RwLock::new(Providers::default()),
            auto_refund_after,
        }
    }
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
