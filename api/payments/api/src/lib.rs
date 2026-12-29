//! `paymentsapi` — the payments module's pure, transport-free capability contract: whether real money can be
//! charged here at all, how a person saves, sees and removes a payment method, and how another module charges one
//! ([`Charges`]) or has one paid on the provider's page ([`Pages`]), is told when the next period is due ([`Schedules`]) and asks what a provider paid out ([`Payouts`]). The edge glue lives in `paymentsrpc`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

mod charges;
mod pages;
mod payouts;
mod schedules;

pub use charges::*;
pub use pages::*;
pub use payouts::*;
pub use schedules::*;

/// Whether a payment provider is armed: set up with its secrets, so that methods can be saved and charged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderStatus {
    pub armed: bool,
}

/// The payment providers of this installation, for a page and for another module.
///
/// An error is no answer and never means "not armed", `Status::NotFound` included: a peer that does not know the
/// method gives it.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Providers: Send + Sync {
    /// Whether a provider is armed now. It says neither which one nor why there is none.
    #[http(verb = "GET", path = "/payments/provider", auth = "none", success = 200)]
    #[retry_safe]
    async fn provider_status(&self) -> Result<ProviderStatus, Error>;
}

/// How many payment methods a person may have, together with the pages that are open to save another one.
pub const MAX_METHODS_PER_PERSON: i64 = 10;
/// How many savings a person may start in an hour.
pub const MAX_SAVINGS_PER_HOUR: i64 = 10;
/// Byte cap on the `return_url` of a saving or a payment page.
pub const MAX_RETURN_URL_BYTES: usize = 1900;
/// The query parameter with the id of the saving in the address a person comes back to.
pub const SAVING_PARAMETER: &str = "payment_saving";

// The words an error of [`Methods`] starts with, before a colon.

/// No provider is armed for new methods. The status is `Status::Unavailable`.
pub const NO_PROVIDER: &str = "no_payment_provider";
/// The caller is a guest. The status is `Status::Forbidden`.
pub const GUEST_ACCOUNT: &str = "guest_account";
/// The caller has no contact email, or has not verified it. The status is `Status::Forbidden`.
pub const EMAIL_NOT_VERIFIED: &str = "email_not_verified";
/// The text was changed since the caller read it: show it again. The status is `Status::Conflict`.
pub const CONSENT_CHANGED: &str = "consent_changed";
/// The caller has [`MAX_METHODS_PER_PERSON`], without those that have run out; a page left without an end counts for a day. The status is
/// `Status::Conflict`.
pub const TOO_MANY_METHODS: &str = "too_many_methods";
/// The caller started [`MAX_SAVINGS_PER_HOUR`] in the last hour. The status is `Status::Conflict`.
pub const TOO_MANY_SAVINGS: &str = "too_many_savings";

/// What a person agrees to before a method is saved.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavingConsent {
    /// Names this text; it changes with every change of the text.
    pub version: String,
    /// `pl` or `en`.
    pub language: String,
    pub text: String,
}

/// A saving that waits for the person on the provider's page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartedSaving {
    pub saving_id: String,
    /// Where to send the person, to be opened as it is: absolute, or a path on the origin of this answer.
    pub url: String,
}

/// How a saving stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SavingState {
    /// The person has not finished at the provider, or the provider has not decided.
    Open,
    Saved,
    /// The provider or the bank refused to save it.
    Declined,
    /// Given up, or its page has expired.
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MethodState {
    /// It can be charged.
    Active,
    /// Its card has run out.
    Expired,
}

/// A saved card as its owner sees it, never with its number.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentMethod {
    pub id: String,
    /// The provider's word for the brand, as `visa`.
    pub brand: String,
    pub last_four: String,
    pub expiry_month: u8,
    pub expiry_year: u16,
    pub state: MethodState,
    /// How many schedules that have not ended use it. Only [`Methods::my_methods`] tells it, and an older process does not:
    /// `None` is never "none".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedules: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saving {
    pub id: String,
    pub state: SavingState,
    /// What was saved; `None` also when it was removed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<PaymentMethod>,
}

/// The payment methods of a person, the newest first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaymentMethods {
    pub methods: Vec<PaymentMethod>,
}

/// The payment methods of the caller.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Methods: Send + Sync {
    /// The text a person agrees to now, in `language`, `pl` or `en`; another one is `Status::Invalid`.
    #[http(
        verb = "GET",
        path = "/payments/consents/{language}",
        auth = "none",
        success = 200,
        path_args(language = "language")
    )]
    #[retry_safe]
    async fn saving_consent(&self, language: String) -> Result<SavingConsent, Error>;

    /// Records that the caller agreed to the text `consent_version` in `language` and opens the provider's page, in
    /// that language, to save a card on. Every call opens a page of its own.
    ///
    /// The person comes back to `return_url`, in every end, with [`SAVING_PARAMETER`] added to its query. An address at
    /// an origin the operator did not list, one over [`MAX_RETURN_URL_BYTES`] and an unknown language are
    /// `Status::Invalid`. The other refusals start with a word from [`NO_PROVIDER`] to [`TOO_MANY_SAVINGS`];
    /// `Status::Unavailable` without one can be tried again.
    #[http(verb = "POST", path = "/payments/savings", auth = "user", success = 201)]
    async fn start_saving(
        &self,
        identity: Identity,
        consent_version: String,
        language: String,
        return_url: String,
    ) -> Result<StartedSaving, Error>;

    /// How a saving of the caller stands, by the provider's answer while it is open; the return from the page proves
    /// nothing. `Status::NotFound` for a saving of somebody else, `Status::Unavailable` when the provider does not
    /// answer.
    #[http(
        verb = "GET",
        path = "/payments/savings/{id}",
        auth = "user",
        success = 200,
        path_args(saving_id = "id")
    )]
    #[retry_safe]
    async fn saving(&self, identity: Identity, saving_id: String) -> Result<Saving, Error>;

    /// The methods of the caller that were not removed, the ones that have run out included.
    #[http(verb = "GET", path = "/payments/methods", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_methods(&self, identity: Identity) -> Result<PaymentMethods, Error>;

    /// Takes a method of the caller out of use for good, at once. The provider is asked to remove it too, for as long as
    /// that takes. Again is no error; `Status::NotFound` for a method of somebody else.
    #[http(
        verb = "DELETE",
        path = "/payments/methods/{id}",
        auth = "user",
        success = 204,
        path_args(method_id = "id")
    )]
    #[retry_safe]
    async fn remove_method(&self, identity: Identity, method_id: String) -> Result<(), Error>;
}

/// How a method stands for a module that charges it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeldMethodState {
    Active,
    /// Its card has run out.
    Expired,
    /// Removed by its owner, with the account or at the provider: it can never be charged again.
    Removed,
}

/// A method as another module may know it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldMethod {
    pub id: String,
    /// Its owner: a caller compares it with the person it acts for.
    pub user_id: String,
    /// Where it is kept.
    pub provider: String,
    pub state: HeldMethodState,
    /// With `last_four` what a person knows it by; `None` after the end of the account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_four: Option<String>,
}

/// The payment methods for another module, by a call without a route.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait SavedMethods: Send + Sync {
    /// The method `method_id`; `Ok(None)` when there never was one. An error is no answer, `Status::NotFound` included:
    /// a peer that does not know the call gives it.
    #[retry_safe]
    async fn saved_method(&self, method_id: String) -> Result<Option<HeldMethod>, Error>;
}

#[cfg(test)]
mod tests;
