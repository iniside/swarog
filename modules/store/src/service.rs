use std::sync::Arc;

use bus::Bus;
use sqlx::PgPool;

use opsapi::Error;

pub struct Service {
    pub(crate) pool: PgPool,
    pub(crate) bus: Arc<Bus>,
}

impl Service {
    pub(crate) fn new(pool: PgPool, bus: Arc<Bus>) -> Service {
        Service { pool, bus }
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
