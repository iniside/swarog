//! `storeevents` — the published event vocabulary of the store domain, emitted in the
//! transaction that changes the order.
//!
//! **Store events carry no address**: the delivery address is `shipping`'s.
//!
//! Evolve additively: a new field needs `#[serde(default)]` or must be `Option`; anything
//! else, a new enum variant included, is a new version.

use std::sync::LazyLock;

use bus::{define, EventType, HistoryPolicy};
use serde::{Deserialize, Serialize};

/// An extra sold with every piece of a line, such as an engraving. `unit_price`, in minor units, is for one
/// piece and is 0 when it was free. `erp_ref` is the reference of the ERP product it is sold as. `has_text` says
/// that the customer wrote a text for it; the event never tells the text, which a consumer reads from the order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineExtra {
    pub key: String,
    pub unit_price: i64,
    #[serde(default)]
    pub erp_ref: Option<String>,
    pub has_text: bool,
}

/// One order line. `kind` is the product's fulfillment kind (`"physical"` today; a
/// consumer skips kinds it does not handle). `unit_price` is in minor units and never counts the
/// `extras`, which are left out when the line has none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub index: u32,
    pub product_id: String,
    pub kind: String,
    pub source: String,
    pub external_ref: String,
    pub quantity: i64,
    pub unit_price: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<LineExtra>,
}

/// The delivery a paid order was placed with. `title` is the method's Polish name; `price`, in minor
/// units, is what the order paid for it, 0 when it was free. `erp_ref` is the reference of the ERP
/// product it is sold as.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivery {
    pub key: String,
    pub title: String,
    pub price: i64,
    #[serde(default)]
    pub erp_ref: Option<String>,
}

/// An order was paid (a verified provider event or `status()` answer). Every line is priced
/// in `currency`; `total`, in minor units of `currency`, is the sum of the lines and of their
/// extras plus the price of `delivery`, which is `null` when the order has none.
///
/// `company_id` names the company the order was made for and is left out for a private order. The event never
/// tells the company's name or number: a consumer that needs them reads the order, and must not take an order
/// with a `company_id` for a private one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPaid {
    pub order_id: String,
    pub user_id: String,
    pub currency: String,
    pub total: i64,
    pub lines: Vec<Line>,
    #[serde(default)]
    pub delivery: Option<Delivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_id: Option<String>,
}

/// Why a paid order was reversed. On the wire as `"refund"` or `"chargeback"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefundReason {
    Refund,
    Chargeback,
}

/// A paid order was refunded or charged back; every line is priced in the paid order's
/// currency. At most one event per `(order_id, reason)`: a refund and a later chargeback of
/// one order are two events, so a consumer keys on both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderRefunded {
    pub order_id: String,
    pub reason: RefundReason,
    pub lines: Vec<Line>,
}

/// How a partial refund ended. On the wire as `"made"` or `"failed"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartialRefundOutcome {
    Made,
    Failed,
}

/// Pieces of one order line given back by a partial refund; `index` is the [`Line`]'s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefundedPieces {
    pub index: u32,
    pub quantity: i64,
}

/// The part of the amounts of a partial refund that is given back to the gift card of the order and not by the payment
/// provider, in minor units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardShare {
    pub lines_amount: i64,
    pub delivery_amount: i64,
    /// As that of the refund: the part of this `lines_amount` for extras.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extras_amount: Option<i64>,
}

/// A partial refund was made or has failed: one event each time it becomes one of the two, in that order. The
/// last one tells where it stands, and none is surely the last: one refund can be `made` and then `failed`, or
/// `failed` and then `made`. When the provider turns out to hold a failed refund, the store takes it back without
/// an event and waits for an operator; `made` follows only once the provider confirms it. The order's state does
/// not change and no `store.order_refunded` comes of it. `key` is the one it was asked for with. Amounts are minor units of `currency`; `lines` is empty
/// for an amount asked for without pieces. With `failed`, `card_share` stays given back and only the rest of the amounts has
/// failed; it is absent without a gift card and from an older store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartialRefundSettled {
    pub refund_id: String,
    pub key: String,
    pub order_id: String,
    pub user_id: String,
    pub outcome: PartialRefundOutcome,
    pub currency: String,
    pub lines_amount: i64,
    pub delivery_amount: i64,
    pub lines: Vec<RefundedPieces>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_share: Option<CardShare>,
    /// The part of `lines_amount` that is for extras of the lines, such as an engraving, and not for the goods; absent when
    /// there is none and from an older store.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extras_amount: Option<i64>,
}

/// A paid order was marked `out_of_stock`: the shop cannot send all of it now. One event per order, when it is
/// first marked; a chargeback or a refund of the whole order may already stand when it is read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderShortOfStock {
    pub order_id: String,
    pub user_id: String,
}

/// What a request for approval came to. On the wire in snake case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanyApprovalState {
    /// Sent, or sent again as a new revision.
    Waiting,
    Approved,
    Rejected,
    ChangesWanted,
}

/// A buyer's request that a manager approves a company's order began to wait, or was decided: one event per revision
/// for each. Nothing tells of one that was withdrawn, ordered or ran out, so a consumer that acts later says how the
/// request stood and not how it stands. `user_id` is the buyer; what the request holds and who decided is not told.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanyApprovalChanged {
    pub approval_id: String,
    pub company_id: String,
    pub user_id: String,
    pub revision: i64,
    pub state: CompanyApprovalState,
}

pub static ORDER_PAID: LazyLock<EventType<OrderPaid>> =
    LazyLock::new(|| define("store.order_paid", 1, HistoryPolicy::MinRetention { days: 30 }));

pub static ORDER_REFUNDED: LazyLock<EventType<OrderRefunded>> =
    LazyLock::new(|| define("store.order_refunded", 1, HistoryPolicy::MinRetention { days: 30 }));

pub static PARTIAL_REFUND_SETTLED: LazyLock<EventType<PartialRefundSettled>> = LazyLock::new(|| {
    define(
        "store.partial_refund_settled",
        1,
        HistoryPolicy::MinRetention { days: 30 },
    )
});

pub static ORDER_SHORT_OF_STOCK: LazyLock<EventType<OrderShortOfStock>> = LazyLock::new(|| {
    define(
        "store.order_short_of_stock",
        1,
        HistoryPolicy::MinRetention { days: 30 },
    )
});

pub static COMPANY_APPROVAL_CHANGED: LazyLock<EventType<CompanyApprovalChanged>> = LazyLock::new(|| {
    define(
        "store.company_approval_changed",
        1,
        HistoryPolicy::MinRetention { days: 30 },
    )
});

fn sample_lines() -> Vec<Line> {
    vec![Line {
        index: 0,
        product_id: "product-1".to_string(),
        kind: "physical".to_string(),
        source: "erp".to_string(),
        external_ref: "SKU-1".to_string(),
        quantity: 2,
        unit_price: 4_999,
        extras: Vec::new(),
    }]
}

fn sample_with_extras() -> serde_json::Value {
    let mut lines = sample_lines();
    lines[0].extras = vec![
        LineExtra {
            key: "engraving".to_string(),
            unit_price: 2_500,
            erp_ref: Some("ENGRAVING".to_string()),
            has_text: true,
        },
        LineExtra {
            key: "wrap".to_string(),
            unit_price: 0,
            erp_ref: None,
            has_text: false,
        },
    ];
    serde_json::to_value(OrderPaid {
        order_id: "order-1".to_string(),
        user_id: "user-1".to_string(),
        currency: "PLN".to_string(),
        total: 14_998,
        lines,
        delivery: None,
        company_id: None,
    })
    .expect("OrderPaid serializes to json")
}

fn sample_paid(delivery: Option<Delivery>, company_id: Option<&str>) -> serde_json::Value {
    let total = 9_998 + delivery.as_ref().map_or(0, |d| d.price);
    serde_json::to_value(OrderPaid {
        order_id: "order-1".to_string(),
        user_id: "user-1".to_string(),
        currency: "PLN".to_string(),
        total,
        lines: sample_lines(),
        delivery,
        company_id: company_id.map(str::to_string),
    })
    .expect("OrderPaid serializes to json")
}

fn sample_delivery(erp_ref: Option<String>) -> Delivery {
    Delivery {
        key: "courier".to_string(),
        title: "Kurier".to_string(),
        price: 1_900,
        erp_ref,
    }
}

fn sample_part(
    outcome: PartialRefundOutcome,
    card_share: Option<CardShare>,
    extras_amount: Option<i64>,
) -> serde_json::Value {
    serde_json::to_value(PartialRefundSettled {
        refund_id: "refund-1".to_string(),
        key: "key-1".to_string(),
        order_id: "order-1".to_string(),
        user_id: "user-1".to_string(),
        outcome,
        currency: "PLN".to_string(),
        lines_amount: 4_999,
        delivery_amount: 1_900,
        lines: vec![RefundedPieces { index: 0, quantity: 1 }],
        card_share,
        extras_amount,
    })
    .expect("PartialRefundSettled serializes to json")
}

#[doc(hidden)]
pub fn golden_samples() -> Vec<(&'static str, u32, serde_json::Value)> {
    vec![
        (
            "store.order_paid",
            1,
            sample_paid(Some(sample_delivery(Some("DELIVERY".to_string()))), None),
        ),
        ("store.order_paid", 1, sample_paid(Some(sample_delivery(None)), None)),
        ("store.order_paid", 1, sample_paid(None, None)),
        ("store.order_paid", 1, sample_paid(None, Some("company-1"))),
        ("store.order_paid", 1, sample_with_extras()),
        (
            "store.order_refunded",
            1,
            serde_json::to_value(OrderRefunded {
                order_id: "order-1".to_string(),
                reason: RefundReason::Chargeback,
                lines: sample_lines(),
            })
            .expect("OrderRefunded serializes to json"),
        ),
        (
            "store.partial_refund_settled",
            1,
            sample_part(PartialRefundOutcome::Made, None, None),
        ),
        (
            "store.partial_refund_settled",
            1,
            sample_part(
                PartialRefundOutcome::Failed,
                Some(CardShare {
                    lines_amount: 999,
                    delivery_amount: 0,
                    extras_amount: None,
                }),
                None,
            ),
        ),
        (
            "store.partial_refund_settled",
            1,
            sample_part(
                PartialRefundOutcome::Failed,
                Some(CardShare {
                    lines_amount: 2_999,
                    delivery_amount: 0,
                    extras_amount: Some(500),
                }),
                Some(2_500),
            ),
        ),
        (
            "store.order_short_of_stock",
            1,
            serde_json::to_value(OrderShortOfStock {
                order_id: "order-1".to_string(),
                user_id: "user-1".to_string(),
            })
            .expect("OrderShortOfStock serializes to json"),
        ),
        (
            "store.company_approval_changed",
            1,
            serde_json::to_value(CompanyApprovalChanged {
                approval_id: "approval-1".to_string(),
                company_id: "company-1".to_string(),
                user_id: "user-1".to_string(),
                revision: 2,
                state: CompanyApprovalState::Waiting,
            })
            .expect("CompanyApprovalChanged serializes to json"),
        ),
    ]
}

#[cfg(test)]
mod tests;
