use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use shippingapi::Address;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ErpError {
    Rejected(String),
    Unavailable(String),
}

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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OrderLine {
    pub(crate) external_ref: String,
    pub(crate) quantity: i64,
    pub(crate) unit_price: i64,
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
}
