//! An order's address copied from its owner's address book, without the person.

use serde::{Deserialize, Serialize};

/// What `Shipments::set_address_from_book` did. On every answer but `Set` the order is as it was.
#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BookAddressAnswer {
    /// The order has the address, the email and the language.
    Set,
    /// The book of the person holds no such address.
    AddressGone,
    /// The saved address no longer passes the rules of `Address`; the person has to save it anew.
    AddressUnusable,
    AccountDeleted,
    /// Unknown, or another person's.
    NoSuchOrder,
    /// The order was shipped or delivered.
    OrderSent,
    /// The order was cancelled, refunded or charged back, and is not sent.
    OrderGivenUp,
    /// The order goes to a parcel locker.
    NotToAnAddress,
}
