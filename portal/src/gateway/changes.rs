//! `lorehub.commitChange` and `review.proposeChange`: the files a person changed in the browser, committed to a branch or
//! put on a new one with its merge request, with the person's own token of the repository, which is in the body of this
//! one call alone.

use std::time::Duration;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use serde::Deserialize;
use serde_json::Value;

use super::{Gateway, Method, OpError};
use crate::lore::RepositoryId;

/// Bytes of a request body the gateway takes (`modules/gateway/src/reply.rs`, `MAX_BODY_BYTES`).
const GATEWAY_BODY_BYTES: usize = 1 << 20;

/// How long one change may take: as long as the gateway gives a request. lorehub and review bound their own part below
/// that.
const CHANGE_WITHIN: Duration = Duration::from_secs(30);

/// The reason of a change that was not sent, because its request does not fit through the gateway.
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
    pub(crate) files: Vec<RefusedFile>,
    pub(crate) locks: Vec<LockInWay>,
}

/// The answer of `review.proposeChange` (`reviewapi::ChangeAnswer`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ChangeAnswer {
    /// `opened`, `running` or `refused`.
    pub(crate) state: String,
    pub(crate) merge_request_id: String,
    pub(crate) refusal: Option<ChangeRefusal>,
}

/// Why a change has no merge request (`reviewapi::ChangeRefusal`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ChangeRefusal {
    pub(crate) reason: String,
    pub(crate) text: String,
    /// The id of the new branch is used up.
    pub(crate) lasting: bool,
    pub(crate) files: Vec<RefusedFile>,
    pub(crate) locks: Vec<LockInWay>,
}

/// A file that cannot be changed as asked (`lorehubapi::RefusedFile`, `reviewapi::RefusedFile`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct RefusedFile {
    pub(crate) path: String,
    pub(crate) reason: String,
    /// What is in the way, empty when nothing is.
    pub(crate) at: String,
}

/// A lock of somebody else on a changed file (`lorehubapi::LockInWay`, `reviewapi::RefusedPath`).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct LockInWay {
    pub(crate) path: String,
    /// Empty when accounts did not name the holder.
    pub(crate) owner_handle: String,
}

/// What a change does to one file.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FileAction {
    Add(Vec<u8>),
    Replace(Vec<u8>),
    Delete,
}

/// The change of the file at `path` of a branch.
pub(crate) struct Change<'a> {
    /// The branch's id in hex.
    pub(crate) branch: &'a str,
    /// The head the person saw, in hex.
    pub(crate) head: &'a str,
    pub(crate) message: &'a str,
    pub(crate) path: &'a str,
    pub(crate) action: &'a FileAction,
}

impl Change<'_> {
    fn files(&self) -> Value {
        let (action, content) = match self.action {
            FileAction::Add(content) => ("add", Some(content)),
            FileAction::Replace(content) => ("replace", Some(content)),
            FileAction::Delete => ("delete", None),
        };
        let mut file = serde_json::json!({ "path": self.path, "action": action });
        if let Some(content) = content {
            file["content"] = BASE64_STANDARD.encode(content).into();
        }
        Value::Array(vec![file])
    }
}

/// The new branch a change goes to in place of [`Change::branch`], which it starts from at [`Change::head`], and its
/// merge request.
pub(crate) struct NewBranch<'a> {
    /// Its id in hex, the same one each time the change is sent.
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    /// The id of the branch the request is into, in hex.
    pub(crate) target: &'a str,
    pub(crate) title: &'a str,
    pub(crate) description: &'a str,
}

/// Whether the gateway does not take a request of `body`.
fn too_large(body: &Value) -> bool {
    body.to_string().len() > GATEWAY_BODY_BYTES
}

impl Gateway {
    /// Commits `change` to repository `id` as the user whose access token is `bearer`, with `token`, that user's token
    /// of the repository. Sent once.
    pub(crate) async fn commit_change(
        &self,
        bearer: &str,
        id: &RepositoryId,
        change: &Change<'_>,
        token: &str,
    ) -> Result<CommitAnswer, OpError> {
        let path = format!("lorehub/repositories/{}/changes", id.hex());
        let body = serde_json::json!({
            "branch": change.branch,
            "head": change.head,
            "message": change.message,
            "files": change.files(),
            "token": token,
        });
        if too_large(&body) {
            return Ok(CommitAnswer {
                state: "refused".to_string(),
                refusal: Some(CommitRefusal {
                    reason: REQUEST_TOO_LARGE.to_string(),
                    ..CommitRefusal::default()
                }),
            });
        }
        let response = self
            .request_within(Method::Post, &path, Some(bearer), Some(&body), Some(CHANGE_WITHIN))
            .await?;
        super::decode(&path, response).await
    }

    /// Puts `change` on the new branch `to` and opens its merge request, as [`Gateway::commit_change`]. Sent once; the
    /// same change sent again goes on where this one stopped.
    pub(crate) async fn propose_change(
        &self,
        bearer: &str,
        id: &RepositoryId,
        change: &Change<'_>,
        to: &NewBranch<'_>,
        token: &str,
    ) -> Result<ChangeAnswer, OpError> {
        let path = "review/changes";
        let body = serde_json::json!({
            "change": {
                "repository": id.hex(),
                "branch": to.id,
                "name": to.name,
                "parent": change.branch,
                "start": change.head,
                "target_branch": to.target,
                "title": to.title,
                "description": to.description,
                "message": change.message,
                "files": change.files(),
            },
            "token": token,
        });
        if too_large(&body) {
            return Ok(ChangeAnswer {
                state: "refused".to_string(),
                refusal: Some(ChangeRefusal {
                    reason: REQUEST_TOO_LARGE.to_string(),
                    ..ChangeRefusal::default()
                }),
                ..ChangeAnswer::default()
            });
        }
        let response = self
            .request_within(Method::Post, path, Some(bearer), Some(&body), Some(CHANGE_WITHIN))
            .await?;
        super::decode(path, response).await
    }
}
