//! The alerts: a mail a user asked for, to be sent once when a product can be bought again or gets cheaper.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// How many open alerts one user holds.
pub const MAX_ALERTS: usize = 50;

/// What a user waits for: `Stock` that the product can be bought again, `Price` that it costs less.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Stock,
    Price,
}

/// An open alert of the caller. `product_id` is one variant, not its family. `target`, `price` and
/// `currency` belong to a price alert: `price` is what the store asked when the alert was made, in minor units
/// of `currency` (ISO 4217), and `target`, when the user named one, the most they want to pay, in the same
/// units. `asked_at` is RFC 3339 in UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub id: String,
    pub product_id: String,
    pub kind: AlertKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
    pub asked_at: String,
}

/// The caller's open alerts, the newest first, at most `MAX_ALERTS`. `can_ask` is false in a shop that takes
/// no alerts, where `Alerts::ask_alert` refuses every one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyAlerts {
    pub items: Vec<Alert>,
    pub can_ask: bool,
}

/// A user's own alerts, for a signed-in customer and a guest alike. An alert ends with its mail, when it is
/// stopped and after a set time, and a price alert also when the store changes the currency of the product.
///
/// Whether the user has a verified address to mail to is not checked: one verified later is enough. A page reads
/// it from `accountsapi::CustomerProfile`.
#[rpc(prefix = "wishes")]
#[async_trait]
pub trait Alerts: Send + Sync {
    /// The caller's open alerts.
    #[http(verb = "GET", path = "/wishes/alerts", auth = "user", success = 200)]
    #[retry_safe]
    async fn my_alerts(&self, identity: Identity) -> Result<MyAlerts, Error>;

    /// Opens an alert. A user has one open alert of a kind per product: asking for the same again answers the
    /// one that is open, with its first price, and a price alert with another `target` takes its place under a
    /// new id. One asked for after its mail is a new alert.
    ///
    /// `target` is for a price alert alone, at least 1 and below the price now; without one any price below
    /// the one now counts. A `target` that breaks this and a missing `kind` are `Status::Invalid`.
    /// `Status::Conflict` is a stock
    /// alert for a product that can be bought now, a user with `MAX_ALERTS` open ones, and a shop that takes
    /// none. An unknown or malformed product is `Status::NotFound`, a deleted account `Status::Forbidden`. When
    /// the store does not answer it is `Status::Unavailable`: nothing was changed and the call may be repeated.
    #[http(verb = "POST", path = "/wishes/alerts", auth = "user", success = 200)]
    #[retry_safe]
    async fn ask_alert(
        &self,
        identity: Identity,
        product_id: String,
        kind: Option<AlertKind>,
        target: Option<i64>,
    ) -> Result<Alert, Error>;

    /// Stops one alert of the caller; `Ok` also when they have none open under this id.
    #[http(
        verb = "DELETE",
        path = "/wishes/alerts/{id}",
        auth = "user",
        success = 204,
        path_args(alert_id = "id")
    )]
    #[retry_safe]
    async fn stop_alert(&self, identity: Identity, alert_id: String) -> Result<(), Error>;

    /// Stops every open alert of the user whose alert mail carried `token`; whoever holds the mail may call it.
    /// The token keeps working after its alert ended and after this call. One that is wrong, too old or of a
    /// deleted user is `Status::NotFound`, always the same. No answer tells whose alerts they are.
    #[http(verb = "POST", path = "/wishes/alerts/stop", auth = "none", success = 204)]
    #[retry_safe]
    async fn stop_alerts_by_link(&self, token: String) -> Result<(), Error>;
}
