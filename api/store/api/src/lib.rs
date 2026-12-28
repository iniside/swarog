//! `storeapi` — the store module's pure, transport-free capability contract. The edge glue
//! lives in `storerpc`.
//!
//! All seven traits share the `store` prefix, so their method names are globally distinct.
//!
//! `CatalogFeed`, `PriceLists`, `Orders`, `Fulfillment`, `PartialRefunds` and `OrderProblems` are wire-only: no
//! `#[http]`, no caller `Identity`, reachable only by a trusted caller in-process or over the internal edge.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod cart;
mod codes;
mod company;
mod company_orders;
mod delivery;
mod families;
mod listing;
mod media;
mod order_problems;
mod partial_refunds;
mod price_lists;
mod quote;
mod vat;

pub use cart::*;
pub use codes::*;
pub use company::*;
pub use company_orders::*;
pub use delivery::*;
pub use families::*;
pub use listing::*;
pub use media::*;
pub use order_problems::*;
pub use partial_refunds::*;
pub use price_lists::*;
pub use quote::*;
pub use vat::*;

/// The source of products the store owns itself (created by the operator in admin).
pub const SOURCE_OWN: &str = "own";

/// Reserved for in-game products; refused as a product source until the in-game plan.
pub const SOURCE_VIRTUAL: &str = "virtual";

/// How a product is fulfilled. On the wire as `"physical"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductKind {
    Physical,
}

/// What a price is paid in. On the wire as `"fiat"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceSource {
    Fiat,
}

/// A catalog product, keyed `(source, external_ref)`. Store never interprets `source`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Product {
    pub id: String,
    pub source: String,
    pub external_ref: String,
    pub kind: ProductKind,
    pub title: String,
    pub description: String,
}

/// A product's offer. `price` is in minor units of `currency` (ISO 4217). The window bounds
/// are RFC 3339 timestamps; an absent bound is open.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    pub price: i64,
    pub price_source: PriceSource,
    pub currency: String,
    pub available_from: Option<String>,
    pub available_until: Option<String>,
    pub active: bool,
}

/// Units a customer can still buy: level minus live reservations minus committed paid lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockView {
    pub available: i64,
}

/// A price reduction the store can prove. `lowest_price` is the lowest price of the 30 days before
/// the reduction, in minor units of the offer's currency and above the offer's price; a percentage is
/// counted from it. `starts_at` is when the reduction began, an RFC 3339 timestamp.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PriceReduction {
    pub lowest_price: i64,
    pub starts_at: String,
}

/// A product as the storefront shows it. `reduction` is absent when there is none to announce; it
/// speaks of the offer's price, on sale or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductView {
    pub product: Product,
    pub offer: Offer,
    pub stock: StockView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduction: Option<PriceReduction>,
}

/// One requested cart line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CartLine {
    pub product_id: String,
    pub quantity: i64,
}

/// An order's state: `pending → paid → fulfilled`, `refunded`, `chargeback`, and
/// `cancelled` for a pending order whose checkout expired or whose customer cancelled it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderState {
    Pending,
    Paid,
    Fulfilled,
    Refunded,
    Chargeback,
    Cancelled,
}

/// Why an order needs the operator. `payment_mismatch`: a verified payment whose amount or
/// currency does not match the order; the order is not paid by it and the operator refunds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttentionReason {
    OutOfStock,
    PaidAfterCancel,
    RefundFailed,
    PaymentMismatch,
}

/// One reason an order needs the operator; `since` is an RFC 3339 timestamp.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attention {
    pub reason: AttentionReason,
    pub since: String,
}

/// One line of an order, priced when the checkout started. `unit_price` is what the customer pays for a
/// piece. `list_price` is its price without the promo code: every line of an order with a `code` has it,
/// also one the code takes nothing off, and no other line does.
///
/// `set` is the `OrderSet::id` of the product set the pieces are in, and `price_before_set` the shop's price
/// of a piece before it: both are there or none. What the set took off a piece is `price_before_set` less
/// `list_price`, or less `unit_price` without a `list_price`. Pieces of one asked line that differ in set or
/// price are neighbouring lines.
///
/// `net_price` and `net_total` are the net amounts of `unit_price` and of that times `quantity`, each rounded on
/// its own; only the lines of an order with a `company` have them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLine {
    pub index: u32,
    pub product_id: String,
    pub kind: ProductKind,
    pub external_ref: String,
    pub title: String,
    pub quantity: i64,
    pub unit_price: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_price: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_before_set: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_price: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_total: Option<i64>,
}

/// The promo code an order was made with, in capitals, as it was then: a later change of the code
/// changes no order. `taken_off` is the sum over the lines of quantity times `list_price` less
/// `unit_price`, always above 0, in minor units of the order's currency.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderCode {
    pub code: String,
    pub percent: i64,
    pub taken_off: i64,
}

/// A product set the order was made with `times` times, as it was then: a later change of the set changes no
/// order. `taken_off` is what it took off the shop's prices, without the code, in minor units of the order's
/// currency; it can be 0 when the code took a piece out of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderSet {
    pub id: String,
    pub name: LocalText,
    pub percent: i64,
    pub times: i64,
    pub taken_off: i64,
}

/// An order. Every line has the order's `source`; `total`, in minor units of `currency`, is the amount
/// due: the sum of the lines plus the price of the delivery.
///
/// `number` is a short readable name of the order for people; an order without one is named by `id`.
/// `lines_total` is the sum of the lines at their `unit_price`; `code`, absent for an order without a promo
/// code and from an older store, tells what is already taken off it, and so do `sets`, the product sets it was
/// made with in the order they were applied, absent when there is none. `delivery` is absent for an order made without a method.
/// `payable_until` (RFC 3339) is set only while the order can still be paid.
///
/// The times of what happened to the order are RFC 3339 and absent while it did not happen. They are
/// facts beside `state`: an order paid after its cancel has both times, one refunded and then charged
/// back has both of those. An older store sends none of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    pub id: String,
    pub user_id: String,
    pub source: String,
    pub state: OrderState,
    pub currency: String,
    pub total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines_total: Option<i64>,
    pub lines: Vec<OrderLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<OrderDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// The set of reasons the order needs the operator for: at most one entry per reason, in
    /// reason order; empty when none.
    pub attention: Vec<Attention>,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payable_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_at: Option<String>,
    /// The name of the provider whose payment paid the order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_provider: Option<String>,
    /// The method that payment was made with, a `PAYMENT_METHOD_*` word, as the provider told it; absent when it
    /// did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_at: Option<String>,
    /// When a refund of the payment that paid the order was first asked for. Without `refunded_at` the
    /// refund is in progress: a request that failed and waits for the operator is not told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_requested_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded_at: Option<String>,
    /// When the customer's bank took the payment back; never set by a refund.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charged_back_at: Option<String>,
    /// What was given back so far by partial refunds the provider made, in minor units of `currency`; absent
    /// while there is none. It shrinks when one of them fails later. `state` does not change with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refunded_in_parts: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<OrderCode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sets: Vec<OrderSet>,
    /// What the customer chose while the paid order lacked stock; absent while they chose nothing. It stays
    /// after the order was refunded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_choice: Option<StockChoice>,
    /// The stock choices the store would newly take from the customer now: a recorded one is not among them, nor is
    /// any once a refund stands. It does not know of a sent parcel: `shipping` decides about that. Present, though it may be empty,
    /// for a paid order marked `out_of_stock`; absent for any other and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_stock_choices: Option<Vec<StockDecision>>,
    /// The payments that came for the order and did not pay it, in the order they came; those given back too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mismatched_payments: Vec<MismatchedPayment>,
    /// The VAT in `total`, at the rates of the lines and the delivery when the order was made; a refund does
    /// not change it. Absent when the rate of a line, or of a delivery that costs something, was not known,
    /// and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat: Option<VatBreakdown>,
    /// The company the order was made for; absent for a private order and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company: Option<OrderCompany>,
}

/// A provider's hosted checkout for one order: the customer is sent to `redirect_url`, which
/// stops working at `expires_at` (RFC 3339). `method` is the one payment method the session takes; absent
/// for a session without a restriction and from an older store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckoutSession {
    pub order_id: String,
    pub provider: String,
    pub redirect_url: String,
    pub expires_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
}

/// A feeder's declaration of one product and its offer under the feeder's source.
///
/// The fields after `offer` are optional and an absent one clears what an earlier declaration
/// gave: no `group` takes the product out of its family. `axes` need a `group`. Their texts hold
/// no control character, except that `texts.description` may hold newlines and tabs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductDecl {
    pub external_ref: String,
    pub kind: ProductKind,
    pub title: String,
    pub description: String,
    pub offer: Offer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<ProductGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub axes: Vec<AxisValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<Category>,
    /// In basis points: 2300 is 23 %.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vat_rate_bp: Option<u32>,
    #[serde(default, skip_serializing_if = "ProductTexts::is_empty")]
    pub texts: ProductTexts,
}

/// A feeder's stock level for one product. `source_rev` is monotonic per source.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockLevel {
    pub external_ref: String,
    pub level: i64,
    pub source_rev: i64,
}

/// Byte cap on an idempotency key.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 128;
/// Byte cap on a source name.
pub const MAX_SOURCE_BYTES: usize = 32;
/// Byte cap on an external reference.
pub const MAX_EXTERNAL_REF_BYTES: usize = 128;
/// Byte cap on a product title.
pub const MAX_TITLE_BYTES: usize = 200;
/// Byte cap on a product description.
pub const MAX_DESCRIPTION_BYTES: usize = 4096;
/// Byte length of an ISO 4217 currency code.
pub const CURRENCY_CODE_BYTES: usize = 3;
/// Byte cap on a payment provider or fulfiller name.
pub const MAX_PROVIDER_NAME_BYTES: usize = 32;
/// Byte cap on a `begin_payment` return URL.
pub const MAX_RETURN_URL_BYTES: usize = 2048;
/// Most lines in one checkout.
pub const MAX_CART_LINES: usize = 50;
/// Largest quantity of one line.
pub const MAX_LINE_QUANTITY: i64 = 1_000;
/// Largest price in minor units.
pub const MAX_PRICE: i64 = 1_000_000_000;
/// Most entries in one `upsert_products`, `set_stock` or `put_price_lists` call (decls, levels, reflected orders,
/// price lists, their rows).
pub const MAX_FEED_BATCH: usize = 500;
/// Byte cap on the opaque paging cursor; a longer one is `Status::Invalid`.
pub const MAX_CURSOR_BYTES: usize = 256;
/// Upper bound on the `limit` of every paged read; a larger value is clamped to this.
pub const MAX_PAGE_LIMIT: i64 = 100;
/// The page size of a paged read when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;

/// One page of products. `next_cursor` is opaque and empty on the last page: a caller pages
/// until it is empty, never on a short page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductPage {
    pub items: Vec<ProductView>,
    pub next_cursor: String,
}

/// One page of orders. `next_cursor` is opaque and empty on the last page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPage {
    pub items: Vec<Order>,
    pub next_cursor: String,
}

/// The customer's store. The catalogue reads are public and answer every caller the same;
/// the other methods take the caller's identity as the leading `Identity`.
///
/// The ERP product that a delivery method is sold as is not goods: every catalogue read and
/// `check_products` treat it as an unknown product, and `start_checkout` as one that is off sale.
///
/// A paged read starts at an empty `cursor`; `limit == 0` means `DEFAULT_PAGE_LIMIT` and a
/// `limit` above `MAX_PAGE_LIMIT` is clamped to it. A negative `limit`, or a cursor that is
/// malformed or longer than `MAX_CURSOR_BYTES`, is `Status::Invalid`.
#[rpc(prefix = "store")]
#[async_trait]
pub trait Storefront: Send + Sync {
    /// Active products with an open offer window, one page in product id order.
    #[http(verb = "POST", path = "/store/products/list", auth = "none", success = 200)]
    #[retry_safe]
    async fn list_products(&self, cursor: String, limit: i64) -> Result<ProductPage, Error>;

    /// One product by id, on sale or not: a retired one reads with an inactive offer. An unknown
    /// id is `Status::NotFound`.
    #[http(
        verb = "GET",
        path = "/store/products/{id}",
        auth = "none",
        success = 200,
        path_args(product_id = "id")
    )]
    #[retry_safe]
    async fn get_product(&self, product_id: String) -> Result<ProductView, Error>;

    /// The families with a variant on sale, one page in family id order or in that of `sort`; the
    /// cursor and `limit` count families. A product in no group is a family of one. A variant is on
    /// sale while its offer is active and the database clock is inside its window.
    ///
    /// With a `filter` only the families it lets through are listed, each card still with all its
    /// variants on sale. A filter outside its caps, one that names no value for an axis, a price
    /// bound without a currency, outside `0..=MAX_PRICE` or above the other one, or stars outside
    /// `1..=MAX_STARS` is `Status::Invalid`. So is a cursor that comes from another `filter`, `sort` or `query`.
    ///
    /// With a `query` a family is listed when each of its words starts a word of the family: of a name
    /// it shows or the feed gave it, of its category, or of the title, an axis or a value of a variant.
    /// The words only a variant has must all be on one variant, which also passes the filter. Case and
    /// accents do not matter, and a character that is no letter or digit only parts words: a query of
    /// nothing else finds nothing, and a blank one is none. Without a `sort` the families whose name
    /// holds every word come first. Over `MAX_QUERY_BYTES` or `MAX_QUERY_WORDS` it is
    /// `Status::Invalid`.
    ///
    /// `facets` asks for `FamilyPage::facets`. They describe the whole listing, not the page, so one
    /// page of a walk is enough; a cursor is good with and without them.
    ///
    /// A page may be short, or empty, before the last one. A family whose price or rating changes
    /// between two pages can be on both or on neither when the listing goes by it. When too many listings with a filter, a sort, a query or
    /// facets are read at once the answer is `Status::Unavailable`, and the call may be repeated.
    #[http(verb = "POST", path = "/store/families/list", auth = "none", success = 200)]
    #[retry_safe]
    async fn list_families(
        &self,
        cursor: String,
        limit: i64,
        filter: Option<FamilyFilter>,
        sort: Option<FamilySort>,
        query: Option<String>,
        facets: Option<bool>,
    ) -> Result<FamilyPage, Error>;

    /// One family by its id or by the id of any of its products. A known family with nothing on
    /// sale is answered without variants; an unknown or malformed id is `Status::NotFound`.
    #[http(
        verb = "GET",
        path = "/store/families/{id}",
        auth = "none",
        success = 200,
        path_args(family_id = "id")
    )]
    #[retry_safe]
    async fn get_family(&self, family_id: String) -> Result<FamilyView, Error>;

    /// The families of the named products with their cards, for a page that keeps product ids: each
    /// family once, in family id order, whether or not anything of it is on sale. An id that names no
    /// product, a malformed one or that of a family included, is left out. More than
    /// `MAX_CARD_PRODUCTS` ids are `Status::Invalid`. It is never `Status::NotFound`: that is a
    /// process that does not know the call yet, so ask again later.
    #[http(verb = "POST", path = "/store/families/cards", auth = "none", success = 200)]
    #[retry_safe]
    async fn family_cards(&self, product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error>;

    /// The products on sale that have the codes a feeder gave them (`Product::external_ref`): one answer for
    /// each asked code, in the order asked, a repeated one included. ASCII letters match in either case and
    /// spaces around a code do not count. A code that no product can have, an empty or an over-long one, is
    /// answered as one that nothing on sale has. More than `MAX_ASKED_CODES` codes are `Status::Invalid`. It is
    /// never `Status::NotFound`: that is a process that does not know the call yet.
    #[http(verb = "POST", path = "/store/products/by-code", auth = "none", success = 200)]
    #[retry_safe]
    async fn products_by_code(&self, codes: Vec<String>) -> Result<Vec<CodeMatch>, Error>;

    /// The delivery methods that are switched on, in every currency, by currency, price and key; at
    /// most `MAX_DELIVERY_METHODS`. Empty when the shop has none.
    #[http(verb = "GET", path = "/store/delivery-methods", auth = "none", success = 200)]
    #[retry_safe]
    async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error>;

    /// The price, stock and sale state of the named products, for a cart kept by the page: each known
    /// product once, in product id order. An id that names no product, a malformed one included, is
    /// left out. More than `MAX_CART_LINES` ids are `Status::Invalid`. Nothing is held.
    #[http(verb = "POST", path = "/store/products/check", auth = "none", success = 200)]
    #[retry_safe]
    async fn check_products(&self, product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error>;

    /// What the lines cost now, with the promo `code` when one is asked. It is the source of every number
    /// a cart page shows. Nothing is held or written, and the answer is the same for every caller: a code
    /// the account may not use again is refused by the checkout only. Neither the stock nor whether the
    /// lines are of one source is judged.
    ///
    /// A code that does not apply is no error: the quote says why and counts without it. One that is
    /// unknown, off, not started, ended or used up is always `CODE_NOT_VALID`.
    ///
    /// The product sets the cart has whole lower its prices without being asked for. What a code does beside
    /// a set is a setting of the shop.
    ///
    /// `delivery_method` is the key of the chosen method, priced by `DeliveryMethod::price_for` the sum at
    /// list prices. One that is unknown, off or in another currency than the lines is `Status::Conflict`:
    /// choose again. Without one the smallest payable total is not judged, unless the store delivers by no
    /// method in the currency.
    ///
    /// The limits are those of a cart: 1 to `MAX_CART_LINES` lines of 1 to `MAX_LINE_QUANTITY` pieces.
    /// Outside them, when no line is on sale, and when those on sale have two currencies it is
    /// `Status::Invalid`. It is never `Status::NotFound`: that is a process that does not know the call yet.
    #[http(verb = "POST", path = "/store/cart/quote", auth = "none", success = 200)]
    #[retry_safe]
    async fn quote_cart(
        &self,
        lines: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
    ) -> Result<CartQuote, Error>;

    /// What the named products cost the company, each known one once, in product id order, on sale or not. The
    /// price list of the company counts when it is in the currency of the offer; without one the only break is
    /// the public price. An id that names no product, a malformed one included, is left out. More than
    /// `MAX_PRICED_PRODUCTS` ids are `Status::Invalid`.
    ///
    /// A caller who may not buy for the company gets `Status::Forbidden` with `COMPANY_NOT_ALLOWED`, and
    /// `Status::Unavailable` with `COMPANY_NO_ANSWER` when that is not known now. It is never
    /// `Status::NotFound`: that is a process that does not know the call yet.
    #[http(verb = "POST", path = "/store/company/prices", auth = "user", success = 200)]
    #[retry_safe]
    async fn company_prices(
        &self,
        identity: Identity,
        company_id: String,
        product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error>;

    /// What the lines cost the company now. It is the source of every number a cart shows to a customer who
    /// buys for a company. Nothing is held or written; the stock is not judged, nor whether the lines are of
    /// one source.
    ///
    /// The price of a product is the lowest of its public price and of the rows of the company's price list
    /// whose least quantity the cart reaches with all its pieces of that product. When the order would then cost
    /// less than the smallest total that can be paid, the public prices count for the whole cart. The delivery
    /// is priced by `DeliveryMethod::price_for` the sum at the prices that count.
    ///
    /// The errors about the company are those of `company_prices`, those about the cart and the delivery method
    /// those of `quote_cart`; the cart's shape is judged first.
    #[http(verb = "POST", path = "/store/company/quote", auth = "user", success = 200)]
    #[retry_safe]
    async fn quote_company_cart(
        &self,
        identity: Identity,
        company_id: String,
        lines: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
    ) -> Result<CompanyQuote, Error>;

    /// The payment providers `begin_payment` takes now, by name; empty when nothing can be paid. A
    /// provider that is not set up is left out, without a reason. One with `methods` lets the customer choose
    /// among them.
    #[http(verb = "GET", path = "/store/payment-providers", auth = "none", success = 200)]
    #[retry_safe]
    async fn list_payment_providers(&self) -> Result<Vec<PaymentOption>, Error>;

    /// Reserves the lines and creates the caller's pending order. All lines must be products
    /// of one source (one shipment, one fulfiller per order) whose offers share one currency
    /// (the order's `currency` and `total`); mixed sources or currencies are
    /// `Status::Invalid`. Not enough available stock is `Status::Conflict`.
    ///
    /// `delivery_method` is the key of a method that is on and in the order's currency; what it costs
    /// (`DeliveryMethod::price_for` the sum of the lines at list prices) is part of `total` and stays as it was when the
    /// order was made. It may be left out only while no method is on in that currency, else it is
    /// `Status::Invalid`, as a method in another currency is. An unknown one is `Status::NotFound`, one
    /// that is off `Status::Conflict`.
    ///
    /// `shown_total`, when given, is the total the customer was shown: if the order would cost anything
    /// else it is `Status::Conflict` with `CHECKOUT_TOTAL_CHANGED`. A refused checkout makes no order and
    /// holds no stock.
    ///
    /// The product sets in force that the cart has whole lower the prices, as in `quote_cart`. An asked line
    /// whose pieces then cost different amounts is neighbouring lines of the order.
    ///
    /// `code` is a promo code, compared without case. It is judged again here, whatever a quote said, and
    /// lowers the `unit_price` of the lines it applies to. One that does not apply is `Status::Conflict`
    /// whose message starts with its `CODE_*` word; the order is never made at the full price instead. A
    /// request with a code and without `shown_total` is `Status::Invalid` with
    /// `CHECKOUT_SHOWN_TOTAL_MISSING`, a replay too. An older store ignores the code, so its total is not
    /// the shown one.
    ///
    /// `company_id` is a company the caller buys for; without one the order is private. The prices are those of
    /// `quote_company_cart`, and the order keeps the company in `Order::company`. It needs `shown_total`, else it
    /// is `Status::Invalid` with `CHECKOUT_SHOWN_TOTAL_MISSING`, a replay too. A caller who may not buy for the
    /// company gets `Status::Forbidden` with `COMPANY_NOT_ALLOWED`, and `Status::Unavailable` with
    /// `COMPANY_NO_ANSWER` when that is not known now: this request made no order and may be repeated under its
    /// key. A code is `Status::Conflict` with `CODE_NOT_FOR_COMPANY`, and a line or a paid delivery without a
    /// known VAT rate `Status::Conflict` with `COMPANY_VAT_UNKNOWN`; the quote names them in its `obstacle`. So does it an
    /// order over the limit the caller has now, which is `Status::Conflict` with `COMPANY_OVER_LIMIT`.
    /// An older store or gateway ignores the company and answers a private order, one without `Order::company`,
    /// so no company is made before every process knows this parameter.
    ///
    /// `idempotency_key` is required and scoped to the caller: a replay with the same lines, delivery
    /// method, code and company returns the original order, whatever its `shown_total` and whatever changed
    /// since, the caller's right to buy for the company included; neighbouring lines of one product count as one
    /// line. The same key with other lines, another method, another code or another company, none included, is
    /// `Status::Conflict` with `CHECKOUT_KEY_USED`.
    #[http(verb = "POST", path = "/store/checkout", auth = "user", success = 201)]
    #[retry_safe]
    #[allow(clippy::too_many_arguments)]
    async fn start_checkout(
        &self,
        identity: Identity,
        lines: Vec<CartLine>,
        idempotency_key: String,
        delivery_method: Option<String>,
        shown_total: Option<i64>,
        code: Option<String>,
        company_id: Option<String>,
    ) -> Result<Order, Error>;

    /// Opens a hosted checkout at the named provider for the caller's pending order and
    /// returns where to send the customer. The order moves only on a verified provider event.
    ///
    /// Retry-safe because the order holds at most one open session: while one is open at
    /// `provider`, a repeat returns it; while one is open at another provider, or for an order
    /// that is not `pending`, it is `Status::Conflict`. So it is for an order that stopped being
    /// `pending` while the provider opened the session, which the store then expires.
    ///
    /// `return_url`, when given, is where the provider sends the customer back after paying or
    /// cancelling: it must be at one of the store's configured storefront origins (scheme, host
    /// and port exactly) and at most `MAX_RETURN_URL_BYTES`, else `Status::Invalid`. Omitted, the
    /// customer is not sent back. A repeat that returns the open session keeps its first one.
    ///
    /// `method`, when given, is the one payment method the session takes. A word that is no
    /// `PAYMENT_METHOD_*` is `Status::Invalid`; a method that `list_payment_providers` does not offer at
    /// `provider` for the order's currency and total is `Status::Conflict`. Omitted, a new session has no
    /// restriction and an open one is returned whatever its method.
    ///
    /// Another method than the open session's closes that session at the provider and opens a new one. When the
    /// provider does not confirm it closed, this is `Status::Conflict` with a `METHOD_CHANGE_*` word. After such an
    /// attempt every call asks the provider first and may be refused so too, or replace a session that closed
    /// late. Of two calls at once with different methods one is refused with `Status::Conflict` without a word.
    #[http(
        verb = "POST",
        path = "/store/orders/{id}/pay",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn begin_payment(
        &self,
        identity: Identity,
        order_id: String,
        provider: String,
        return_url: Option<String>,
        method: Option<String>,
    ) -> Result<CheckoutSession, Error>;

    /// The caller's orders, one page, newest first.
    #[http(verb = "POST", path = "/store/orders/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_orders(&self, identity: Identity, cursor: String, limit: i64) -> Result<OrderPage, Error>;

    /// One of the caller's orders; another user's or an unknown order is `Status::NotFound`.
    #[http(
        verb = "GET",
        path = "/store/orders/{id}",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn get_my_order(&self, identity: Identity, order_id: String) -> Result<Order, Error>;

    /// The orders made for a company, one page, newest first, for its managers and accountants.
    ///
    /// Anybody else gets `Status::Forbidden` with `COMPANY_ORDERS_NOT_ALLOWED`, and `Status::Unavailable` with
    /// `COMPANY_NO_ANSWER` when the caller's role is not known now. It is never `Status::NotFound`: that is a process
    /// that does not know the call yet.
    #[http(
        verb = "POST",
        path = "/store/companies/{company_id}/orders/list",
        auth = "user",
        success = 200,
        path_args(company_id = "company_id")
    )]
    #[retry_safe]
    async fn company_orders(
        &self,
        identity: Identity,
        company_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyOrderPage, Error>;

    /// One order made for the company, with the errors of `company_orders`. An unknown order, a private one and one
    /// of another company are `Status::NotFound`, all alike.
    #[http(
        verb = "GET",
        path = "/store/companies/{company_id}/orders/{id}",
        auth = "user",
        success = 200,
        path_args(company_id = "company_id", order_id = "id")
    )]
    #[retry_safe]
    async fn company_order(
        &self,
        identity: Identity,
        company_id: String,
        order_id: String,
    ) -> Result<CompanyOrder, Error>;

    /// Cancels the caller's `pending` order and returns it: its stock is free at once and its open
    /// checkout session is expired at the provider soon after. A payment that still arrives makes the
    /// order `paid` with the reason `paid_after_cancel`, as for an order whose checkout expired.
    ///
    /// Retry-safe because a cancelled order is returned as it is. In any other state it is
    /// `Status::Conflict`; another user's or an unknown order is `Status::NotFound`.
    #[http(
        verb = "POST",
        path = "/store/orders/{id}/cancel",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn cancel_order(&self, identity: Identity, order_id: String) -> Result<Order, Error>;
}

/// How a feeder (`erp`) keeps its products and stock in the store. `source` is the
/// feeder's name; `own` and `virtual` are `Status::Invalid`.
#[rpc(prefix = "store")]
#[async_trait]
pub trait CatalogFeed: Send + Sync {
    /// Creates or replaces each product and its offer under `(source, decl.external_ref)`.
    /// Retry-safe because the call is a pure upsert of the given values: a replay writes the
    /// same rows. A feeder sends one call at a time, so a replay never overtakes a later call.
    ///
    /// Two products of one family never have the same axis values: a duplicate inside the call is
    /// `Status::Invalid`, and a stored product whose values the call gives to another one leaves
    /// the family until it is declared again. A call with more than `MAX_FAMILY_VARIANTS`
    /// products of one group is `Status::Invalid`; a family that grows past it across calls
    /// drops products this call does not name, retired ones first, then the longest undeclared.
    /// When products of one call name a group or category differently, the last one counts.
    #[retry_safe]
    async fn upsert_products(&self, source: String, decls: Vec<ProductDecl>) -> Result<(), Error>;

    /// In one transaction, sets each level whose `source_rev` is newer than the stored one
    /// (an equal or older one is ignored as stale) and, for each product whose level this
    /// call applies, drops that product's committed lines of the orders in `reflected_orders`
    /// (orders the feeder's level already counts). A line for a product whose level this call
    /// does not apply stays committed, so a level and the sales it counts move together. An
    /// unknown order id, or an order of another source, is ignored. Retry-safe because a
    /// replay carries no newer `source_rev`, so it applies no level and drops no line. A level
    /// for an unknown or retired reference is ignored.
    #[retry_safe]
    async fn set_stock(
        &self,
        source: String,
        levels: Vec<StockLevel>,
        reflected_orders: Vec<String>,
    ) -> Result<(), Error>;

    /// Takes the product off sale. Retry-safe: retiring a retired or unknown reference is
    /// `Ok`.
    #[retry_safe]
    async fn retire(&self, source: String, external_ref: String) -> Result<(), Error>;

    /// Stores one file, given as standard base64 with padding, under the SHA-256 of its bytes.
    /// The bytes decide the type: a PNG, JPEG or WebP picture of at most `MAX_IMAGE_BYTES`, or a
    /// GLB model of at most `MAX_MODEL_BYTES` whose every `uri` is a
    /// `data:<type>/<subtype>;base64,` one. The GLB's JSON chunk holds at most
    /// `MAX_GLB_JSON_BYTES`, embedded `data:` uris included, so larger pictures belong in its
    /// binary chunk. Anything else is `Status::Invalid`. A file no product links is deleted after
    /// a grace period.
    /// Retry-safe because the bytes are the key: a repeat of stored bytes answers the same and
    /// starts the grace period again.
    #[retry_safe]
    async fn upload_media(&self, data: String) -> Result<MediaFile, Error>;

    /// Gives the product exactly the files of `media`, in that order, in one transaction; an
    /// empty list takes all of them away. The store tells a picture from a 3D model by the stored
    /// bytes. A file taken off a product starts its grace period, as in `upload_media`.
    ///
    /// When the store lacks a file, the answer names every missing hash and nothing changes: the
    /// feeder uploads those and repeats the call. An unknown product is `Status::NotFound`; a
    /// retired one is accepted and shows its files when it is declared again. A hash that is not
    /// `MEDIA_SHA256_BYTES` of lowercase hex or is in the list twice, more than
    /// `MAX_PRODUCT_IMAGES` pictures or `MAX_PRODUCT_MODELS` models, and an alt text that is empty,
    /// over `MAX_MEDIA_ALT_BYTES` or holds a control character are `Status::Invalid`. Every error
    /// leaves the list as it was.
    ///
    /// Retry-safe because the list is the whole state: a replay writes nothing. A feeder sends one
    /// call at a time, so a replay never overtakes a later call.
    #[retry_safe]
    async fn replace_media(
        &self,
        source: String,
        external_ref: String,
        media: Vec<MediaDecl>,
    ) -> Result<MediaListOutcome, Error>;
}

/// How a feeder gives the store its price lists, in runs of several calls. The feeder numbers its runs, each
/// above the one before; the first call of a run begins it and closes every earlier one that is not finished.
/// Until a run is finished the last finished one counts, whole. `source` is as in `CatalogFeed`; the error
/// `Status::NotFound` only comes from a store that does not know the method.
#[rpc(prefix = "store")]
#[async_trait]
pub trait PriceLists: Send + Sync {
    /// Adds lists and rows to the run. A list with more rows than one call takes comes again in later calls of
    /// the run, under the same currency; its last name counts. A row for a product the store does not know is
    /// left out, and of two rows of one product and least quantity the lower price counts. A list keeps its
    /// place in the run also with no rows.
    ///
    /// More than `MAX_FEED_BATCH` lists, or rows of all lists together, a list named twice in one call or with
    /// another currency than earlier in the run, a run or a least quantity below 1, and a price outside
    /// `0..=MAX_PRICE` are `Status::Invalid`, and the call adds nothing.
    ///
    /// Retry-safe because a replay adds the same rows, and one that comes after the run was finished is `Closed`.
    #[retry_safe]
    async fn put_price_lists(
        &self,
        source: String,
        run: i64,
        lists: Vec<PriceListDecl>,
    ) -> Result<PriceRunAnswer, Error>;

    /// Makes the run the one that counts, all at once: every list of the source it does not name is gone, all of
    /// them when it names none. Retry-safe because finishing the run that counts again is `Accepted` and
    /// changes nothing.
    #[retry_safe]
    async fn finish_price_run(&self, source: String, run: i64) -> Result<PriceRunAnswer, Error>;
}

/// Most products in one `received_products` call: a whole family fits.
pub const MAX_RECEIVED_PRODUCTS: usize = MAX_FAMILY_VARIANTS;

/// Whether a user received one product, as `received_products` answers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceivedProduct {
    pub product_id: String,
    pub received: bool,
}

/// Order and product facts other modules check without reading store's tables. An error, `NotFound`
/// from a store that does not know the method included, is never an answer: the caller asks again.
#[rpc(prefix = "store")]
#[async_trait]
pub trait Orders: Send + Sync {
    /// The user who owns the order; `Ok(None)` for an unknown order.
    #[retry_safe]
    async fn order_owner(&self, order_id: String) -> Result<Option<String>, Error>;

    /// The order as its owner reads it; `Ok(None)` for an unknown order. The caller answers for who
    /// sees it.
    #[retry_safe]
    async fn find_order(&self, order_id: String) -> Result<Option<Order>, Error>;

    /// For each of `product_ids`, in their order: whether the user has a delivered piece of it that was
    /// not refunded. Only refunds that were made count. One that names lines takes its pieces, and an
    /// amount without lines takes none until the made refunds of the order reach its total, which takes
    /// all of them. A charged back order counts as refunded. An unknown user or product is
    /// `received: false`. More than `MAX_RECEIVED_PRODUCTS` ids are `Status::Invalid`.
    #[retry_safe]
    async fn received_products(&self, user_id: String, product_ids: Vec<String>)
        -> Result<Vec<ReceivedProduct>, Error>;

    /// The ids of every product in the family of `product_id`, itself included, sorted; those off sale
    /// or retired too, so the answer is not for a customer. At most `MAX_FAMILY_VARIANTS`, the cap a
    /// family is kept to. A product without a family is a family of its own and answers its id alone;
    /// an unknown product answers an empty list.
    #[retry_safe]
    async fn family_product_ids(&self, product_id: String) -> Result<Vec<String>, Error>;
}

/// How the fulfiller of an order reports it done.
#[rpc(prefix = "store")]
#[async_trait]
pub trait Fulfillment: Send + Sync {
    /// Moves a `paid` order to `fulfilled`, recording `fulfiller` and `idempotency_key`.
    /// Retry-safe because the key is required: a report for an order already fulfilled under
    /// the same key returns `Ok` without a change; under another key, or for an order not
    /// `paid` (e.g. refunded), it is `Status::Conflict`, which is final: the fulfiller stops
    /// retrying the report. An unknown order is `Status::NotFound`.
    #[retry_safe]
    async fn report_fulfilled(&self, order_id: String, fulfiller: String, idempotency_key: String)
        -> Result<(), Error>;
}

/// Refunds of a part of a paid order. The caller answers for who may ask.
///
/// **Every `Err` is unclear**, whatever its status: the request may have been taken. An older store that does
/// not know these methods answers `Status::NotFound`, so that status never means an unknown order or refund.
/// Only an `Ok` is an answer.
#[rpc(prefix = "store")]
#[async_trait]
pub trait PartialRefunds: Send + Sync {
    /// Asks for a refund of `lines_amount` for the named pieces and `delivery_amount` of the delivery price,
    /// in minor units of the order's currency. With no `lines`, `lines_amount` is bound only by what is left of
    /// the payment. The store sends it later; `store.partial_refund_settled` tells how it ended.
    ///
    /// Retry-safe because the key is required: the same key with the same content is the same refund, whatever
    /// became of it, or the same refusal, whatever changed since. So an attempt that arrives late never moves
    /// money that a repeat was refused. After an `Err` the caller repeats the call under the same key, never
    /// under a new one.
    #[retry_safe]
    async fn ask_partial_refund(
        &self,
        order_id: String,
        key: String,
        lines: Vec<RefundPieces>,
        lines_amount: i64,
        delivery_amount: i64,
    ) -> Result<PartialRefundAnswer, Error>;

    /// The refund with this id; `Ok(None)` when the store holds none.
    #[retry_safe]
    async fn find_partial_refund(&self, refund_id: String) -> Result<Option<PartialRefund>, Error>;

    /// The refund asked for under this key, or why it was refused; `Ok(None)` when the store keeps nothing under
    /// it. A request still on its way may bring either after that.
    #[retry_safe]
    async fn find_partial_refund_by_key(&self, key: String) -> Result<Option<PartialRefundByKey>, Error>;
}

/// What a customer decides about an order with a problem. The caller answers for `user_id` being who asks, and
/// for the parcel not being sent, which the store does not know.
///
/// **Every `Err` is unclear**, whatever its status: the choice may have been taken. An older store that does not
/// know the method answers `Status::NotFound`, so that status never means an unknown order. Only an `Ok` is an
/// answer.
#[rpc(prefix = "store")]
#[async_trait]
pub trait OrderProblems: Send + Sync {
    /// Records the choice of the order's owner and asks for the refunds it needs, at most one per payment and
    /// none started again after it failed.
    ///
    /// Retry-safe because a repeat of the recorded choice is `Accepted` whatever became of the order since, and
    /// changes nothing. `Wait` can be changed to `Refund`, never back, so a late repeat undoes no choice. A
    /// repeated `ReturnMismatched` also takes the mismatched payments that came meanwhile, while the order is
    /// unpaid.
    #[retry_safe]
    async fn choose_on_problem(
        &self,
        user_id: String,
        order_id: String,
        choice: ProblemChoice,
    ) -> Result<ProblemAnswer, Error>;
}

#[cfg(test)]
mod tests;
