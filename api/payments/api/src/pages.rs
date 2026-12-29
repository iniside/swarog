//! A payment on the provider's own page, without a saved method.

use std::fmt;

use async_trait::async_trait;
use opsapi::Error;
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on the title of a payment page.
pub const MAX_PAGE_TITLE_BYTES: usize = 200;
/// Byte cap on the email of a payment page.
pub const MAX_PAGE_EMAIL_BYTES: usize = 320;
/// How long a page can be paid on, counted from the first call for it.
pub const PAGE_HOURS: i32 = 12;

/// What is to be paid on a page.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewPage {
    /// As in [`crate::NewCharge`]. A page and a charge share the keys of a caller: one key is a page or a charge, never both.
    pub caller: String,
    pub key: String,
    pub user_id: String,
    /// In minor units, from 1 to [`crate::MAX_CHARGE_AMOUNT`].
    pub amount: i64,
    /// Three capital letters, as `PLN`.
    pub currency: String,
    /// What is paid for, as the page shows it: one line, at most [`MAX_PAGE_TITLE_BYTES`]. It is kept, so without any data of a
    /// person.
    pub title: String,
    /// Given to the provider for its page, and kept only until the page is open or has ended. At most
    /// [`MAX_PAGE_EMAIL_BYTES`].
    pub email: String,
    /// The language of the page: `pl` or `en`.
    pub language: String,
    /// Where the person comes back to, paid or not, at an origin the operator listed; at most
    /// [`crate::MAX_RETURN_URL_BYTES`]. Nothing is added to it, and coming back says nothing of the payment.
    pub return_url: String,
}

/// Without the email, so that a request can be logged.
impl fmt::Debug for NewPage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewPage")
            .field("caller", &self.caller)
            .field("key", &self.key)
            .field("user_id", &self.user_id)
            .field("amount", &self.amount)
            .field("currency", &self.currency)
            .field("title", &self.title)
            .field("language", &self.language)
            .field("return_url", &self.return_url)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageState {
    /// It can still be paid, or a payment on it is not decided.
    Open,
    /// Paid: the charge under the same key and with the same id is there. The only state that never changes.
    Paid,
    /// Closed before it was paid, or paid with money that made no charge and that the operator gave back.
    Closed,
    /// Its time ran out before it was paid.
    Expired,
    /// The provider never opened it, so nobody could pay.
    NotOpened,
    /// A state this process does not know.
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    /// The id its charge has once it is paid.
    pub id: String,
    pub state: PageState,
    /// Where to send the person, to be opened as it is: absolute, or a path on the origin of this installation. There only
    /// while the page is open and nobody asked to close it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// It is to be closed and the provider has not confirmed that.
    #[serde(default)]
    pub closing: bool,
    pub amount: i64,
    pub currency: String,
    /// The provider it is opened at, by its name.
    pub provider: String,
}

/// What [`Pages::open_page`] did. On every answer but `Page` nothing is kept and nobody can pay by this call.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageAnswer {
    /// The page under this key, opened now or before, as it stands; it can have ended.
    Page(Page),
    /// The key names a page of another person, amount or currency, or a charge that was made without a page.
    OtherContents,
    AccountDeleted,
    /// The provider this installation uses now has no such pages here.
    NotOffered,
}

/// What [`Pages::close_page`] did.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosePageAnswer {
    /// It has ended, by this call or before, and `state` tells how. `Paid` is an end too.
    Ended(Page),
    /// The provider has not confirmed it, or a payment is being decided. It can still end as `Paid`.
    Asked(Page),
    /// The key names no page, and nothing stops one from being opened under it later.
    NoSuchPage,
}

/// Payments on the provider's page, for another module. No person has a route to them.
///
/// **A paid page is a charge** of [`crate::Charges`] under the same caller, key and id, with an empty `method_id`. The
/// event `payments.charge_changed` tells it as `succeeded`, and refunds, disputes and payouts are those of any charge. That holds
/// also for a page that is paid after it was closed or ran out, or after its account was deleted: the caller decides
/// then whether the money goes back. No event tells an end without a payment; [`Pages::page_by_key`] does.
///
/// An error, `NotFound` from a process that does not know the call included, is never an answer: ask again with the
/// same key.
#[rpc(prefix = "payments")]
#[async_trait]
pub trait Pages: Send + Sync {
    /// Opens a page once per `(caller, key)`, however often it is asked. The title, the email, the language and the return
    /// address of the first call stay. A page is one try; another try has another key.
    ///
    /// `Status::Invalid` for a value that breaks the rules of [`NewPage`]. `Status::Unavailable` while the provider does not answer:
    /// the page may be open there, but nobody has its address, and a repeat gets it. The same status, starting with
    /// [`crate::NO_PROVIDER`], when none is armed, and then nothing was kept.
    #[retry_safe]
    async fn open_page(&self, page: NewPage) -> Result<PageAnswer, Error>;

    /// The page under a key, after a question to the provider while it is open; `None` when there is none.
    #[retry_safe]
    async fn page_by_key(&self, caller: String, key: String) -> Result<Option<Page>, Error>;

    /// Closes the page under a key, so that it cannot be paid any more. Asking again tells how it stands then.
    #[retry_safe]
    async fn close_page(&self, caller: String, key: String) -> Result<ClosePageAnswer, Error>;
}
