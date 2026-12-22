use async_trait::async_trait;
use opsapi::{Error, Identity};
use shippingapi::{
    Address, AddressEntry, Delivery, OrderAddress, OrderShipment, SavedAddress, Shipment, ShipmentPage, ShipmentStatus,
    Shipments,
};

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

    async fn address_for(&self, order_id: String) -> Result<Option<OrderAddress>, Error> {
        Service::address_for(self, order_id).await
    }
}

#[async_trait]
impl Delivery for Service {
    async fn set_address(
        &self,
        identity: Identity,
        order_id: String,
        address: Address,
        email: Option<String>,
        language: Option<String>,
    ) -> Result<Shipment, Error> {
        Service::set_address(self, identity, order_id, address, email, language).await
    }

    async fn get_my_shipment(&self, identity: Identity, order_id: String) -> Result<OrderShipment, Error> {
        Service::get_my_shipment(self, identity, order_id).await
    }

    async fn my_shipments(&self, identity: Identity, cursor: String, limit: i64) -> Result<ShipmentPage, Error> {
        Service::my_shipments(self, identity, cursor, limit).await
    }

    async fn my_addresses(&self, identity: Identity) -> Result<Vec<SavedAddress>, Error> {
        Service::my_addresses(self, identity).await
    }

    async fn add_address(&self, identity: Identity, entry: AddressEntry) -> Result<SavedAddress, Error> {
        Service::add_address(self, identity, entry).await
    }

    async fn update_address(
        &self,
        identity: Identity,
        address_id: String,
        entry: AddressEntry,
    ) -> Result<SavedAddress, Error> {
        Service::update_address(self, identity, address_id, entry).await
    }

    async fn delete_address(&self, identity: Identity, address_id: String) -> Result<(), Error> {
        Service::delete_address(self, identity, address_id).await
    }
}
