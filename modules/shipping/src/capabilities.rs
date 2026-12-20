use async_trait::async_trait;
use opsapi::{Error, Identity};
use shippingapi::{Address, Delivery, Shipment, ShipmentPage, ShipmentStatus, Shipments};

use crate::service::Service;

#[async_trait]
impl Shipments for Service {
    async fn record_status(
        &self,
        order_id: String,
        status: ShipmentStatus,
        tracking: String,
        source: String,
        idempotency_key: String,
    ) -> Result<(), Error> {
        Service::record_status(self, order_id, status, tracking, source, idempotency_key).await
    }

    async fn address_for(&self, order_id: String) -> Result<Option<Address>, Error> {
        Service::address_for(self, order_id).await
    }
}

#[async_trait]
impl Delivery for Service {
    async fn set_address(&self, identity: Identity, order_id: String, address: Address) -> Result<Shipment, Error> {
        Service::set_address(self, identity, order_id, address).await
    }

    async fn my_shipments(&self, identity: Identity, cursor: String, limit: i64) -> Result<ShipmentPage, Error> {
        Service::my_shipments(self, identity, cursor, limit).await
    }
}
