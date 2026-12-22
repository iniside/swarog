//! What a customer's own profile holds ([`crate::CustomerProfile`]). Personal data: only its owner
//! reads it, and no event, log or directory answer carries it.

use serde::{Deserialize, Serialize};

/// Byte cap on [`CustomerDetails::first_name`] and [`CustomerDetails::last_name`], each.
pub const MAX_PERSON_NAME_BYTES: usize = 100;

/// Byte cap on [`CustomerDetails::phone`].
pub const MAX_PHONE_BYTES: usize = 32;

/// The languages [`CustomerDetails::language`] may name.
pub const CUSTOMER_LANGUAGES: [&str; 2] = ["pl", "en"];

/// What a customer sets, all of it at once: an empty (or missing) field is cleared. Values are stored
/// trimmed.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomerDetails {
    /// One email address. While [`CustomerProfileView::contact_email_read_only`] is set, only the
    /// sign-in email or an empty value is accepted, and neither changes it.
    pub contact_email: String,
    pub first_name: String,
    pub last_name: String,
    /// Digits, spaces and `+ - . / ( )`.
    pub phone: String,
    /// One of [`CUSTOMER_LANGUAGES`].
    pub language: String,
}

/// A customer's profile as its owner reads it; a field that was never set is empty.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomerProfileView {
    /// The sign-in email of an account that signs in with one (the oldest of several), else the
    /// address the customer gave, which proves nothing about who owns it.
    pub contact_email: String,
    /// Whether `contact_email` is the sign-in email.
    pub contact_email_read_only: bool,
    /// When the owner proved that `contact_email` is theirs, RFC3339.
    pub contact_email_verified_at: Option<String>,
    pub first_name: String,
    pub last_name: String,
    pub phone: String,
    pub language: String,
}
