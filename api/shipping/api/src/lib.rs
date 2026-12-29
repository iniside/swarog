//! `shippingapi` — the shipping module's pure, transport-free capability contract. The edge
//! glue lives in `shippingrpc`.
//!
//! Shipping holds the delivery address; it reaches `store` only through `storeapi` and store
//! calls nothing here. `Shipments` is wire-only: no `#[http]`, no caller `Identity`, reachable
//! only by a trusted caller in-process or over the internal edge. `Delivery` is the customer's
//! side.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod book_address;
mod lockers;
mod order_problems;
mod parcels;
mod present;
mod returns;

pub use book_address::*;
pub use lockers::*;
pub use order_problems::*;
pub use parcels::*;
pub use present::*;
pub use returns::*;

/// Where a shipment is. On the wire as `"awaiting"`, `"shipped"`, `"delivered"` or
/// `"cancelled"`. A status only moves forward: `awaiting` to `shipped` or `cancelled`,
/// `shipped` to `delivered`; `delivered` and `cancelled` are final.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipmentStatus {
    Awaiting,
    Shipped,
    Delivered,
    Cancelled,
}

/// Byte cap on `Address::recipient`.
pub const MAX_RECIPIENT_BYTES: usize = 100;
/// Byte cap on `Address::line1` and `Address::line2`.
pub const MAX_ADDRESS_LINE_BYTES: usize = 200;
/// Byte cap on `Address::postal_code`.
pub const MAX_POSTAL_CODE_BYTES: usize = 20;
/// Byte cap on `Address::city`.
pub const MAX_CITY_BYTES: usize = 100;
/// Byte length of `Address::country`, an ISO 3166-1 alpha-2 code of two ASCII uppercase letters.
pub const COUNTRY_CODE_BYTES: usize = 2;
/// Byte cap on `Address::phone`.
pub const MAX_PHONE_BYTES: usize = 32;
/// Byte cap on the email of `Delivery::set_address`, trimmed.
pub const MAX_EMAIL_BYTES: usize = 320;
/// The languages an order's mail can be in; the `language` of `Delivery::set_address` is one of them.
pub const ORDER_LANGUAGES: [&str; 2] = ["pl", "en"];
/// Byte cap on a tracking number.
pub const MAX_TRACKING_BYTES: usize = 128;
/// Byte cap on an idempotency key.
pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 128;
/// Byte cap on a source name.
pub const MAX_SOURCE_BYTES: usize = 32;
/// The source name of the ERP fulfiller.
pub const SOURCE_ERP: &str = "erp";
/// The source name of the admin page.
pub const SOURCE_ADMIN: &str = "admin";
/// The source name of a delivery the carrier told about.
pub const SOURCE_CARRIER: &str = "carrier";
/// The closed set of values `record_status` accepts as `source`; any other is `Status::Invalid`.
pub const SHIPMENT_SOURCES: [&str; 3] = [SOURCE_ERP, SOURCE_ADMIN, SOURCE_CARRIER];
/// Byte cap on the opaque paging cursor; a longer one is `Status::Invalid`.
pub const MAX_CURSOR_BYTES: usize = 256;
/// Byte cap on `AddressEntry::label`.
pub const MAX_ADDRESS_LABEL_BYTES: usize = 64;
/// How many addresses one user's address book holds; one more is `Status::Conflict`.
pub const MAX_SAVED_ADDRESSES: i64 = 10;
/// Upper bound on the `limit` of `my_shipments`; a larger value is clamped to this.
pub const MAX_PAGE_LIMIT: i64 = 100;
/// The page size of `my_shipments` when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;

/// A delivery address. Only `shipping` stores it; no event carries it.
///
/// `recipient`, `line1`, `postal_code`, `city` and `country` are required: empty, or longer
/// than their `MAX_*_BYTES` cap, is `Status::Invalid`. `line2` and `phone` are optional (empty
/// allowed) but capped the same way. `country` must be exactly `COUNTRY_CODE_BYTES` ASCII
/// uppercase letters. A control, direction or zero-width character in any field is
/// `Status::Invalid`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Address {
    pub recipient: String,
    pub line1: String,
    pub line2: String,
    pub postal_code: String,
    pub city: String,
    /// ISO 3166-1 alpha-2 country code, two ASCII uppercase letters.
    pub country: String,
    pub phone: String,
}

/// Where the fulfilling side sends an order and whom it writes to. `Shipments` answers it, no
/// operation of `Delivery` does. On the wire the email stands beside the fields of `Address` and is
/// left out when there is none, so a peer that knows only one of the two shapes decodes the other. So does the
/// `present`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderAddress {
    #[serde(flatten)]
    pub address: Address,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present: Option<Present>,
}

/// What a user saves in the address book, all of it at once: a body that leaves a field out is
/// refused, never read as empty.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressEntry {
    /// The user's own name for the address; empty is allowed. Capped at `MAX_ADDRESS_LABEL_BYTES`
    /// and held to the same characters as `Address`.
    pub label: String,
    pub address: Address,
    /// `true` makes this the default in place of the current one. `false` never takes the default
    /// away: the first address of a book is its default, and it stays so until another takes over.
    pub is_default: bool,
}

/// One address of the caller's book. Exactly one address of a book that is not empty is the default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAddress {
    pub id: String,
    pub label: String,
    pub address: Address,
    pub is_default: bool,
}

/// One order's shipment. `tracking` is empty until a tracking number is recorded. `present` is what the order has after
/// `Delivery::set_address`: a caller that sent one and reads none asked a shipping too old to keep it. A page of
/// shipments never tells it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shipment {
    pub order_id: String,
    pub status: ShipmentStatus,
    pub tracking: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present: Option<Present>,
}

/// One page of the caller's shipments. `next_cursor` is opaque and empty on the last page: a
/// caller pages until it is empty, never on a short page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipmentPage {
    pub items: Vec<Shipment>,
    pub next_cursor: String,
}

/// One order's shipment as its owner reads it: it never carries the order's email. `tracking` is
/// empty until a tracking number is recorded. Each time is RFC 3339 in UTC, the first time the
/// shipment took that status, absent when it never did; the time of a cancel by a refund is that of
/// the refund.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderShipment {
    pub order_id: String,
    pub status: ShipmentStatus,
    pub tracking: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shipped_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancelled_at: Option<String>,
    /// The locker's own address when there is a `locker`.
    pub address: Address,
    /// Absent for a delivery by courier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locker: Option<OrderLocker>,
    /// The parcel of the current `tracking`. Absent when no carrier is asked about it, when the carrier tells of
    /// somebody else's parcel under that number, and in the answer of an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parcel: Option<OrderParcel>,
    /// Absent for an order that is no present, and in the answer of an older server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub present: Option<Present>,
}

/// What the fulfilling side (`erp`, the admin page) tells shipping and reads back.
#[rpc(prefix = "shipping")]
#[async_trait]
pub trait Shipments: Send + Sync {
    /// Moves the order's shipment to `status` and records `tracking` (empty keeps the stored
    /// one), emitting `shipping.status_changed`. `source` must be one of `SHIPMENT_SOURCES`;
    /// `idempotency_key` is required and scoped to the order. A `tracking` longer than
    /// `MAX_TRACKING_BYTES`, a `source` outside `SHIPMENT_SOURCES` or longer than
    /// `MAX_SOURCE_BYTES`, and an empty key or one longer than `MAX_IDEMPOTENCY_KEY_BYTES` are
    /// `Status::Invalid`.
    ///
    /// Retry-safe because the key is required: a replay under a known key of this order with the
    /// same `(status, tracking)` is `Ok` with no change; the same key with different arguments
    /// is `Status::Conflict`. Under a new key, the same status with a tracking number newly
    /// added or changed is accepted and updates the tracking (so tracking can be set after
    /// `shipped`); the same status with the same tracking, and a backward or otherwise illegal
    /// move, is `Status::Conflict`. `Status::Conflict` is final: the caller stops retrying. An
    /// order with no shipment (no address set) is `Status::NotFound`.
    #[retry_safe]
    async fn record_status(
        &self,
        order_id: String,
        status: ShipmentStatus,
        tracking: String,
        source: String,
        idempotency_key: String,
    ) -> Result<(), Error>;

    /// The delivery address of the order with the email given for it and its present, all as of one moment;
    /// `Ok(None)` when no address is set (or it was purged). From this call on `Delivery::set_address` refuses
    /// another present. For an order to a parcel locker it is the locker's, with the code first in
    /// `line2`, and another locker is refused too.
    #[retry_safe]
    async fn address_for(&self, order_id: String) -> Result<Option<OrderAddress>, Error>;

    /// Gives the order of `user_id` a copy of the address `address_id` of that person's book, with `email` and
    /// `language`, for a caller who acts without the person: what `Delivery::set_address` with the same values
    /// writes and emits. `email` is the person's verified one and is held to the rules of `set_address`, but must
    /// be there; `language` is one of `ORDER_LANGUAGES`. A value that breaks these is `Status::Invalid`.
    ///
    /// The book is read as it is now, and a later change of it changes no order. A refusal is an `Ok` of
    /// `BookAddressAnswer` and writes nothing. An error, `NotFound` from a shipping that does not know the method
    /// included, is never an answer: the caller asks again.
    ///
    /// Retry-safe: a repeat writes the same values again and emits nothing.
    #[retry_safe]
    async fn set_address_from_book(
        &self,
        order_id: String,
        user_id: String,
        address_id: String,
        email: String,
        language: String,
    ) -> Result<BookAddressAnswer, Error>;
}

/// The customer's side of shipping. Each method takes the caller's identity as the leading
/// `Identity`, except `search_lockers`, which answers the same to everybody.
#[rpc(prefix = "shipping")]
#[async_trait]
pub trait Delivery: Send + Sync {
    /// Sets the delivery address of the caller's own order and creates its `awaiting` shipment
    /// on the first call. Another user's or an unknown order is `Status::NotFound`; an order
    /// whose shipment is past `awaiting` is `Status::Conflict`. An `address` that breaks the
    /// rules on `Address` is `Status::Invalid`.
    ///
    /// `email` is where the customer wants to hear about this order. It is trimmed and its ASCII letters
    /// are lowered; one that is not a bare email address, or is longer than `MAX_EMAIL_BYTES`, is
    /// `Status::Invalid`. No operation of this trait answers it.
    ///
    /// `language` is the one to write to the customer in, one of `ORDER_LANGUAGES`; any other value is
    /// `Status::Invalid`. An order without one is written to in English.
    ///
    /// `locker_code` is the `Locker::code` an order takes whose delivery method is a parcel locker, in any case
    /// and with or without spaces; a blank one is none. Such an order needs it and a `phone`, and any other order
    /// refuses it. With a code only `recipient` and `phone` of the `address` are read: the rest is the locker's
    /// own address, so the caller leaves it empty. Another locker is refused once the order is paid or its address
    /// was read by `Shipments::address_for`; the same one again, and a first one, are always taken. Each refusal
    /// about lockers starts with a `LOCKER_*` word, and none of them changes the order. `Status::Unavailable` without
    /// one is a store that cannot be asked or a kind of delivery this server does not know.
    ///
    /// `present` says that the order is one. Without it the order keeps the present it has, and an empty one takes it
    /// away. The first one with the first address and the same one again are always taken; any other, one more or one
    /// less included, is refused once the order is paid or its address was read by `Shipments::address_for`. The
    /// `wished_day` the order already has is taken also when it has come. An order of a company takes none. Each
    /// refusal about a present starts with a `PRESENT_*` word.
    ///
    /// Retry-safe because each call replaces the address, the email and the language together: without an
    /// `email`, or with a blank one, the order keeps no email, and without a `language` no language.
    #[http(
        verb = "PUT",
        path = "/shipping/orders/{id}/address",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    #[allow(clippy::too_many_arguments)]
    async fn set_address(
        &self,
        identity: Identity,
        order_id: String,
        address: Address,
        email: Option<String>,
        language: Option<String>,
        locker_code: Option<String>,
        present: Option<Present>,
    ) -> Result<Shipment, Error>;

    /// The shipment of one of the caller's orders, paid or not. An order without an address,
    /// another user's and an unknown one are the same `Status::NotFound`.
    #[http(
        verb = "GET",
        path = "/shipping/orders/{id}/shipment",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn get_my_shipment(&self, identity: Identity, order_id: String) -> Result<OrderShipment, Error>;

    /// The returns of one of the caller's orders and whether another can be asked for. An order without an
    /// address, another user's and an unknown one are the same `Status::NotFound`.
    #[http(
        verb = "GET",
        path = "/shipping/orders/{id}/returns",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn my_returns(&self, identity: Identity, order_id: String) -> Result<OrderReturns, Error>;

    /// Asks to return pieces of the caller's own delivered order. A `request` that breaks the rules on
    /// `ReturnRequest` and a line the order does not have are `Status::Invalid`.
    ///
    /// Another user's and an unknown order are the same `Status::NotFound`. `Status::Conflict` is an order that is
    /// not delivered, whose last day has passed, whose payment was given back, which has an open return, more
    /// pieces than were bought less those held by other returns, more than `MAX_RETURNS_PER_DAY`, or a reason that a
    /// named line does not come back for (`RETURN_ONLY_FAULTY`).
    /// `Status::Unavailable` means that the order could not be checked now.
    ///
    /// NOT `#[retry_safe]`: a replay is a `Status::Conflict` with the return the first call opened.
    #[http(
        verb = "POST",
        path = "/shipping/orders/{id}/returns",
        auth = "user",
        success = 201,
        path_args(order_id = "id")
    )]
    async fn ask_return(
        &self,
        identity: Identity,
        order_id: String,
        request: ReturnRequest,
    ) -> Result<OrderReturn, Error>;

    /// Takes back a return the operator has not answered yet; its pieces can be returned again. One that is
    /// withdrawn already is answered as it is, and one in any other state is `Status::Conflict`. Another user's
    /// and an unknown id are the same `Status::NotFound`.
    #[http(
        verb = "POST",
        path = "/shipping/returns/{id}/withdraw",
        auth = "user",
        success = 200,
        path_args(return_id = "id")
    )]
    #[retry_safe]
    async fn withdraw_return(&self, identity: Identity, return_id: String) -> Result<OrderReturn, Error>;

    /// Takes the caller's choice about their own order with a problem; without a `choice` it is `Status::Invalid`. A
    /// success means that it is recorded, now or by an earlier call, with the refunds it needs asked for. What became
    /// of it is read from the order (`store.getMyOrder`), never from this answer: `stock_choice` for `Wait` and
    /// `Refund`, and `mismatched_payments` for `ReturnMismatched`, where a payment may stay `asked` for as long as its
    /// refund waits for an operator.
    ///
    /// `Status::Conflict` is a refusal, and its message starts with one of the `PROBLEM_*` words. An order of
    /// the caller whose shipment is shipped or delivered is refused as `PROBLEM_ALREADY_SENT` before the store is
    /// asked, also for a repeat; one with a cancelled shipment or none is not. Another user's and an unknown order
    /// are the same `Status::NotFound`, and a server without this operation answers it too.
    ///
    /// `Status::Unavailable` is never a refusal: the store is away, silent or too old, and the choice may have been
    /// taken. The caller tries again later.
    ///
    /// Retry-safe because a repeat of the recorded choice changes nothing. `Wait` can be changed to `Refund`, never
    /// back. A repeated `ReturnMismatched` also takes the mismatched payments that came meanwhile, while the order
    /// is unpaid.
    #[http(
        verb = "POST",
        path = "/shipping/orders/{id}/problem-choice",
        auth = "user",
        success = 204,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn choose_on_problem(
        &self,
        identity: Identity,
        order_id: String,
        choice: Option<ProblemChoice>,
    ) -> Result<(), Error>;

    /// The parcel lockers whose town, postal code or code fits `query`, at most `MAX_LOCKERS_FOUND`; empty when
    /// none does. Case and the accents of Polish letters do not matter. A `query` that has, trimmed, fewer than
    /// `MIN_LOCKER_QUERY_CHARS` or more than `MAX_LOCKER_QUERY_CHARS` characters is `Status::Invalid`.
    ///
    /// `Status::Unavailable` means that lockers cannot be searched, and its message starts with
    /// `LOCKER_NO_PROVIDER` or `LOCKER_NO_ANSWER`; one with neither word comes from a server on the way and is
    /// read as the second.
    #[http(verb = "POST", path = "/shipping/lockers/search", auth = "none", success = 200)]
    #[retry_safe]
    async fn search_lockers(&self, query: String) -> Result<Vec<Locker>, Error>;

    /// The caller's shipments, one page, newest first. A paged read starts at an empty
    /// `cursor`; `limit == 0` means `DEFAULT_PAGE_LIMIT` and a `limit` above
    /// `MAX_PAGE_LIMIT` is clamped to it. A negative `limit`, or a cursor that is malformed or
    /// longer than `MAX_CURSOR_BYTES`, is `Status::Invalid`.
    #[http(verb = "POST", path = "/shipping/shipments/list", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_shipments(&self, identity: Identity, cursor: String, limit: i64) -> Result<ShipmentPage, Error>;

    /// The caller's address book, the default first and then the oldest first. An order keeps a copy
    /// of its own address, so no write to the book changes an order.
    #[http(verb = "GET", path = "/shipping/addresses", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_addresses(&self, identity: Identity) -> Result<Vec<SavedAddress>, Error>;

    /// Saves a new address and answers it as saved. An `entry` that breaks the rules on
    /// `AddressEntry` is `Status::Invalid`; a book that holds `MAX_SAVED_ADDRESSES` is
    /// `Status::Conflict`. NOT `#[retry_safe]`: a replay would save it twice.
    #[http(verb = "POST", path = "/shipping/addresses", auth = "user", success = 201)]
    async fn add_address(&self, identity: Identity, entry: AddressEntry) -> Result<SavedAddress, Error>;

    /// Replaces one address of the caller's book with `entry` and answers it as saved. Another
    /// user's or an unknown id is `Status::NotFound`; a malformed `entry` is `Status::Invalid`.
    #[http(
        verb = "PUT",
        path = "/shipping/addresses/{id}",
        auth = "user",
        success = 200,
        path_args(address_id = "id")
    )]
    #[retry_safe]
    async fn update_address(
        &self,
        identity: Identity,
        address_id: String,
        entry: AddressEntry,
    ) -> Result<SavedAddress, Error>;

    /// Removes one address of the caller's book. When it was the default, the oldest one left
    /// becomes the default. Another user's or an unknown id is `Status::NotFound`. NOT
    /// `#[retry_safe]`: a replay after a successful delete is a `Status::NotFound`.
    #[http(
        verb = "DELETE",
        path = "/shipping/addresses/{id}",
        auth = "user",
        success = 204,
        path_args(address_id = "id")
    )]
    async fn delete_address(&self, identity: Identity, address_id: String) -> Result<(), Error>;
}

#[cfg(test)]
mod tests;
