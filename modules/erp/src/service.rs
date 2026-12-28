use std::sync::{Arc, OnceLock};

use opsapi::Error;
use shippingapi::Shipments;
use sqlx::PgPool;
use storeapi::{CatalogFeed, Orders, PriceLists};

use crate::adapter::ErpAdapter;

pub(crate) struct Service {
    pub(crate) pool: PgPool,
    pub(crate) adapter: OnceLock<Arc<dyn ErpAdapter>>,
    pub(crate) shipments: OnceLock<Arc<dyn Shipments>>,
    pub(crate) catalog: OnceLock<Arc<dyn CatalogFeed>>,
    pub(crate) price_lists: OnceLock<Arc<dyn PriceLists>>,
    pub(crate) orders: OnceLock<Arc<dyn Orders>>,
}

impl Service {
    pub(crate) fn new(pool: PgPool) -> Service {
        Service {
            pool,
            adapter: OnceLock::new(),
            shipments: OnceLock::new(),
            catalog: OnceLock::new(),
            price_lists: OnceLock::new(),
            orders: OnceLock::new(),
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

    pub(crate) fn price_lists(&self) -> Result<&Arc<dyn PriceLists>, Error> {
        self.price_lists
            .get()
            .ok_or_else(|| Error::unavailable("erp: the store price lists are not wired"))
    }

    pub(crate) fn orders(&self) -> Result<&Arc<dyn Orders>, Error> {
        self.orders
            .get()
            .ok_or_else(|| Error::unavailable("erp: the store orders are not wired"))
    }
}

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> Error {
    tracing::error!(error = %e, "erp: database error");
    Error::internal("erp: database error")
}
