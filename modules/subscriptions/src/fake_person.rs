//! What a scripted `accounts`, `shipping` and `store` say when one person subscribes.

use std::sync::Mutex;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use shippingapi::{
    Address, AddressEntry, Delivery, Locker, OrderReturn, OrderReturns, OrderShipment, ProblemChoice, ReturnRequest,
    SavedAddress, Shipment, ShipmentPage,
};
use storeapi::{
    RecurringCart, RecurringCharge, RecurringGiveUp, RecurringOrderAnswer, RecurringOrders, RecurringPrice,
    RecurringPriceAnswer,
};

pub(crate) struct FakePerson {
    pub(crate) contact: Mutex<Result<UserContact, Status>>,
    /// The ids of the address book.
    pub(crate) book: Mutex<Result<Vec<String>, Status>>,
    pub(crate) price: Mutex<Result<RecurringPriceAnswer, Status>>,
    pub(crate) carts: Mutex<Vec<RecurringCart>>,
}

pub(crate) fn contact(verified: bool, guest: Option<bool>) -> UserContact {
    UserContact::Address {
        email: "ann@example.com".into(),
        verified,
        language: "pl".into(),
        guest,
    }
}

pub(crate) fn price(total: i64) -> RecurringPriceAnswer {
    RecurringPriceAnswer::Price(RecurringPrice {
        currency: "PLN".into(),
        list_price: 1_000,
        unit_price: 900,
        products_total: total - 1_500,
        delivery: 1_500,
        total,
        vat: None,
    })
}

fn scripted<T: Clone>(answer: &Mutex<Result<T, Status>>) -> Result<T, Error> {
    let answer = answer.lock().unwrap().clone();
    answer.map_err(|status| Error::new(status, "scripted answer"))
}

impl FakePerson {
    /// Somebody who can subscribe, with the address `address`.
    pub(crate) fn new(address: &str) -> FakePerson {
        FakePerson {
            contact: Mutex::new(Ok(contact(true, Some(false)))),
            book: Mutex::new(Ok(vec![address.into()])),
            price: Mutex::new(Ok(price(3_300))),
            carts: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl Contacts for FakePerson {
    async fn contact_of(&self, _user_id: String) -> Result<UserContact, Error> {
        scripted(&self.contact)
    }
}

#[async_trait]
impl RecurringOrders for FakePerson {
    async fn recurring_price(&self, cart: RecurringCart) -> Result<RecurringPriceAnswer, Error> {
        self.carts.lock().unwrap().push(cart);
        scripted(&self.price)
    }

    async fn open_recurring_order(
        &self,
        _user_id: String,
        _key: String,
        _cart: RecurringCart,
        _most_total: i64,
    ) -> Result<RecurringOrderAnswer, Error> {
        unreachable!("no start asks this")
    }

    async fn charge_recurring_order(&self, _order_id: String, _method_id: String) -> Result<RecurringCharge, Error> {
        unreachable!("no start asks this")
    }

    async fn give_up_recurring_order(&self, _order_id: String) -> Result<RecurringGiveUp, Error> {
        unreachable!("no start asks this")
    }
}

#[async_trait]
impl Delivery for FakePerson {
    async fn my_addresses(&self, _identity: Identity) -> Result<Vec<SavedAddress>, Error> {
        let saved = |id| SavedAddress {
            id,
            label: String::new(),
            address: Address::default(),
            is_default: false,
        };
        Ok(scripted(&self.book)?.into_iter().map(saved).collect())
    }

    async fn set_address(
        &self,
        _identity: Identity,
        _order_id: String,
        _address: Address,
        _email: Option<String>,
        _language: Option<String>,
        _locker_code: Option<String>,
    ) -> Result<Shipment, Error> {
        unreachable!("no start asks this")
    }

    async fn get_my_shipment(&self, _identity: Identity, _order_id: String) -> Result<OrderShipment, Error> {
        unreachable!("no start asks this")
    }

    async fn my_returns(&self, _identity: Identity, _order_id: String) -> Result<OrderReturns, Error> {
        unreachable!("no start asks this")
    }

    async fn ask_return(
        &self,
        _identity: Identity,
        _order_id: String,
        _request: ReturnRequest,
    ) -> Result<OrderReturn, Error> {
        unreachable!("no start asks this")
    }

    async fn withdraw_return(&self, _identity: Identity, _return_id: String) -> Result<OrderReturn, Error> {
        unreachable!("no start asks this")
    }

    async fn choose_on_problem(
        &self,
        _identity: Identity,
        _order_id: String,
        _choice: Option<ProblemChoice>,
    ) -> Result<(), Error> {
        unreachable!("no start asks this")
    }

    async fn search_lockers(&self, _query: String) -> Result<Vec<Locker>, Error> {
        unreachable!("no start asks this")
    }

    async fn my_shipments(&self, _identity: Identity, _cursor: String, _limit: i64) -> Result<ShipmentPage, Error> {
        unreachable!("no start asks this")
    }

    async fn add_address(&self, _identity: Identity, _entry: AddressEntry) -> Result<SavedAddress, Error> {
        unreachable!("no start asks this")
    }

    async fn update_address(
        &self,
        _identity: Identity,
        _address_id: String,
        _entry: AddressEntry,
    ) -> Result<SavedAddress, Error> {
        unreachable!("no start asks this")
    }

    async fn delete_address(&self, _identity: Identity, _address_id: String) -> Result<(), Error> {
        unreachable!("no start asks this")
    }
}
