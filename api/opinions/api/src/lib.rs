//! `opinionsapi` — the opinions module's pure, transport-free capability contract: the reviews
//! customers write about products they received. The edge glue lives in `opinionsrpc`.
//!
//! No answer carries a user id, an order id or an email of an author.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// Where the author's newest version is while it is not published. On the wire as `"waiting"` or
/// `"rejected"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentState {
    Waiting,
    Rejected,
}

/// One version of a review as its author typed it. `version` grows with every version the author
/// sends; `stars` is 1 to 5; `text` is empty when the author gave stars alone; `sent_at` is RFC 3339
/// in UTC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewVersion {
    pub version: i64,
    pub stars: i64,
    pub text: String,
    pub signature: String,
    pub language: String,
    pub sent_at: String,
}

/// The version an operator has not accepted. `reason` is why it was rejected, absent while it waits.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentVersion {
    pub state: SentState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub content: ReviewVersion,
}

/// The caller's review of one product, as only its author reads it. `published` is the version an
/// operator accepted, which visitors see unless `hidden`; `sent` is a newer one that waits or was
/// rejected. At least one of the two is present. `verified` is the "verified purchase" mark and
/// `reply` the shop's answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MyReview {
    pub product_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<ReviewVersion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<SentVersion>,
    pub hidden: bool,
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

/// The author's side of a review, for a signed-in customer and a guest alike. Each method takes the
/// caller's identity as the leading `Identity`.
#[rpc(prefix = "opinions")]
#[async_trait]
pub trait Author: Send + Sync {
    /// The caller's own review of the product; `Ok(None)`, `null` on the wire, when they have none, an
    /// unknown product included. It is not `Status::NotFound`, which a process that does not know the
    /// method answers.
    #[http(
        verb = "GET",
        path = "/opinions/products/{id}/mine",
        auth = "user",
        success = 200,
        path_args(product_id = "id")
    )]
    #[retry_safe]
    async fn my_review(&self, identity: Identity, product_id: String) -> Result<Option<MyReview>, Error>;
}

#[cfg(test)]
mod tests;
