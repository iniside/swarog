//! Parcel lockers a customer can choose for a delivery, and why they cannot be answered.

use serde::{Deserialize, Serialize};

/// The fewest characters a search takes, trimmed.
pub const MIN_LOCKER_QUERY_CHARS: usize = 2;
/// The most characters a search takes, trimmed.
pub const MAX_LOCKER_QUERY_CHARS: usize = 60;
/// How many lockers one search answers at most.
pub const MAX_LOCKERS_FOUND: usize = 20;
/// Byte cap on `Locker::code` and on the `locker_code` of `Delivery::set_address`, spaces left out.
pub const MAX_LOCKER_CODE_BYTES: usize = 64;

/// The message of an error about lockers starts with one of these `LOCKER_*` words and a colon. This one and
/// `LOCKER_NO_ANSWER` come with `Status::Unavailable`. A search that finds nothing is never an error.
///
/// This server has no source of lockers, and trying again does not help.
pub const LOCKER_NO_PROVIDER: &str = "no_locker_provider";
/// The source of lockers does not answer now, or too many ask at once. The caller tries again later.
pub const LOCKER_NO_ANSWER: &str = "no_locker_answer";
/// `Status::Invalid`: the order goes to a parcel locker and the call names none.
pub const LOCKER_CODE_NEEDED: &str = "locker_code_needed";
/// `Status::Invalid`: the order does not go to a parcel locker and the call names one.
pub const LOCKER_CODE_NOT_ALLOWED: &str = "locker_code_not_allowed";
/// `Status::Invalid`: no locker that can take the parcel has this code.
pub const LOCKER_UNKNOWN: &str = "unknown_locker";
/// `Status::Invalid`: a delivery to a parcel locker needs a phone number.
pub const LOCKER_PHONE_NEEDED: &str = "locker_phone_needed";
/// `Status::Conflict`: the order is paid or its address was handed to the ERP, so it keeps its locker.
pub const LOCKER_FIXED: &str = "locker_fixed";

/// One parcel locker as its carrier describes it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locker {
    pub carrier: String,
    /// The carrier's own code of the locker, at most `MAX_LOCKER_CODE_BYTES`.
    pub code: String,
    pub name: String,
    pub line1: String,
    /// Empty when the address has one line.
    pub line2: String,
    pub postal_code: String,
    pub city: String,
    /// ISO 3166-1 alpha-2 country code, two ASCII uppercase letters.
    pub country: String,
    /// Where it stands, in the carrier's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The locker an order goes to, as it was when the order took it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderLocker {
    pub carrier: String,
    pub code: String,
    pub name: String,
}
