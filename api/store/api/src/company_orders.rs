//! The orders of a company, as its managers and accountants see them.

use serde::{Deserialize, Serialize};

use crate::{OrderLine, OrderState, VatBreakdown};

/// The word that starts the message of a refused read of the orders of a company: the caller is no manager and no
/// accountant of it, it is switched off or it does not exist; which of them is not told. The status is
/// `Status::Forbidden`.
pub const COMPANY_ORDERS_NOT_ALLOWED: &str = "company_orders_not_allowed";

/// An order made for a company. It tells nothing of where and to whom it goes or how it was paid.
///
/// `user_id` is the account that made it, which may have left the company or be deleted since. Amounts are in minor
/// units of `currency` and gross unless named net. `products_total` is the sum of the lines; `total` adds `delivery`,
/// which is absent for an order without a delivery method. `delivery_net` is absent when the VAT rate of the delivery
/// is not known, `vat` as in `Order`. `refunded` is what the store gave back so far, the whole `total` after a full
/// refund; absent while that is nothing. A payment the customer's bank took back is told by `state` only.
/// `approval_id` is as in `Order`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyOrder {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    pub user_id: String,
    pub state: OrderState,
    pub created_at: String,
    pub currency: String,
    pub lines: Vec<OrderLine>,
    pub products_total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_net: Option<i64>,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat: Option<VatBreakdown>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_id: Option<String>,
}

/// One page of the orders of a company. `next_cursor` is opaque and empty on the last page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyOrderPage {
    pub items: Vec<CompanyOrder>,
    pub next_cursor: String,
}
