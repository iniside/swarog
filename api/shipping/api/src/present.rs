//! An order that is a present, as `Delivery::set_address` takes it with the address.

use serde::{Deserialize, Serialize};

/// The most characters `Present::message` has, trimmed.
pub const MAX_PRESENT_MESSAGE_CHARS: usize = 300;
/// The last `Present::wished_day` a call takes, in days from today. The first is tomorrow.
pub const MAX_PRESENT_WISH_DAYS: i32 = 60;

/// The message of a refusal about a present starts with one of these `PRESENT_*` words and a colon, and the order
/// stays as it was.
///
/// `Status::Conflict`: the order is paid or its address was handed to the ERP, so its present stays as it is.
pub const PRESENT_FIXED: &str = "present_fixed";
/// `Status::Invalid`: an order of a company is no present.
pub const PRESENT_NOT_ALLOWED: &str = "present_not_allowed";
/// `Status::Invalid`: the message is too long or has characters it may not have.
pub const PRESENT_MESSAGE_REFUSED: &str = "present_message_refused";
/// `Status::Invalid`: the wished day is no day from tomorrow to `MAX_PRESENT_WISH_DAYS` days ahead.
pub const PRESENT_DAY_REFUSED: &str = "present_day_refused";

/// What the buyer says about an order that is a present. A field left out is empty, and one with every field empty
/// is no present.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Present {
    /// For the person who gets the parcel. Trimmed; it may hold newlines and tabs, but no other control character
    /// and no invisible one. No event, log or mail carries it.
    pub message: String,
    /// `YYYY-MM-DD`, a day in Warsaw. Only a wish: nobody promises it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wished_day: Option<String>,
    /// No prices in the parcel.
    pub hide_prices: bool,
}

impl Present {
    pub fn is_empty(&self) -> bool {
        *self == Present::default()
    }
}
