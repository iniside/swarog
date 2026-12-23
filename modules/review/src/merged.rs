//! The one record of a merge, for a request found merged in its target's history (`merge_checks`) and for one
//! merged by an attempt (`merge_attempts`): the state, the timeline row, `review.merged` and the deletion of the
//! source branch where the repository's rule is on. Whoever records an open request first is the only one to.

use opsapi::Error;
use sqlx::{Postgres, Transaction};

use crate::internal;
use crate::merge_checks::CALL_TIMEOUT;
use crate::service::Service;
use crate::webhook_source;

/// A merge to record.
pub(crate) struct Found<'a> {
    /// The request that is merged at `source_head` whatever its source head is by now; `None` for every
    /// request whose source head is `source_head`.
    pub(crate) merge_request: Option<&'a str>,
    pub(crate) source_head: &'a str,
    /// The revision on the target that brought it.
    pub(crate) merge_revision: &'a str,
    /// The push of an attempt of this request landed: that merges a request closed meanwhile too, which nobody may
    /// then reopen and merge again.
    pub(crate) landed: bool,
}

/// Where the merges landed.
pub(crate) struct Target<'a> {
    pub(crate) repository: &'a str,
    pub(crate) branch: &'a str,
    /// The head the merges were found from.
    pub(crate) head: &'a str,
    pub(crate) is_default: bool,
}

/// Who merged: no id and an empty handle when that is not known or the account is purged.
#[derive(Default)]
pub(crate) struct Merger {
    pub(crate) id: Option<String>,
    pub(crate) handle: String,
}

impl Service {
    /// Opens the transaction of a record: the lock of the user `merger` names, who is left out when purged,
    /// then the repository's lock. `None` for a purged repository, whose requests are never marked.
    pub(crate) async fn begin_record(
        &self,
        repository: &str,
        merger: Merger,
    ) -> Result<Option<(Transaction<'static, Postgres>, Merger)>, Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let merger = match merger.id.as_deref() {
            Some(id)
                if self
                    .store
                    .lock_users_tx(&mut tx, &[id])
                    .await
                    .map_err(internal)?
                    .is_empty() =>
            {
                merger
            }
            _ => Merger::default(),
        };
        self.store
            .lock_repository_tx(&mut tx, repository)
            .await
            .map_err(internal)?;
        let purged = self.store.repository_purged_tx(&mut tx, repository).await;
        Ok((!purged.map_err(internal)?).then_some((tx, merger)))
    }

    /// Marks the open requests among `found` merged, a closed one whose attempt landed too, emits `review.merged` for each and queues the deletion of
    /// their source branches where the rule is on; answers how many. In a transaction of
    /// [`Service::begin_record`].
    pub(crate) async fn record_merged_tx(
        &self,
        tx: &mut Transaction<'static, Postgres>,
        target: &Target<'_>,
        found: &[Found<'_>],
        merger: &Merger,
    ) -> Result<usize, Error> {
        let marked = self
            .store
            .mark_merged_tx(tx, target.repository, target.branch, found, merger)
            .await
            .map_err(internal)?;
        let ids: Vec<String> = marked.iter().map(|merge_request| merge_request.id.clone()).collect();
        self.store.queue_rule_deletes_tx(tx, &ids).await.map_err(internal)?;
        let count = marked.len();
        for merge_request in marked {
            let event = reviewevents::Merged {
                merge_request_id: merge_request.id,
                repository: merge_request.repository,
                number: merge_request.number,
                title: merge_request.title,
                description: merge_request.description,
                author_id: merge_request.author_id,
                source_branch: merge_request.source_branch,
                target_branch: merge_request.target_branch,
                source_head: merge_request.source_head,
                target_head: target.head.to_string(),
                merged_by_id: merger.id.clone(),
                merged_by_handle: merger.handle.clone(),
                into_default_branch: target.is_default,
                merge_revision: merge_request.merge_revision,
            };
            webhook_source::emit(&self.bus, tx, &reviewevents::MERGED, &event)
                .await
                .map_err(internal)?;
        }
        Ok(count)
    }

    /// Whether `branch` is the default branch of `repository`, read from lorehub's
    /// `default_branch`. A failed, timed-out or empty read is false: the merge is marked all the same and
    /// closes no tracker item, rather than waiting on lorehub.
    pub(crate) async fn is_default_branch(&self, repository: &str, branch: &str) -> bool {
        let asked = self.revisions().default_branch(repository.to_string());
        match tokio::time::timeout(CALL_TIMEOUT, asked).await {
            Ok(Ok(default)) => default.is_some_and(|default| default.branch == branch),
            Ok(Err(e)) => {
                tracing::warn!(%repository, error = %e.msg, "review: the default branch read failed; the merge is not into the default branch");
                false
            }
            Err(_) => {
                tracing::warn!(%repository, "review: the default branch read timed out; the merge is not into the default branch");
                false
            }
        }
    }
}
