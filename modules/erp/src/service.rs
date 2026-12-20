use std::sync::{Arc, OnceLock};

use opsapi::Error;
use shippingapi::Shipments;
use sqlx::PgPool;
use storeapi::CatalogFeed;

use crate::adapter::ErpAdapter;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) adapter: OnceLock<Arc<dyn ErpAdapter>>,
    pub(crate) shipments: OnceLock<Arc<dyn Shipments>>,
    pub(crate) catalog: OnceLock<Arc<dyn CatalogFeed>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service {
            pool,
            adapter: OnceLock::new(),
            shipments: OnceLock::new(),
            catalog: OnceLock::new(),
        }
    }

    pub(crate) fn adapter(&self) -> &dyn ErpAdapter {
        self.adapter
            .get()
            .expect("erp.migrate must resolve the adapter before start")
            .as_ref()
    }

    pub(crate) fn shipments(&self) -> Result<&Arc<dyn Shipments>, Error> {
        self.shipments
            .get()
            .ok_or_else(|| Error::unavailable("erp: shipping shipments are not wired"))
    }

    pub(crate) fn catalog(&self) -> Result<&Arc<dyn CatalogFeed>, Error> {
        self.catalog
            .get()
            .ok_or_else(|| Error::unavailable("erp: the store catalog feed is not wired"))
    }
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "erp: database error");
    Error::internal("erp: database error")
}
