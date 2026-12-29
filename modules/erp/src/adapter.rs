use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use shippingapi::{Address, Present};
use storeapi::{AxisValue, Category, LocalText, OrderCompany, PriceListDecl, ProductGroup, ProductTexts};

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
    /// What the line says instead of the ERP product's own name; for an extra it may hold what the customer wrote.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

/// A product the ERP sells, with its stock level as the adapter counts it (for Odoo
/// `max(0, min(free_qty, virtual_available))`), which already counts every confirmed sales order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErpProduct {
    /// The ERP's own key of the product. Unlike `external_ref`, which a person can edit, it never
    /// moves to another product.
    pub(crate) id: String,
    pub(crate) external_ref: String,
    pub(crate) title: String,
    pub(crate) description: String,
    /// Gross, in minor units; `None` when the ERP's answer holds no number for it.
    pub(crate) price: Option<i64>,
    pub(crate) currency: String,
    pub(crate) active: bool,
    pub(crate) level: i64,
    pub(crate) details: ErpDetails,
}

/// What the ERP knows about a product beyond what sells it, as it states it: the sync fits it to
/// the store's limits. Each absent part clears the store's copy.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ErpDetails {
    pub(crate) group: Option<ProductGroup>,
    pub(crate) axes: Vec<AxisValue>,
    /// The values that tell the product from its siblings, for an ERP that gives them all one name;
    /// the store's title is that name with these after it.
    pub(crate) title_values: Vec<String>,
    /// The same values per language, for `texts.title`.
    pub(crate) title_value_texts: Vec<LocalText>,
    /// The name and description to send instead of the list's, from an ERP whose list is not in the
    /// shop's language.
    pub(crate) name: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) category: Option<Category>,
    /// Basis points.
    pub(crate) vat_rate_bp: Option<u32>,
    pub(crate) texts: ProductTexts,
    /// The adapter's own remarks on what it left out, listed with the sync's.
    pub(crate) notes: Vec<String>,
}

/// One file of a product's media list as the ERP names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErpMedia {
    /// Names this version of the file, so a changed file has another key. Opaque: not the hash of
    /// the bytes for every ERP.
    pub(crate) key: String,
    pub(crate) alt: LocalText,
    /// Why the store cannot take the file, when the ERP's list alone tells: its bytes are not asked
    /// for.
    pub(crate) unusable: Option<String>,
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
    /// Where the customer wants to hear about the order, for the customer record. `None` for a present, whose
    /// record is made from the recipient's name.
    pub(crate) email: Option<String>,
    pub(crate) currency: String,
    /// What the customer paid for, the extras and the delivery included.
    pub(crate) lines: Vec<OrderLine>,
    /// Who buys, when it is a company. An adapter that cannot write it rejects the order: it is never sold as
    /// a private one.
    pub(crate) company: Option<OrderCompany>,
}

/// One ERP. `reference` is the store order id; `create_sales_order` is not idempotent, so a
/// caller searches by reference before it creates.
#[async_trait]
pub(crate) trait ErpAdapter: Send + Sync {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError>;

    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError>;

    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError>;

    /// Tells whoever packs the confirmed sales order `id` that it is a present: the message, the wished day and
    /// whether the parcel holds no prices, where no document of the customer shows them. A repeat adds nothing.
    /// By default the adapter has no such place and refuses.
    async fn note_present(&self, id: &str, _present: &Present) -> Result<(), ErpError> {
        Err(ErpError::Rejected(format!(
            "the ERP takes no present for sales order {id}"
        )))
    }

    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError>;

    /// Every product the ERP sells now; one missing from the answer has vanished. The order is the
    /// same from call to call: of a group, the products listed first keep their place.
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError>;

    /// The details of every product of `products`, the list just read, by `ErpProduct::id`. An answer
    /// that leaves anything unknown is an error, never a product without a group. By default the
    /// details the list itself carries.
    async fn product_details(&self, products: &[ErpProduct]) -> Result<BTreeMap<String, ErpDetails>, ErpError> {
        Ok(products.iter().map(|p| (p.id.clone(), p.details.clone())).collect())
    }

    /// The media list of each product the ERP keeps media for, by `external_ref`: an empty list
    /// clears the store's, a product left out is not touched. By default the ERP keeps none.
    async fn product_media(&self) -> Result<BTreeMap<String, Vec<ErpMedia>>, ErpError> {
        Ok(BTreeMap::new())
    }

    /// The bytes of the file `product_media` listed under `key`.
    async fn media_file(&self, key: &str) -> Result<Vec<u8>, ErpError> {
        Err(ErpError::Rejected(format!("the ERP has no media file {key}")))
    }

    /// Every price list the ERP keeps for companies, with all its rows; a list missing from the answer is
    /// gone. An answer that leaves anything unknown is an error, never a shorter list. `None`, the default,
    /// from an ERP this adapter reads no lists of.
    async fn price_lists(&self) -> Result<Option<Vec<PriceListDecl>>, ErpError> {
        Ok(None)
    }

    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError>;

    /// Strips the personal data from every customer record made for `customer` (a deleted user);
    /// a customer with none is done. The company of a sales order stays.
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError>;

    /// Strips what a deleted customer wrote from the sales orders of these `references`: the present, and what the
    /// lines of the products `text_refs` say instead of the product's name. A repeat goes on with what is left.
    /// `Rejected` when the ERP keeps some of it for good; the rest is cleared then too. So by default it is.
    async fn clear_order_texts(&self, _references: &[String], _text_refs: &[String]) -> Result<(), ErpError> {
        Err(ErpError::Rejected("the ERP clears no texts of sales orders".into()))
    }
}
