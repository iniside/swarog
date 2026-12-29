//! Delivery methods: what an order can be delivered by and what that costs the customer.

use serde::{Deserialize, Serialize};

use crate::LocalText;

/// Byte cap on a delivery method's key.
pub const MAX_DELIVERY_KEY_BYTES: usize = 32;
/// Byte cap on a delivery method's name, per language.
pub const MAX_DELIVERY_NAME_BYTES: usize = 80;
/// Longest estimated delivery in days.
pub const MAX_DELIVERY_DAYS: u32 = 90;
/// Most delivery methods the store holds, switched off ones included.
pub const MAX_DELIVERY_METHODS: usize = 50;
/// The `kind` of a delivery to a parcel locker the customer picks. A delivery to the customer's own
/// address by a courier has no `kind`.
pub const DELIVERY_KIND_LOCKER: &str = "locker";

/// A delivery method a customer can choose. `key` names it for good; `names` holds both languages.
/// `price` and `free_from` are in minor units of `currency` (ISO 4217); without a `free_from` it is
/// never free. `estimated_days` counts from the payment, 0 being the same day.
///
/// `kind` is absent for a courier, else a `DELIVERY_KIND_*` word, the same for as long as the method
/// exists. A word the reader does not know is not a courier.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryMethod {
    pub key: String,
    pub names: LocalText,
    pub price: i64,
    pub currency: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_from: Option<i64>,
    pub estimated_days: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// The delivery an order was made with, as it was then: the method's key and names and what the order
/// pays for it, in minor units of the order's currency, 0 when it is free. `kind` is that of the method,
/// as in `DeliveryMethod`; a newer store may answer a word the reader does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderDelivery {
    pub key: String,
    pub names: LocalText,
    pub price: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The net amount of `price`; only an order with a `company` has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_price: Option<i64>,
    /// The method's `DeliveryMethod::estimated_days` when the order was made: an estimate, never a promise. Absent
    /// for an order made before the store kept it, and in a `CompanyApproval`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_days: Option<u32>,
}

impl DeliveryMethod {
    /// What delivery costs an order whose lines, in the method's currency, sum to `lines_total`:
    /// nothing from `free_from` on, `price` below it.
    pub fn price_for(&self, lines_total: i64) -> i64 {
        match self.free_from {
            Some(from) if lines_total >= from => 0,
            _ => self.price,
        }
    }
}
