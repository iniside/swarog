//! What the cart and checkout pages ask before an order exists.

use serde::{Deserialize, Serialize};

use crate::LineExtra;

/// One requested cart line. Only `Storefront::quote_cart` and a `Storefront::start_checkout` without a company take
/// `extras`; every other call with cart lines answers any of them with `Status::Invalid` and `EXTRAS_NOT_TAKEN`.
///
/// A checkout with extras needs `shown_total`, else it is `Status::Invalid` with `CHECKOUT_SHOWN_TOTAL_MISSING`, a
/// replay too. When an extra cannot be had it is `Status::Conflict` with the `EXTRA_*` word, and makes no order.
///
/// An older store does not see extras. Its quote has neither `QuoteLine::extras` nor `QuoteLine::refused_extras` for a
/// line that asked for some, and its checkout answers an order without them when they cost nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLine {
    pub product_id: String,
    pub quantity: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<LineExtra>,
}

/// The fixed words that start the message of a checkout refused for a reason a page must tell apart, as
/// the `CODE_*` words do for a promo code that does not apply: the word, a colon and a text for people.
/// A page reads the word only. Any other refusal has a message without a word.
///
/// The order would cost another total than `shown_total`.
pub const CHECKOUT_TOTAL_CHANGED: &str = "total_changed";
/// The request has a promo code or an extra or names a company, and has no `shown_total`.
pub const CHECKOUT_SHOWN_TOTAL_MISSING: &str = "shown_total_missing";
/// The caller used the idempotency key for another cart, extra or text, delivery method, promo code or company.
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

/// The payment methods `Storefront::begin_payment` knows.
pub const PAYMENT_METHOD_CARD: &str = "card";
pub const PAYMENT_METHOD_BLIK: &str = "blik";

/// Why the open session of an unpaid order was not replaced by one for another method. The message of the
/// `Status::Conflict` starts with the word, as with `CHECKOUT_TOTAL_CHANGED`; the session stays the order's.
///
/// It was already paid: the order is to be read again.
pub const METHOD_CHANGE_PAID: &str = "session_paid";
/// The provider says it is still open.
pub const METHOD_CHANGE_STILL_OPEN: &str = "session_still_open";
/// The provider gave no answer that tells how it stands.
pub const METHOD_CHANGE_NO_ANSWER: &str = "session_no_answer";

/// The order is being paid with a saved card, so it cannot be paid or cancelled until that has ended. The message of the
/// `Status::Conflict` of `Storefront::begin_payment` and `Storefront::cancel_order` starts with the word.
pub const ORDER_BEING_CHARGED: &str = "order_being_charged";

/// A way to pay: `provider` is the name `Storefront::begin_payment` takes. `methods` are the methods the
/// customer may choose there; absent when there is no choice, and from an older store. The provider's page
/// then offers what it has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentOption {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub methods: Vec<PaymentMethod>,
}

/// A payment method on offer, `method` being one of the `PAYMENT_METHOD_*` words or one of a newer store. It
/// takes orders in `currency` of `min_total` to `max_total` minor units, both included; an absent bound is
/// none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentMethod {
    pub method: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_total: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_total: Option<i64>,
}
