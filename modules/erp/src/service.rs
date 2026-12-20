use std::sync::{Arc, OnceLock};

use opsapi::Error;
use shippingapi::Shipments;
use sqlx::PgPool;

use crate::adapter::ErpAdapter;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) adapter: Arc<dyn ErpAdapter>,
    pub(crate) shipments: OnceLock<Arc<dyn Shipments>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool, adapter: Arc<dyn ErpAdapter>) -> Service {
        Service {
            pool,
            adapter,
            shipments: OnceLock::new(),
        }
    }

    pub(crate) fn shipments(&self) -> Result<&Arc<dyn Shipments>, Error> {
        self.shipments
            .get()
            .ok_or_else(|| Error::unavailable("erp: shipping shipments are not wired"))
    }
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "erp: database error");
    Error::internal("erp: database error")
}
