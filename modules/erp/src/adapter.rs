use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use shippingapi::Address;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ErpError {
    Rejected(String),
    Unavailable(String),
}

pub(crate) const ANONYMIZED_NAME: &str = "Deleted customer";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SalesOrderState {
    Draft,
    Confirmed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SalesOrder {
    pub(crate) id: String,
    pub(crate) state: SalesOrderState,
    pub(crate) shipped: bool,
    /// The currency the ERP priced the order in. An adapter names it at least for a draft, the
    /// one state the worker confirms from; a draft without it is not confirmed.
    pub(crate) currency: Option<String>,
}

/// The rejection of a sales order the ERP priced in another currency than the paid one. The order
/// job parks on it, so no later run confirms the order.
pub(crate) fn wrong_currency(id: &str, currency: &str, cancelled: bool) -> String {
    let fate = if cancelled {
        "was cancelled"
    } else {
        "could not be cancelled; cancel it in the ERP"
    };
    format!("sales order {id} was not created in {currency} and {fate}")
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OrderLine {
    pub(crate) external_ref: String,
    pub(crate) quantity: i64,
    pub(crate) unit_price: i64,
}

/// A product the ERP sells, with its stock level as the adapter counts it (for Odoo
/// `max(0, min(free_qty, virtual_available))`), which already counts every confirmed sales order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErpProduct {
    pub(crate) external_ref: String,
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) price: i64,
    pub(crate) currency: String,
    pub(crate) active: bool,
    pub(crate) level: i64,
}

/// A done outgoing picking of the sales order whose reference is `reference`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DonePicking {
    pub(crate) picking_id: String,
    pub(crate) reference: String,
    pub(crate) tracking: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewSalesOrder {
    pub(crate) reference: String,
    pub(crate) customer: String,
    pub(crate) address: Address,
    pub(crate) currency: String,
    pub(crate) lines: Vec<OrderLine>,
}

/// One ERP. `reference` is the store order id; `create_sales_order` is not idempotent, so a
/// caller searches by reference before it creates.
#[async_trait]
pub(crate) trait ErpAdapter: Send + Sync {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError>;

    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError>;

    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError>;

    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError>;

    /// Every product the ERP sells now; one missing from the answer has vanished.
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError>;

    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError>;

    /// Strips the personal data from every customer record made for `customer` (a deleted user);
    /// a customer with none is done.
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError>;
}
