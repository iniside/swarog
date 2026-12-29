use async_trait::async_trait;
use opsapi::{Error, Identity};
use shippingapi::{
    Address, AddressEntry, BookAddressAnswer, Delivery, Locker, OrderAddress, OrderReturn, OrderReturns, OrderShipment,
    Present, ProblemChoice, ReturnRequest, SavedAddress, Shipment, ShipmentPage, ShipmentStatus, Shipments,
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

    async fn set_address_from_book(
        &self,
        order_id: String,
        user_id: String,
        address_id: String,
        email: String,
        language: String,
    ) -> Result<BookAddressAnswer, Error> {
        Service::set_address_from_book(self, order_id, user_id, address_id, email, language).await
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
        locker_code: Option<String>,
        present: Option<Present>,
    ) -> Result<Shipment, Error> {
        Service::set_address(self, identity, order_id, address, email, language, locker_code, present).await
    }

    async fn get_my_shipment(&self, identity: Identity, order_id: String) -> Result<OrderShipment, Error> {
        Service::get_my_shipment(self, identity, order_id).await
    }

    async fn my_returns(&self, identity: Identity, order_id: String) -> Result<OrderReturns, Error> {
        Service::my_returns(self, identity, order_id).await
    }

    async fn ask_return(
        &self,
        identity: Identity,
        order_id: String,
        request: ReturnRequest,
    ) -> Result<OrderReturn, Error> {
        Service::ask_return(self, identity, order_id, request).await
    }

    async fn withdraw_return(&self, identity: Identity, return_id: String) -> Result<OrderReturn, Error> {
        Service::withdraw_return(self, identity, return_id).await
    }

    async fn choose_on_problem(
        &self,
        identity: Identity,
        order_id: String,
        choice: Option<ProblemChoice>,
    ) -> Result<(), Error> {
        Service::choose_on_problem(self, identity, order_id, choice).await
    }

    async fn search_lockers(&self, query: String) -> Result<Vec<Locker>, Error> {
        Service::search_lockers(self, query).await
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
