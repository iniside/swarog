//! A scripted `store` and `shipping` with the orders of the subscriptions, for the tests here and those of
//! `cmd/subscriptions-svc`. What they do holds as in the real ones: an order per key, a charge per order.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use opsapi::Error;
use serde_json::json;
use shippingapi::{BookAddressAnswer, OrderAddress, ShipmentStatus, Shipments};
use storeapi::{
    ChargeDecline, Order, RecurringCart, RecurringCharge, RecurringGiveUp, RecurringOrderAnswer, RecurringOrders,
    RecurringPriceAnswer, RecurringRefusal,
};
use tokio::sync::Semaphore;

use crate::fake_person::FakePerson;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// The call is done and its answer lost.
    LoseAnswer,
    /// The call is not done until `FakeOrders::release` lets it.
    Hold,
}

#[derive(Clone, Debug)]
pub(crate) struct MadeOrder {
    pub(crate) id: String,
    pub(crate) key: String,
    pub(crate) cart: RecurringCart,
    pub(crate) total: i64,
    /// `pending`, `paid` or `cancelled`.
    pub(crate) state: &'static str,
    /// The method its one charge was asked with.
    pub(crate) charged: Option<String>,
    declined: Option<ChargeDecline>,
    /// `address email language`.
    pub(crate) address: Option<String>,
}

pub(crate) struct FakeOrders {
    person: Arc<FakePerson>,
    pub(crate) made: Mutex<Vec<MadeOrder>>,
    /// What a charge comes to.
    pub(crate) charge: Mutex<RecurringCharge>,
    pub(crate) address: Mutex<BookAddressAnswer>,
    /// How often giving up answers `Closing` first.
    pub(crate) closing: Mutex<usize>,
    /// The number of the call that has trouble, from 1, of all that change something.
    pub(crate) trouble: Mutex<Option<(usize, Trouble)>>,
    pub(crate) calls: Mutex<Vec<&'static str>>,
    pub(crate) release: Semaphore,
}

impl FakeOrders {
    pub(crate) fn new(person: Arc<FakePerson>) -> FakeOrders {
        FakeOrders {
            person,
            made: Mutex::new(Vec::new()),
            charge: Mutex::new(RecurringCharge::Paid),
            address: Mutex::new(BookAddressAnswer::Set),
            closing: Mutex::new(0),
            trouble: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
            release: Semaphore::new(0),
        }
    }

    /// Counts the call; whether its answer is to be lost.
    async fn called(&self, name: &'static str) -> bool {
        let nth = {
            let mut calls = self.calls.lock().unwrap();
            calls.push(name);
            calls.len()
        };
        let trouble = *self.trouble.lock().unwrap();
        match trouble {
            Some((at, Trouble::Hold)) if at == nth => {
                self.release.acquire().await.unwrap().forget();
                false
            }
            Some((at, Trouble::LoseAnswer)) => at == nth,
            _ => false,
        }
    }

    fn change<T>(&self, order_id: &str, change: impl FnOnce(&mut MadeOrder) -> T) -> Option<T> {
        let mut made = self.made.lock().unwrap();
        made.iter_mut().find(|o| o.id == order_id).map(change)
    }

    fn open(&self, user: &str, key: String, cart: RecurringCart, most: i64) -> Result<RecurringOrderAnswer, Error> {
        let price = self.person.price_of(cart.clone())?;
        let mut made = self.made.lock().unwrap();
        let known = made.iter().position(|o| o.key == key);
        let at = match (known, price) {
            (Some(at), _) if made[at].cart != cart => {
                return Ok(RecurringOrderAnswer::Refused(RecurringRefusal::KeyUsed))
            }
            (Some(at), _) => at,
            (None, RecurringPriceAnswer::Refused(refusal)) => return Ok(RecurringOrderAnswer::Refused(refusal)),
            (None, RecurringPriceAnswer::Price(price)) if price.total > most => {
                let total = price.total;
                return Ok(RecurringOrderAnswer::Refused(RecurringRefusal::TotalHigher { total }));
            }
            (None, RecurringPriceAnswer::Price(price)) => {
                made.push(MadeOrder {
                    id: format!("order of {key}"),
                    key,
                    cart,
                    total: price.total,
                    state: "pending",
                    charged: None,
                    declined: None,
                    address: None,
                });
                made.len() - 1
            }
        };
        let order: Order = serde_json::from_value(json!({
            "id": made[at].id, "user_id": user, "source": "own", "state": made[at].state, "currency": "PLN",
            "total": made[at].total, "lines": [], "attention": [], "created_at": "2027-01-01T00:00:00Z",
        }))
        .unwrap();
        Ok(RecurringOrderAnswer::Order(Box::new(order)))
    }
}

fn answered<T>(lost: bool, answer: T) -> Result<T, Error> {
    if lost {
        return Err(Error::unavailable("the answer was lost"));
    }
    Ok(answer)
}

#[async_trait]
impl RecurringOrders for FakeOrders {
    async fn recurring_price(&self, cart: RecurringCart) -> Result<RecurringPriceAnswer, Error> {
        self.person.price_of(cart)
    }

    async fn open_recurring_order(
        &self,
        user_id: String,
        key: String,
        cart: RecurringCart,
        most_total: i64,
    ) -> Result<RecurringOrderAnswer, Error> {
        let lost = self.called("open").await;
        answered(lost, self.open(&user_id, key, cart, most_total)?)
    }

    async fn charge_recurring_order(&self, order_id: String, method_id: String) -> Result<RecurringCharge, Error> {
        let lost = self.called("charge").await;
        let script = *self.charge.lock().unwrap();
        let answer = self.change(&order_id, |order| {
            if order.state != "pending" {
                let paid = order.state == "paid";
                return if paid {
                    RecurringCharge::Paid
                } else {
                    RecurringCharge::GivenUp {
                        declined: order.declined,
                    }
                };
            }
            if !matches!(script, RecurringCharge::Refused(_)) {
                order.charged.get_or_insert(method_id);
            }
            match script {
                RecurringCharge::Paid => order.state = "paid",
                RecurringCharge::GivenUp { declined } => (order.state, order.declined) = ("cancelled", declined),
                _ => {}
            }
            script
        });
        answered(lost, answer.unwrap_or(RecurringCharge::UnknownOrder))
    }

    async fn give_up_recurring_order(&self, order_id: String) -> Result<RecurringGiveUp, Error> {
        let lost = self.called("give up").await;
        let mut closing = self.closing.lock().unwrap();
        let answer = self.change(&order_id, |order| {
            if order.state == "paid" {
                return RecurringGiveUp::Paid;
            }
            if *closing > 0 {
                *closing -= 1;
                return RecurringGiveUp::Closing;
            }
            order.state = "cancelled";
            RecurringGiveUp::GivenUp
        });
        answered(lost, answer.unwrap_or(RecurringGiveUp::UnknownOrder))
    }
}

#[async_trait]
impl Shipments for FakeOrders {
    async fn record_status(
        &self,
        _order_id: String,
        _status: ShipmentStatus,
        _tracking: String,
        _source: String,
        _idempotency_key: String,
    ) -> Result<(), Error> {
        unreachable!("no subscription asks this")
    }

    async fn address_for(&self, _order_id: String) -> Result<Option<OrderAddress>, Error> {
        unreachable!("no subscription asks this")
    }

    async fn set_address_from_book(
        &self,
        order_id: String,
        _user_id: String,
        address_id: String,
        email: String,
        language: String,
    ) -> Result<BookAddressAnswer, Error> {
        let lost = self.called("address").await;
        let answer = *self.address.lock().unwrap();
        if answer == BookAddressAnswer::Set {
            self.change(&order_id, |order| {
                order.address = Some(format!("{address_id} {email} {language}"))
            });
        }
        answered(lost, answer)
    }
}
