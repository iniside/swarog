//! The border to a payment provider: what the module asks of one, in words of its own.
//!
//! A provider is connected with one sealed set of secrets, so one value speaks for one account in one mode for as
//! long as it lives. Amounts are in minor units, currencies in upper case. Every call ends within a limit of the
//! provider's own.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// Whether money moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Test,
    Live,
}

impl Mode {
    pub fn word(self) -> &'static str {
        match self {
            Mode::Test => "test",
            Mode::Live => "live",
        }
    }

    pub(crate) fn of(word: &str) -> Option<Mode> {
        [Mode::Test, Mode::Live].into_iter().find(|mode| mode.word() == word)
    }
}

/// Whose account at a provider, and in which mode: what is kept under one is unknown to every other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderAccount {
    /// The provider's own id of the account.
    pub id: String,
    pub mode: Mode,
}

/// Why a call has no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProviderError {
    /// The provider answered that this request did nothing. It tells nothing of an earlier request under the same
    /// key: when one had no answer it may have worked, and may be the very reason of this refusal, so only a lookup
    /// tells.
    Refused(String),
    /// This request surely did nothing and can be sent again: it never arrived, or was turned away before it was
    /// looked at, as with too many at once. Of an earlier request it tells as little as `Refused`.
    NotSent(String),
    /// It may or may not have happened: only a lookup tells.
    Unclear(String),
    /// As `Unclear`, and the same request under the same key is only given this answer again. A saving ends, and its
    /// customer is looked for. A charge or refund is looked up: this never says that it was not made.
    Stuck(String),
}

/// Why the payouts of an account, or what is in one, cannot be read, as far as the operator can do something about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PayoutTrouble {
    /// The provider does not take the key at all.
    KeyRefused,
    /// The key is good, but may not read this.
    NoRight,
    /// No answer, or none that can be used.
    NoAnswer,
    Other,
}

impl PayoutTrouble {
    /// As it is stored and told.
    pub fn word(self) -> &'static str {
        match self {
            PayoutTrouble::KeyRefused => "key_refused",
            PayoutTrouble::NoRight => "no_right",
            PayoutTrouble::NoAnswer => "no_answer",
            PayoutTrouble::Other => "other",
        }
    }
}

/// Why a page of payouts, or of what is in one, was not given.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoPayouts {
    pub trouble: PayoutTrouble,
    pub error: ProviderError,
}

impl From<ProviderError> for NoPayouts {
    fn from(error: ProviderError) -> NoPayouts {
        let trouble = match error {
            ProviderError::Refused(_) => PayoutTrouble::Other,
            ProviderError::NotSent(_) | ProviderError::Unclear(_) | ProviderError::Stuck(_) => PayoutTrouble::NoAnswer,
        };
        NoPayouts { trouble, error }
    }
}

/// A person who saves a method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavingRequest {
    /// Our id of the saving, also the key a repeat is known by.
    pub saving_id: String,
    /// The person's customer record at the provider; `None` has one made.
    pub customer_ref: Option<String>,
    pub email: String,
    pub return_url: String,
    /// The language of the provider's page: `pl` or `en`.
    pub language: String,
}

/// The provider's page a person is sent to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavingPage {
    pub saving_ref: String,
    pub customer_ref: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavingState {
    Open,
    Saved(SavedMethod),
    Declined,
    /// Given up, or its page has expired.
    Ended,
}

/// A saved card, never with its number or security code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedMethod {
    pub method_ref: String,
    pub customer_ref: String,
    pub brand: String,
    pub last_four: String,
    pub expiry_month: u8,
    pub expiry_year: u16,
}

/// What a saved card is shown by, as the provider tells it after a change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardLabel {
    pub brand: String,
    pub last_four: String,
    pub expiry_month: u8,
    pub expiry_year: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChargeRequest {
    /// Our id of the charge: the mark the payment carries and the key a repeat is known by.
    pub charge_id: String,
    pub customer_ref: String,
    pub method_ref: String,
    pub amount: i64,
    pub currency: String,
    /// What the person reads on the bank statement.
    pub statement: String,
}

/// A payment without a saved method, on a page of the provider.
#[derive(Clone, PartialEq, Eq)]
pub struct PayPageRequest {
    /// Our id of the page: the mark its payment carries from the start and the key a repeat is known by.
    pub page_id: String,
    pub amount: i64,
    pub currency: String,
    /// What is paid for.
    pub title: String,
    pub email: String,
    /// The language of the page: `pl` or `en`.
    pub language: String,
    /// Where the person goes back to, paid or not.
    pub return_url: String,
    /// When the page is over, in seconds since 1970; the same in every repeat.
    pub expires_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedPage {
    pub page_ref: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PayPageState {
    /// It can be paid, or it has a payment that is not decided.
    Open,
    /// Paid, with the payment as it is held.
    Paid(HeldCharge),
    /// Closed or run out: it can never be paid.
    Ended,
}

/// Which payment is looked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChargeQuery {
    /// The payment itself, whoever made it.
    Payment { payment_ref: String },
    /// The payment of this customer that carries our mark, after a charge without an answer.
    Mark { charge_id: String, customer_ref: String },
}

/// A payment as the provider holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldCharge {
    pub payment_ref: String,
    /// Our mark; `None` on a payment this module did not make.
    pub charge_id: Option<String>,
    pub amount: i64,
    pub currency: String,
    pub state: ChargeState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChargeState {
    /// The provider has not decided yet.
    Pending,
    /// Paid. It stays so after a refund or a dispute.
    Succeeded,
    /// Declined with a word of ours for the reason. The payment can still be paid until it is cancelled.
    Declined(DeclineReason),
    NeedsCustomer,
    /// Cancelled for good: it can never be paid.
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclineReason {
    NoFunds,
    Expired,
    /// The bank says no and does not say why, or the reason has no word here.
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefundRequest {
    /// Our id of the refund: the mark it carries and the key a repeat is known by.
    pub refund_id: String,
    pub payment_ref: String,
    pub amount: i64,
    pub currency: String,
}

/// A refund as the provider holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldRefund {
    pub refund_ref: String,
    /// Our mark; `None` on a refund made at the provider.
    pub refund_id: Option<String>,
    pub payment_ref: String,
    pub amount: i64,
    pub currency: String,
    pub state: RefundState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundState {
    /// Accepted; it waits for the provider, the bank or the person.
    Pending,
    /// Made. It can still fail later.
    Made,
    /// Failed or cancelled: the money is back with us.
    Failed,
}

/// A dispute as the provider holds it: the bank has taken the money back. A mere question of the bank, which takes
/// no money, is none until it becomes one. A payment can have several.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldDispute {
    pub dispute_ref: String,
    pub payment_ref: String,
    /// The disputed part, which can differ from what was paid.
    pub amount: i64,
    pub currency: String,
    pub state: DisputeState,
}

/// No state is the last one: a lost dispute can be appealed or still be won.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisputeState {
    /// Not decided; the money is taken.
    Opened,
    /// The money is back with us.
    Won,
    Lost,
}

/// A sum the provider has paid out to the bank account, as it holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldPayout {
    pub payout_ref: String,
    /// Negative when the provider takes money back.
    pub net: i64,
    pub currency: String,
    /// When it is to arrive, in seconds since 1970; only its day in UTC counts.
    pub arrives_at: i64,
    pub state: PayoutState,
    /// Somebody asked for it by hand: the provider never tells what is in it.
    #[serde(default)]
    pub by_hand: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutState {
    /// What is in it can still change.
    NotReady,
    /// What is in it is final and can be read.
    Ready,
    /// The bank did not take it or it was cancelled, whatever was said of it before.
    Failed,
}

/// A page of the payouts of an account.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PayoutList {
    pub payouts: Vec<HeldPayout>,
    /// Where the next page starts; `None` only when this is surely the last.
    pub next: Option<String>,
}

/// A page of what is in a payout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PayoutPage {
    pub lines: Vec<PayoutLine>,
    /// Where the next page starts; `None` only when this is surely the last.
    pub next: Option<String>,
}

/// One movement of money in a payout. `amount`, `fee` and `net` are in the currency of the payout and signed: what
/// goes away from us is negative, but a fee that is taken is positive.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PayoutLine {
    /// The provider's id of the movement.
    pub line_ref: String,
    pub kind: PayoutLineKind,
    /// The provider's own words for the kind, without any data of a person.
    pub provider_kind: String,
    pub amount: i64,
    pub fee: i64,
    pub net: i64,
    /// The amount of the payment, refund or dispute itself, in `own_currency`. Never negative: only `amount` has the sign.
    pub own_amount: Option<i64>,
    pub own_currency: Option<String>,
    /// The payment it is about, also for a refund or a dispute.
    pub payment_ref: Option<String>,
    pub refund_ref: Option<String>,
    /// Our mark on the payment, when the provider tells it.
    pub charge_id: Option<String>,
    /// Seconds since 1970.
    pub made_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PayoutLineKind {
    Payment,
    Refund,
    /// The money of a refund that failed is back.
    RefundFailed,
    Dispute,
    /// The money of a dispute is back.
    DisputeReturned,
    Fee,
    Other,
}

/// What a checked webhook tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebhookEvent {
    /// The provider's id of the event: the same for every delivery of it.
    pub event_id: String,
    pub fact: WebhookFact,
}

/// A state here is the one at the time of the event, and events come in any order: where two disagree, a lookup
/// tells which holds.
///
/// It is stored as JSON for 90 days and read by other versions of the module: fields and kinds are only added, a new
/// field with a default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookFact {
    /// The saving has moved; `saving_state` tells how it stands, as the event has no data of the card.
    Saving {
        saving_ref: String,
    },
    Charge(HeldCharge),
    Refund(HeldRefund),
    Dispute(HeldDispute),
    MethodRemoved {
        method_ref: String,
    },
    /// The provider holds the customer no more, nor its methods.
    CustomerRemoved {
        customer_ref: String,
    },
    /// The bank or somebody at the provider changed the card; it is the same method. The label goes from the stored
    /// fact once it is taken.
    MethodUpdated {
        method_ref: String,
        card: CardLabel,
    },
    Payout(HeldPayout),
}

#[async_trait]
pub trait PaymentProvider: Send + Sync {
    /// Opens the page a person saves a method on. The same saving gets the same page.
    async fn start_saving(&self, request: &SavingRequest) -> Result<SavingPage, ProviderError>;

    async fn saving_state(&self, saving_ref: &str) -> Result<SavingState, ProviderError>;

    /// Charges a saved method without the person.
    async fn charge(&self, request: &ChargeRequest) -> Result<HeldCharge, ProviderError>;

    /// `None` only when the provider surely holds no such payment.
    async fn find_charge(&self, query: &ChargeQuery) -> Result<Option<HeldCharge>, ProviderError>;

    /// Cancels a payment that is not paid and answers how it stands then: `Cancelled` also when it was cancelled
    /// before, `Succeeded` when it was paid meanwhile. Any other state means it is not cancelled and can still be
    /// paid.
    async fn cancel_charge(&self, payment_ref: &str) -> Result<HeldCharge, ProviderError>;

    /// Refunds a paid payment, whole or in part. `Refused` also when less is left to refund or a dispute is open.
    async fn refund(&self, request: &RefundRequest) -> Result<HeldRefund, ProviderError>;

    /// Every refund of the payment, the ones made elsewhere included.
    async fn refunds_of(&self, payment_ref: &str) -> Result<Vec<HeldRefund>, ProviderError>;

    /// Every dispute of the payment.
    async fn disputes_of(&self, payment_ref: &str) -> Result<Vec<HeldDispute>, ProviderError>;

    /// `Ok` also for a method that is gone already.
    async fn remove_method(&self, method_ref: &str) -> Result<(), ProviderError>;

    /// Whether the provider still holds the customer: somebody there can delete one. `false` only when it surely does not.
    async fn holds_customer(&self, customer_ref: &str) -> Result<bool, ProviderError>;

    /// Its saved methods and open pages go with it. `Ok` also for a customer that is gone already.
    async fn remove_customer(&self, customer_ref: &str) -> Result<(), ProviderError>;

    /// Removes the customer the start of the saving made, when that start never had an answer and is sent no more.
    /// Whether surely none is left: `false` when none was found by a search that can lag behind. `Refused` when the
    /// provider will not search or delete for this key.
    async fn remove_lost_customer(&self, _saving_id: &str) -> Result<bool, ProviderError> {
        Ok(true)
    }

    /// A page of the payouts made at `since` (seconds since 1970) or later, in any state. `after` is `next` of the
    /// page before. A provider whose payouts cannot be read here lists none.
    async fn list_payouts(&self, _since: i64, _after: Option<&str>) -> Result<PayoutList, NoPayouts> {
        Ok(PayoutList::default())
    }

    /// A page of the lines of a payout that is `Ready`; `after` is `next` of the page before. Only what moved the
    /// balance payments are paid out from is a line, so not the other side of a reserve, and the transaction of the
    /// payout itself is none. The nets of all lines add up to the net of the payout. `Refused` also when `after` is not taken.
    async fn payout_page(&self, _payout_ref: &str, _after: Option<&str>) -> Result<PayoutPage, NoPayouts> {
        Err(ProviderError::Unclear("payouts of this provider cannot be read yet".into()).into())
    }

    /// Whether it has pages for a payment without a saved method. One that has none is never asked for the three below.
    fn offers_pages(&self) -> bool {
        false
    }

    /// Opens the page a person pays on. The same request gets the same page. `Refused` when none was opened.
    async fn open_page(&self, _request: &PayPageRequest) -> Result<OpenedPage, ProviderError> {
        Err(ProviderError::Refused("this provider has no payment pages here".into()))
    }

    async fn page_state(&self, _page_ref: &str) -> Result<PayPageState, ProviderError> {
        Err(ProviderError::Refused("this provider has no payment pages here".into()))
    }

    /// Closes a page that is not paid and answers how it stands then. `Open` means that it is not closed: a payment on it is
    /// being decided.
    async fn close_page(&self, _page_ref: &str) -> Result<PayPageState, ProviderError> {
        Err(ProviderError::Refused("this provider has no payment pages here".into()))
    }

    /// Checks the signature over the raw bytes, then reads them without asking the provider. `None` for an event the
    /// module does not act on, `Refused` for a wrong signature or a body that cannot be read.
    fn read_webhook(
        &self,
        headers: &[(String, String)],
        raw_body: &[u8],
    ) -> Result<Option<WebhookEvent>, ProviderError>;
}
