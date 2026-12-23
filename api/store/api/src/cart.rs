//! What the cart and checkout pages ask before an order exists.

use serde::{Deserialize, Serialize};

/// The fixed words that start the message of a checkout refused for a reason a page must tell apart, as
/// the `CODE_*` words do for a promo code that does not apply: the word, a colon and a text for people.
/// A page reads the word only. Any other refusal has a message without a word.
///
/// The order would cost another total than `shown_total`.
pub const CHECKOUT_TOTAL_CHANGED: &str = "total_changed";
/// The request has a promo code and no `shown_total`.
pub const CHECKOUT_SHOWN_TOTAL_MISSING: &str = "shown_total_missing";
/// The caller used the idempotency key for another cart, delivery method or promo code.
pub const CHECKOUT_KEY_USED: &str = "key_used";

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
