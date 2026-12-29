//! `loyaltyapi` — the loyalty module's pure, transport-free capability contract: the points a person has for what they
//! bought in the shop. The edge glue lives in `loyaltyrpc`.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Byte cap on the opaque paging cursor; a longer one is `Status::Invalid`.
pub const MAX_CURSOR_BYTES: usize = 256;
/// Upper bound on the `limit` of a paged read; a larger value is clamped to this.
pub const MAX_PAGE_LIMIT: i64 = 100;
/// The page size of a paged read when `limit == 0`.
pub const DEFAULT_PAGE_LIMIT: i64 = 50;

/// A name in both languages of the shop.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LevelName {
    pub pl: String,
    pub en: String,
}

/// A level: who earned `from_points` in the last 12 months has it, and an order then brings `points_per_100_zl` points
/// for every 100 zł.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Level {
    pub name: LevelName,
    pub from_points: i64,
    pub points_per_100_zl: i64,
}

/// Points that cannot be used yet, of all orders with the same day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingPoints {
    pub points: i64,
    /// The first day they can be used, `YYYY-MM-DD` in UTC; `None` for the orders that are not delivered yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usable_from: Option<String>,
}

/// How a person stands now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    /// The points that can be used now, without the waiting ones. Below zero when points were taken back after they
    /// were used.
    pub balance: i64,
    /// One entry per day, the nearest first and the one without a day last; empty when nothing waits.
    pub waiting: Vec<WaitingPoints>,
    /// For an order delivered from now on: its points can be used once the day of the delivery and this many days after
    /// it have ended in UTC, so from the day after the last of them; 0 means at once.
    pub days_after_delivery: i64,
    /// Every level, rising, the first from 0 points. Never empty.
    pub levels: Vec<Level>,
    /// The place of the person's level in `levels`, counted from 0.
    pub level: i64,
    /// The points earned in the last 12 months, the waiting ones included. They decide the level.
    pub year_points: i64,
    /// How many points are missing to the next level; `None` on the highest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_next_level: Option<i64>,
}

/// The answer of `Points::my_points`. `standing` is `null` while the operator has the points switched off, and the shop
/// then says nothing about points; a person without any has a standing with zeros.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyPoints {
    pub standing: Option<Standing>,
}

/// Why points came or went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MovementKind {
    /// For a paid order.
    Earned,
    /// For money of an order that was given back.
    TakenBack,
    /// A refund did not happen after all.
    GivenBack,
    /// By the operator.
    Correction,
    Spent,
    /// What was bought with the points was not made.
    SpendingReturned,
    /// A kind this process does not know.
    #[serde(other)]
    Other,
}

/// One line of the history. It is never changed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Movement {
    pub id: String,
    /// RFC 3339 in UTC.
    pub at: String,
    pub kind: MovementKind,
    /// Below zero when points went.
    pub points: i64,
    /// The order of the shop it belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_id: Option<String>,
}

/// One page of the history. `next_cursor` is opaque and empty on the last page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub items: Vec<Movement>,
    pub next_cursor: String,
}

/// What one paid order brings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderPoints {
    /// What it brings now, after what was taken back. Never below zero.
    pub points: i64,
    /// What was taken back for money that was given back.
    pub taken_back: i64,
    pub usable: bool,
    /// The first day the points can be used, `YYYY-MM-DD` in UTC; `None` until the order is delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usable_from: Option<String>,
    /// The days of [`Standing::days_after_delivery`], for an order delivered from now on.
    pub days_after_delivery: i64,
}

/// The answer of `Points::order_points`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderAnswer {
    pub points: Option<OrderPoints>,
}

/// The points of the caller, a guest included.
///
/// An error is no answer and never means "no points" or "switched off"; a page then leaves the points out. No call
/// answers `Status::NotFound`: that is a process that does not know the call yet.
#[rpc(prefix = "loyalty")]
#[async_trait]
pub trait Points: Send + Sync {
    /// How the caller stands, or that points are switched off.
    #[http(verb = "GET", path = "/loyalty/mine", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_points(&self, identity: Identity) -> Result<MyPoints, Error>;

    /// What came and went, one page, newest first; empty while points are switched off. A read starts at an empty
    /// `cursor`; `limit == 0` means `DEFAULT_PAGE_LIMIT` and one above `MAX_PAGE_LIMIT` is clamped to it. A negative
    /// `limit` and a cursor that no page gave are `Status::Invalid`.
    #[http(verb = "POST", path = "/loyalty/mine/history", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_history(&self, identity: Identity, cursor: String, limit: i64) -> Result<HistoryPage, Error>;

    /// What one order of the caller brings. `points` is `null` while points are switched off, until the payment is
    /// heard of, for an order that earns nothing by the rules, and for an unknown order or one of somebody else.
    #[http(
        verb = "GET",
        path = "/loyalty/orders/{id}",
        auth = "user",
        success = 200,
        path_args(order_id = "id")
    )]
    #[retry_safe]
    async fn order_points(&self, identity: Identity, order_id: String) -> Result<OrderAnswer, Error>;
}

#[cfg(test)]
mod tests;
