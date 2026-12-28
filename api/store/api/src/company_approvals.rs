//! A buyer's request that a manager approves an order over their limit.

use serde::{Deserialize, Serialize};

use crate::{CompanyOrderLimit, OrderDelivery};

/// The word of a request refused with `Status::Conflict` because the caller may order this cart without an approval.
pub const COMPANY_APPROVAL_NOT_NEEDED: &str = "company_approval_not_needed";
/// The word of a request refused with `Status::Conflict` because the caller has `MAX_OPEN_APPROVALS` open ones for the
/// company.
pub const COMPANY_APPROVALS_FULL: &str = "company_approvals_full";

/// The word of a change refused with `Status::Conflict` because the request does not stand as the caller saw it any
/// more. The text after it tells the state and the revision it has now.
pub const COMPANY_APPROVAL_CHANGED: &str = "company_approval_changed";

/// The word of a refused read of the requests of a company, or of a decision: the caller is no manager and, for a read,
/// no accountant of it, it is switched off or it does not exist; which of them is not told. The status is
/// `Status::Forbidden`.
pub const COMPANY_APPROVALS_NOT_ALLOWED: &str = "company_approvals_not_allowed";
/// The word of a decision refused with `Status::Forbidden` because the request is the caller's own.
pub const COMPANY_APPROVAL_OWN: &str = "company_approval_own";

/// Why an approval does not count for a cart: the word of `ApprovalFit::reason`, and that of a checkout refused with
/// `Status::Conflict`.
///
/// The caller has no such request for the company; whether somebody else has is not told.
pub const COMPANY_APPROVAL_UNKNOWN: &str = "company_approval_unknown";
/// It waits, or it was rejected, withdrawn or sent back for changes.
pub const COMPANY_APPROVAL_NOT_APPROVED: &str = "company_approval_not_approved";
/// It ran out.
pub const COMPANY_APPROVAL_EXPIRED: &str = "company_approval_expired";
/// An order was made with it that is not cancelled without a payment.
pub const COMPANY_APPROVAL_USED: &str = "company_approval_used";
/// Another product or quantity was approved.
pub const COMPANY_APPROVAL_OTHER_LINES: &str = "company_approval_other_lines";
/// Another delivery method was approved.
pub const COMPANY_APPROVAL_OTHER_DELIVERY: &str = "company_approval_other_delivery";
/// The gross or the net total is higher than the approved one now, or in another currency.
pub const COMPANY_APPROVAL_HIGHER_TOTAL: &str = "company_approval_higher_total";

/// Most open requests of one buyer for one company. Open is one that waits, one a manager wants changed, and an
/// approved one that was not ordered, each until its `CompanyApproval::expires_at`.
pub const MAX_OPEN_APPROVALS: i64 = 10;
/// Byte cap on the note of the buyer and on the comment of a decision.
pub const MAX_APPROVAL_TEXT_BYTES: usize = 1000;

/// How a request stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Waiting,
    ChangesWanted,
    Approved,
    /// Approved, and an order was made with it that is not cancelled.
    Ordered,
    Rejected,
    /// Taken back by the buyer.
    Withdrawn,
    /// Nobody acted on it in time: no manager, or no buyer after an answer.
    Expired,
}

/// What a manager said.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalVerdict {
    Approved,
    Rejected,
    ChangesWanted,
}

/// What a manager decided about the revision a request is at. `decided_by` is their account, which may have left the
/// company or be deleted since; it is only told to a manager or an accountant of the company, never to the buyer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalDecision {
    pub verdict: ApprovalVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    pub decided_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
}

/// A line of a request, at the price the company had when it was sent. `unit_price` is gross; `net_price` and
/// `net_total` are the net amounts of it and of that times `quantity`, each rounded on its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalLine {
    pub product_id: String,
    pub title: String,
    pub quantity: i64,
    pub unit_price: i64,
    pub net_price: i64,
    pub net_total: i64,
}

/// A request that a manager of the company approves an order over the limit of the buyer. It holds no goods and no
/// price: both are checked again when the buyer orders.
///
/// Amounts are in minor units of `currency` and gross unless named net. `total` and `net_total` include the
/// delivery, which is absent only while the store offers none in the currency. `limit` is that of the buyer when they
/// sent it and may be in another currency.
///
/// `revision` starts at 1 and counts the contents sent: the lines, the amounts, `limit`, `note` and `asked_at` are
/// those of this revision, and so is `decision`, absent while there is none. `created_at` is when the first one was
/// sent. `expires_at` is until when it waits, or until when an approval is good; for an `Expired` one it is past, and
/// a request that is rejected, withdrawn or ordered has none. `order_id` is the order of an `Ordered` one. Every
/// time is RFC 3339.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyApproval {
    pub id: String,
    pub company_id: String,
    /// The buyer.
    pub user_id: String,
    pub state: ApprovalState,
    pub revision: i64,
    pub currency: String,
    pub lines: Vec<ApprovalLine>,
    pub products_total: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<OrderDelivery>,
    pub total: i64,
    pub net_total: i64,
    pub limit: CompanyOrderLimit,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: String,
    pub asked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<ApprovalDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
}

/// Whether an approval counts for a cart. Without a `reason` it does; else that is the first `COMPANY_APPROVAL_*` word
/// that applies, in the order they are declared, or a word of a newer store.
///
/// With `COMPANY_APPROVAL_OTHER_LINES`, `lines` are the positions of the lines, counted from 0 as they were asked, that
/// are not on sale or whose product was approved in another quantity or not at all, and `missing` the approved products
/// that no line asks for. With `COMPANY_APPROVAL_USED`, `order_id` is the caller's order made with it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalFit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
}

/// How many requests of a company wait for a manager now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingApprovals {
    pub count: i64,
}

/// One page of requests. `next_cursor` is opaque and empty on the last page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyApprovalPage {
    pub items: Vec<CompanyApproval>,
    pub next_cursor: String,
}
