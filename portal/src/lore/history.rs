//! A repository's history as loreserver tells it: one revision (`RevisionInfo`), what a revision
//! changed (`RevisionDiff`), a page of a branch's first-parent history (the legacy
//! `BranchRevisionList`, at most [`HISTORY_PAGE`] revisions a call), how far a branch has moved
//! from the default branch since it forked. Every call is bounded and mapped like the rest of the
//! client (D5b, D6).

use lore_wire::lore::model::v1::{Address, Branch};
use lore_wire::lore::thin_client::v1::content_diff_response::Payload as ContentPayload;
use lore_wire::lore::thin_client::v1::revision_diff_response::Payload;
use lore_wire::lore::thin_client::v1::thin_client_service_client::ThinClientServiceClient;
use lore_wire::lore::thin_client::v1::{
    revision_diff_request, revision_info_request, Action, ContentDiffHeader, ContentDiffRequest, DiffChange,
    DiffConflict, Revision, RevisionDiffRequest, RevisionInfoRequest,
};
use lore_wire::urc::model::{BranchRevisionListRequest, Revision as ListedRevision};
use lore_wire::urc::rpc_legacy::revision_service_client::RevisionServiceClient;
use tonic::codegen::Bytes;

use super::linked::{Kind, Link, Partitions};
use super::{Lore, LoreError, RepositoryId};
use crate::browse_pages::COUNT_BUDGET;

/// The most revisions one `BranchRevisionList` answers: loreserver's own cap (`REVISIONS_LIMIT`).
pub(crate) const HISTORY_PAGE: u32 = 100;
/// The most changes and conflicts the portal keeps of one diff; `RevisionDiff` is not paged, so
/// the portal stops reading there and marks the diff cut.
pub(crate) const DIFF_CAP: usize = 1000;

/// A revision named by its signature.
#[derive(Clone, Debug)]
pub(crate) enum RevisionRef {
    Signature(Bytes),
}

/// What `RevisionDiff` answered: at most [`DIFF_CAP`] changes, conflicts (3-way only) and link
/// changes together, `cut` when the server had more, and how many conflicts it hid.
#[derive(Clone, Debug, Default)]
pub(crate) struct Diff {
    pub(crate) changes: Vec<DiffChange>,
    pub(crate) conflicts: Vec<DiffConflict>,
    pub(crate) links: Vec<LinkChange>,
    pub(crate) cut: bool,
    /// The conflicts dropped because a half lies in linked content ([`Partitions::hides`]): never
    /// shown, never counted against the cap, but a merge with one does not merge cleanly.
    pub(crate) hidden_conflicts: usize,
    /// The paths of this repository the diff changes that no kept entry names: the path a link
    /// mount moved from and the own halves of the hidden conflicts ([`Partitions::own_paths`]).
    pub(crate) other_paths: Vec<String>,
    /// The common ancestor the header names (`signature_base`): both revisions moved since it, and the entries are
    /// then `to`'s changes of the files both could have changed, not all of them. None in a two-way diff.
    pub(crate) base: Option<Bytes>,
}

/// The two reads of merging a source into a target: `diff`, from the target's head to the source's, says whether it
/// merges ([`Diff::conflicts`]); `changes` holds what the merge changes, the source's own side, or why that could not
/// be read.
pub(crate) struct MergeDiff {
    pub(crate) diff: Diff,
    pub(crate) changes: Result<Diff, LoreError>,
}

impl Diff {
    fn len(&self) -> usize {
        self.changes.len() + self.conflicts.len() + self.links.len()
    }
}

/// A link mount the diff added, removed, moved or re-pinned: shown as the link, never read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LinkChange {
    pub(crate) link: Link,
    /// What happened at the mount; a re-pin is `Keep` (loreserver's `link_pin_change_to_diff_change`).
    pub(crate) action: Action,
}

/// Which history `BranchRevisionList` walks: from `source` (a revision signature; the tip of
/// `branch` when unset) back along first parents to `target` (a signature; the branch's fork point
/// when unset), at most `limit` revisions, clamped to [`HISTORY_PAGE`].
#[derive(Clone, Debug, Default)]
pub(crate) struct HistoryQuery {
    pub(crate) branch: Option<Bytes>,
    pub(crate) source: Option<Bytes>,
    pub(crate) target: Option<Bytes>,
    pub(crate) limit: u32,
}

/// One page of history, newest first; `more` when the walk stopped at its limit.
#[derive(Clone, Debug, Default)]
pub(crate) struct History {
    pub(crate) revisions: Vec<ListedRevision>,
    pub(crate) more: bool,
}

/// A count of revisions read from one page: exact, or at least `revisions` when the page had more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Count {
    pub(crate) revisions: usize,
    pub(crate) more: bool,
}

impl Count {
    fn of(history: &History) -> Count {
        Count {
            revisions: history.revisions.len(),
            more: history.more,
        }
    }

    /// The count as a page shows it: `"3"`, or `"100+"` when the page had more.
    pub(crate) fn label(&self) -> String {
        if self.more {
            format!("{}+", self.revisions)
        } else {
            self.revisions.to_string()
        }
    }
}

/// How far a branch forked from the default branch has moved from it: its own revisions since the
/// fork (`ahead`) and the default branch's since the fork (`behind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Divergence {
    pub(crate) ahead: Count,
    pub(crate) behind: Count,
}

impl Lore {
    /// The revision `at` names; an answer with no revision is a failure, not a not found: loreserver answers a
    /// revision it does not have with `NOT_FOUND`.
    pub(crate) async fn revision(
        &self,
        repository: &RepositoryId,
        token: &str,
        at: RevisionRef,
    ) -> Result<Revision, LoreError> {
        let query = match at {
            RevisionRef::Signature(signature) => revision_info_request::Query::Signature(signature),
        };
        let request = self.request(RevisionInfoRequest { query: Some(query) }, Some(repository), token)?;
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        let answer = self
            .bounded(async move { Ok(client.revision_info(request).await?.into_inner()) })
            .await?;
        answer.revision.ok_or_else(|| {
            tracing::warn!(
                "loreserver answered RevisionInfo for repository {} with no revision",
                repository.hex()
            );
            LoreError::Failed {
                code: tonic::Code::Internal,
                message: "RevisionInfo answered with no revision".to_string(),
            }
        })
    }

    /// What changed from `from` to `to`, read up to [`DIFF_CAP`] entries. A LINK-typed change (a
    /// mount added, removed, moved or re-pinned) is kept as a [`LinkChange`] naming the linked
    /// repository and counts against the cap, once per path; any other change of a linked repository,
    /// a link under a mount already seen (a nested link) and a conflict with either half hidden are
    /// dropped before they count ([`Partitions::admit`]): the portal shows no content of a linked
    /// repository, and half a conflict is not one. A dropped conflict is still counted in
    /// [`Diff::hidden_conflicts`] and its own paths in [`Diff::other_paths`].
    pub(crate) async fn diff(
        &self,
        repository: &RepositoryId,
        token: &str,
        from: RevisionRef,
        to: RevisionRef,
    ) -> Result<Diff, LoreError> {
        let message = RevisionDiffRequest {
            autoresolve: false,
            query_from: Some(match from {
                RevisionRef::Signature(signature) => revision_diff_request::QueryFrom::SignatureFrom(signature),
            }),
            query_to: Some(match to {
                RevisionRef::Signature(signature) => revision_diff_request::QueryTo::SignatureTo(signature),
            }),
        };
        let request = self.request(message, Some(repository), token)?;
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        self.bounded(async move {
            let mut stream = client.revision_diff(request).await?.into_inner();
            let mut diff = Diff::default();
            let mut partitions = Partitions::default();
            while let Some(answer) = stream.message().await? {
                let full = diff.len() >= DIFF_CAP;
                let kind = match &answer.payload {
                    Some(Payload::Change(change)) => {
                        let deleted = change.action() == Action::Delete;
                        match partitions.admit(&change.path, change.node_type, change.link_repository_index, deleted) {
                            // A re-pinned link arrives as its pin change and as the walk's Modify;
                            // it is one change and counts once against the cap.
                            Kind::Link if diff.links.iter().any(|seen| seen.link.path == change.path) => Kind::Hidden,
                            kind => kind,
                        }
                    }
                    Some(Payload::Conflict(conflict)) if partitions.hides(conflict) => Kind::Hidden,
                    _ => Kind::Own,
                };
                match answer.payload {
                    None => {}
                    Some(Payload::Header(header)) => diff.base = header.signature_base,
                    Some(Payload::Partition(announcement)) => partitions.announce(&announcement),
                    Some(Payload::Conflict(conflict)) if kind == Kind::Hidden => {
                        diff.hidden_conflicts += 1;
                        diff.other_paths.extend(partitions.own_paths(&conflict));
                    }
                    Some(Payload::Change(_)) if kind == Kind::Hidden => {}
                    Some(Payload::Change(_) | Payload::Conflict(_)) if full => {
                        // Dropping the stream cancels the call: the rest is never read.
                        diff.cut = true;
                        break;
                    }
                    Some(Payload::Change(change)) if kind == Kind::Link => {
                        let action = change.action();
                        if !change.path_from.is_empty() {
                            diff.other_paths.push(change.path_from);
                        }
                        let link = partitions.link(change.path, change.link_repository_index, change.tracking);
                        diff.links.push(LinkChange { link, action });
                    }
                    Some(Payload::Change(change)) => diff.changes.push(change),
                    Some(Payload::Conflict(conflict)) => diff.conflicts.push(conflict),
                }
            }
            Ok(diff)
        })
        .await
    }

    /// The newest revision both the target head `target` and the source head `source` hold, the one a merge of the two
    /// starts from; none when they have no common history. It is what the header of their `RevisionDiff` names, and
    /// nothing past the header is read.
    pub(crate) async fn merge_base(
        &self,
        repository: &RepositoryId,
        token: &str,
        target: Bytes,
        source: Bytes,
    ) -> Result<Option<Bytes>, LoreError> {
        if target == source {
            return Ok(Some(source));
        }
        let message = RevisionDiffRequest {
            autoresolve: false,
            query_from: Some(revision_diff_request::QueryFrom::SignatureFrom(target.clone())),
            query_to: Some(revision_diff_request::QueryTo::SignatureTo(source.clone())),
        };
        let request = self.request(message, Some(repository), token)?;
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        let read = self
            .bounded(async move {
                let mut stream = client.revision_diff(request).await?.into_inner();
                match stream.message().await?.and_then(|answer| answer.payload) {
                    Some(Payload::Header(header)) => Ok(header),
                    _ => Err(tonic::Status::data_loss(
                        "loreserver RevisionDiff: the stream did not start with its header",
                    )),
                }
            })
            .await;
        let header = match read {
            // How loreserver answers two revisions with no common ancestor.
            Err(LoreError::Failed {
                code: tonic::Code::FailedPrecondition,
                ..
            }) => return Ok(None),
            read => read?,
        };
        if header.signature_base.is_some() {
            return Ok(header.signature_base);
        }
        // No base is named when one of the two is in the other's history; a revision is numbered above its parents.
        let source_is_older = match (&header.identifier_from, &header.identifier_to) {
            (Some(target), Some(source)) => source.number < target.number,
            _ => false,
        };
        Ok(Some(if source_is_older { source } else { target }))
    }

    /// The [`MergeDiff`] of the source head `source` into the target head `target`. A diff with a common ancestor
    /// (both sides moved) answers the target's own changes and the conflicts only, so what the merge changes is then
    /// read a second time, from that ancestor. Without one the first diff is used and nothing more is read, a source
    /// the target already holds included. The second read only narrows a list of locks, so it has [`COUNT_BUDGET`]: one
    /// that runs late, or is answered with an ancestor of its own (not the two-way diff asked for), failed.
    pub(crate) async fn merge_diff(
        &self,
        repository: &RepositoryId,
        token: &str,
        target: Bytes,
        source: Bytes,
    ) -> Result<MergeDiff, LoreError> {
        let from = RevisionRef::Signature(target);
        let diff = self
            .diff(repository, token, from, RevisionRef::Signature(source.clone()))
            .await?;
        let changes = match &diff.base {
            Some(base) => {
                let base = RevisionRef::Signature(base.clone());
                let read = self.diff(repository, token, base, RevisionRef::Signature(source));
                let own = tokio::time::timeout(COUNT_BUDGET, read).await;
                match own.unwrap_or(Err(LoreError::Timeout)) {
                    Ok(own) if own.base.is_some() => Err(LoreError::Failed {
                        code: tonic::Code::Internal,
                        message: "RevisionDiff from the common ancestor was answered with another one".to_string(),
                    }),
                    own => own,
                }
            }
            None => Ok(diff.clone()),
        };
        Ok(MergeDiff { diff, changes })
    }

    /// One page of the history `query` names.
    pub(crate) async fn history(
        &self,
        repository: &RepositoryId,
        token: &str,
        query: HistoryQuery,
    ) -> Result<History, LoreError> {
        let message = BranchRevisionListRequest {
            branch: query.branch,
            limit: Some(query.limit.clamp(1, HISTORY_PAGE)),
            source: query.source,
            target: query.target,
        };
        let request = self.request(message, Some(repository), token)?;
        let mut client = RevisionServiceClient::new(self.channel.clone());
        let answer = self
            .bounded(async move { Ok(client.branch_revision_list(request).await?.into_inner()) })
            .await?;
        Ok(History {
            revisions: answer.revisions,
            more: answer.has_more,
        })
    }

    /// How far `branch` has moved from `default` since it forked from it, each side counted from
    /// one page: `ahead` walks `branch` from its tip to its fork point, `behind` walks `default`
    /// from its tip to that fork point. `None` for the default branch itself and for a branch whose
    /// parent (`stack[0]`) is another branch, which no walk of the default branch reaches.
    pub(crate) async fn divergence(
        &self,
        repository: &RepositoryId,
        token: &str,
        branch: &Branch,
        default: &Branch,
    ) -> Result<Option<Divergence>, LoreError> {
        let Some(fork) = branch.stack.first() else {
            return Ok(None);
        };
        if branch.id == default.id || fork.branch_id != default.id {
            return Ok(None);
        }
        let ahead = HistoryQuery {
            branch: Some(branch.id.clone()),
            limit: HISTORY_PAGE,
            ..Default::default()
        };
        let behind = HistoryQuery {
            source: Some(default.latest.clone()),
            target: Some(fork.revision_signature.clone()),
            limit: HISTORY_PAGE,
            ..Default::default()
        };
        let (ahead, behind) = tokio::try_join!(
            self.history(repository, token, ahead),
            self.history(repository, token, behind)
        )?;
        Ok(Some(Divergence {
            ahead: Count::of(&ahead),
            behind: Count::of(&behind),
        }))
    }

    /// The header of `ContentDiff` of the contents at `from` and `to`, 3-way over `base` when there is one: whether
    /// they are binary and how many conflict regions the merge makes. The diff text is never read: the request caps
    /// it at one byte, and the stream is dropped after its header.
    pub(crate) async fn content_diff(
        &self,
        repository: &RepositoryId,
        token: &str,
        from: Address,
        to: Address,
        base: Option<Address>,
    ) -> Result<ContentDiffHeader, LoreError> {
        let message = ContentDiffRequest {
            max_diff_size: Some(1),
            address_from: Some(from),
            address_to: Some(to),
            address_base: base,
            ..Default::default()
        };
        let request = self.request(message, Some(repository), token)?;
        let mut client = ThinClientServiceClient::new(self.channel.clone());
        self.bounded(async move {
            let mut stream = client.content_diff(request).await?.into_inner();
            match stream.message().await?.and_then(|answer| answer.payload) {
                Some(ContentPayload::Header(header)) => Ok(header),
                _ => Err(tonic::Status::data_loss(
                    "loreserver ContentDiff: the stream did not start with its header",
                )),
            }
        })
        .await
    }
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
