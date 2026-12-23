//! `opinionsapi` — the opinions module's pure, transport-free capability contract: the reviews
//! customers write about products they received. The edge glue lives in `opinionsrpc`.
//!
//! No answer carries a user id, an order id or an email of an author.

use async_trait::async_trait;
use opsapi::{Error, Identity};
use rpc_macro::rpc;
use serde::{Deserialize, Serialize};

/// The languages a review can be in; the `language` of a `ReviewDraft` is one of them.
pub const REVIEW_LANGUAGES: [&str; 2] = ["pl", "en"];

/// Longest text of a review, in characters and in bytes of UTF-8.
pub const MAX_REVIEW_TEXT_CHARS: usize = 2000;
pub const MAX_REVIEW_TEXT_BYTES: usize = 4 * MAX_REVIEW_TEXT_CHARS;

pub const MAX_REVIEW_SIGNATURE_BYTES: usize = 256;

/// How many versions one user may send in one UTC day, over all products.
pub const MAX_REVIEW_CHANGES_PER_DAY: i32 = 10;

/// What the author sends. `stars` is 1 to 5 and `language` one of `REVIEW_LANGUAGES`. `text` is plain
/// text and may be empty; it may hold line breaks and tabs. `signature` is the name shown with the
/// review, one line and never empty. Both are trimmed and hold no other control character, no invisible
/// or direction-changing one but the U+200D that joins emoji, and no link, web or email address.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDraft {
    pub stars: i64,
    pub text: String,
    pub signature: String,
    pub language: String,
}

/// Where the author's newest version is while it is not published. On the wire as `"waiting"` or
/// `"rejected"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentState {
    Waiting,
    Rejected,
}

/// One version of a review as its author sent it. `version` grows with every version the author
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

    /// Writes the caller's review of the product, or a new version of it, and answers the version as
    /// saved. It waits for an operator; it replaces the one that waited or was rejected, and a
    /// published one stays public meanwhile.
    ///
    /// A `review` that breaks the rules on `ReviewDraft` is `Status::Invalid`. A product the caller did
    /// not receive, one that was refunded and an unknown one are the same `Status::Forbidden`. More than
    /// `MAX_REVIEW_CHANGES_PER_DAY` is `Status::Conflict`. When the purchase could not be checked the
    /// answer is `Status::Unavailable` and nothing was saved. NOT `#[retry_safe]`: a replay would count
    /// as another change of the day.
    #[http(
        verb = "PUT",
        path = "/opinions/products/{id}/mine",
        auth = "user",
        success = 200,
        path_args(product_id = "id")
    )]
    async fn save_review(
        &self,
        identity: Identity,
        product_id: String,
        review: ReviewDraft,
    ) -> Result<SentVersion, Error>;

    /// Deletes the caller's review of the product with every version and the shop's reply; `Ok` also
    /// when there is none. The changes of the day are not given back.
    #[http(
        verb = "DELETE",
        path = "/opinions/products/{id}/mine",
        auth = "user",
        success = 204,
        path_args(product_id = "id")
    )]
    #[retry_safe]
    async fn delete_review(&self, identity: Identity, product_id: String) -> Result<(), Error>;
}

#[cfg(test)]
mod tests;
