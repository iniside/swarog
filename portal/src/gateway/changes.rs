//! `lorehub.commitChange`: the files a person changed in the browser, committed with the person's own token of the
//! repository, which is in the body of this one call alone.

use std::time::Duration;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde::Deserialize;

use super::{Gateway, Method, OpError};
use crate::lore::RepositoryId;

/// Bytes of a request body the gateway takes (`modules/gateway/src/reply.rs`, `MAX_BODY_BYTES`).
const GATEWAY_BODY_BYTES: usize = 1 << 20;

/// How long one commit may take: as long as the gateway gives a request. lorehub bounds its own part below that.
const COMMIT_WITHIN: Duration = Duration::from_secs(30);

/// [`CommitRefusal::reason`] of a change that was not sent, because its request does not fit through the gateway.
pub(crate) const REQUEST_TOO_LARGE: &str = "request_too_large";

/// The answer of `lorehub.commitChange` (`lorehubapi::CommitAnswer`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct CommitAnswer {
    /// `committed`, `refused` or `unknown`.
    pub(crate) state: String,
    pub(crate) refusal: Option<CommitRefusal>,
}

/// Why a change was not committed (`lorehubapi::CommitRefusal`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct CommitRefusal {
    pub(crate) reason: String,
    pub(crate) locks: Vec<LockInWay>,
}

/// A lock of somebody else on a changed file (`lorehubapi::LockInWay`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct LockInWay {
    pub(crate) path: String,
    /// Empty when accounts did not name the holder.
    pub(crate) owner_handle: String,
}

/// New content for the file at `path` of a branch.
pub(crate) struct Replace<'a> {
    /// The branch's id in hex.
    pub(crate) branch: &'a str,
    /// The head the person saw, in hex.
    pub(crate) head: &'a str,
    pub(crate) message: &'a str,
    pub(crate) path: &'a str,
    pub(crate) content: &'a [u8],
}

impl Gateway {
    /// Commits `change` to repository `id` as the user whose access token is `bearer`, with `token`, that user's token
    /// of the repository. Sent once.
    pub(crate) async fn commit_replace(
        &self,
        bearer: &str,
        id: &RepositoryId,
        change: &Replace<'_>,
        token: &str,
    ) -> Result<CommitAnswer, OpError> {
        let path = format!("lorehub/repositories/{}/changes", id.hex());
        let body = serde_json::json!({
            "branch": change.branch,
            "head": change.head,
            "message": change.message,
            "files": [{
                "path": change.path,
                "action": "replace",
                "content": BASE64_STANDARD.encode(change.content),
            }],
            "token": token,
        });
        if body.to_string().len() > GATEWAY_BODY_BYTES {
            return Ok(CommitAnswer {
                state: "refused".to_string(),
                refusal: Some(CommitRefusal {
                    reason: REQUEST_TOO_LARGE.to_string(),
                    ..CommitRefusal::default()
                }),
            });
        }
        let response = self
            .request_within(Method::Post, &path, Some(bearer), Some(&body), Some(COMMIT_WITHIN))
            .await?;
        super::decode(&path, response).await
    }
}
