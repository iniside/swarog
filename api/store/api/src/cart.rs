//! What the cart and checkout pages ask before an order exists.

use serde::{Deserialize, Serialize};

/// A product of a cart as it is now. `price` is in minor units of `currency` (ISO 4217). `on_sale` is
/// false for a product that is retired, switched off or outside its offer window; a checkout refuses
/// it. `available` is what a customer can still buy, 0 when it is sold out, on sale or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductCheck {
    pub product_id: String,
    pub title: String,
    pub source: String,
    pub price: i64,
    pub currency: String,
    pub on_sale: bool,
    pub available: i64,
}

/// A way to pay: `provider` is the name `Storefront::begin_payment` takes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentOption {
    pub provider: String,
}
