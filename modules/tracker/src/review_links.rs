//! The links and closes of merge requests. `review.opened` and `review.updated` link each item key the
//! title or description names (`links::mentioned`) of an item in the project linked to the merge
//! request's repository: an `implemented-by` link to that `lore-review` (source `review`, created by the
//! author, or the actor of an edit), in the delivery transaction (`tracker.add_ref_links`). An edit adds
//! links and never removes one.
//!
//! `review.merged` links as well. A merge `into_default_branch` then records the closing keys
//! ([`closing`]) of its title and description as intents on (repository, `source_branch`) with
//! `source_ref` the merge request id. When `merged_by_id` holds [`trackerapi::WRITE`] on the project,
//! asked of `AuthzQuery` as itself before any write (an authz error fails the delivery, so it is
//! redelivered), every unapplied intent of that branch, the ones its commits recorded
//! (`commit_links.rs`) included, is applied through `tracker.close_item` with reason `review-close`.
//! An applied intent is never applied again, so a redelivery closes nothing a human reopened.
//!
//! A merge into another branch closes nothing and asks authz nothing: it carries the closing state
//! forward, re-recording every unapplied intent of (repository, `source_branch`) on `target_branch`
//! and recording the merge request's own closing keys there, so the later merge of `target_branch`
//! into the default branch closes them.

use std::sync::Arc;

use authzapi::AuthzQuery;
use bus::{Delivery, Error as BusError};
use futures::future::BoxFuture;
use lorehubevents::PushedRevision;
use sqlx::PgConnection;
use trackerapi::{MAX_MENTIONS, OBJECT_LORE_REVIEW};

use crate::commit_links::{
    apply_tx, closing, closing_refs, is_lore_id, record_tx, ref_links_tx, usable, writer, Closer,
};
use crate::links::mentioned;

/// `AfterRegistration`: a merge request retained from before the subscription links nothing.
pub(crate) const OPENED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.review-links-opened.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`OPENED_SUB`].
pub(crate) const UPDATED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.review-links-updated.v1",
    start: bus::StartPosition::AfterRegistration,
};

/// As [`OPENED_SUB`]: a merge retained from before the subscription closes nothing.
pub(crate) const MERGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "tracker.review-links-merged.v1",
    start: bus::StartPosition::AfterRegistration,
};

pub(crate) fn on_opened<'a>(
    mut delivery: Delivery<'a>,
    e: reviewevents::Opened,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        let text = text(&e.title, &e.description);
        link_tx(conn, &e.repository, &e.merge_request_id, &text, Some(&e.author_id))
            .await
            .map(drop)
            .map_err(BusError::transport)
    })
}

pub(crate) fn on_updated<'a>(
    mut delivery: Delivery<'a>,
    e: reviewevents::Updated,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        let text = text(&e.title, &e.description);
        link_tx(conn, &e.repository, &e.merge_request_id, &text, Some(&e.actor_id))
            .await
            .map(drop)
            .map_err(BusError::transport)
    })
}

pub(crate) fn on_merged<'a>(
    authz: Arc<dyn AuthzQuery>,
    mut delivery: Delivery<'a>,
    e: reviewevents::Merged,
) -> BoxFuture<'a, Result<(), BusError>> {
    Box::pin(async move {
        let conn = delivery.tx.downcast::<PgConnection>()?;
        let text = text(&e.title, &e.description);
        if !e.into_default_branch {
            link_tx(
                conn,
                &e.repository,
                &e.merge_request_id,
                &text,
                e.merged_by_id.as_deref(),
            )
            .await
            .map_err(BusError::transport)?;
            return carry_tx(conn, &e, &text).await.map_err(BusError::transport);
        }
        // Asked before the first write, so no row lock waits on authz.
        let closer = match closes_something(conn, &e, &text).await.map_err(BusError::transport)? {
            true => writer(conn, authz.as_ref(), &e.repository, e.merged_by_id.as_deref()).await?,
            false => None,
        };
        link_tx(
            conn,
            &e.repository,
            &e.merge_request_id,
            &text,
            e.merged_by_id.as_deref(),
        )
        .await
        .map_err(BusError::transport)?;
        merged_tx(conn, &e, &text, closer.as_ref())
            .await
            .map_err(BusError::transport)
    })
}

/// What a merge request's keys are read from.
fn text(title: &str, description: &str) -> String {
    format!("{title}\n{description}")
}

/// Whether the merge may apply an intent: its source branch is a Lore id and its text names a closing
/// key, or that branch has an unapplied intent.
async fn closes_something(conn: &mut PgConnection, e: &reviewevents::Merged, text: &str) -> Result<bool, sqlx::Error> {
    if !is_lore_id(&e.source_branch) {
        return Ok(false);
    }
    if !closing(text).0.is_empty() {
        return Ok(true);
    }
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM tracker.close_intents WHERE repository = $1 AND branch = $2 AND applied_at IS NULL)",
    )
    .bind(&e.repository)
    .bind(&e.source_branch)
    .fetch_one(conn)
    .await
}

/// Links what `text` names in the project linked to `repository` to the merge request; answers the
/// links it added. A merge request id no link can hold is skipped.
async fn link_tx(
    conn: &mut PgConnection,
    repository: &str,
    merge_request: &str,
    text: &str,
    by: Option<&str>,
) -> Result<i32, sqlx::Error> {
    if !usable(merge_request) {
        tracing::warn!(
            repository,
            id_len = merge_request.len(),
            "tracker: a merge request id no link can hold is not linked"
        );
        return Ok(0);
    }
    let (keys, ns) = mentioned(text, MAX_MENTIONS);
    let refs = vec![merge_request.to_string(); keys.len()];
    ref_links_tx(conn, repository, OBJECT_LORE_REVIEW, "review", &refs, &keys, &ns, by).await
}

/// For a merge into a branch other than the default: re-records every unapplied intent of
/// (repository, source branch) on the target branch, unapplied, and records the closing keys of
/// `text` as intents of the merge request there; one already there is left. Applies nothing. A source
/// or target branch that is no Lore id records nothing.
async fn carry_tx(conn: &mut PgConnection, e: &reviewevents::Merged, text: &str) -> Result<(), sqlx::Error> {
    if !is_lore_id(&e.source_branch) || !is_lore_id(&e.target_branch) {
        if !closing(text).0.is_empty() {
            tracing::warn!(repository = %e.repository, source_len = e.source_branch.len(), target_len = e.target_branch.len(), "tracker: a merge names no branch id; its closing intents are not carried");
        }
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO tracker.close_intents (item_id, project_id, repository, branch, source_ref, applied_at) \
         SELECT item_id, project_id, repository, $3, source_ref, NULL FROM tracker.close_intents \
         WHERE repository = $1 AND branch = $2 AND applied_at IS NULL \
         ON CONFLICT DO NOTHING",
    )
    .bind(&e.repository)
    .bind(&e.source_branch)
    .bind(&e.target_branch)
    .execute(&mut *conn)
    .await?;
    let merge_request = [PushedRevision {
        signature: e.merge_request_id.clone(),
        message: text.to_string(),
        ..PushedRevision::default()
    }];
    let (refs, keys, ns) = closing_refs(&merge_request);
    record_tx(conn, &e.repository, &e.target_branch, &refs, &keys, &ns)
        .await
        .map(drop)
}

/// For a merge into the default branch: records the closing keys of `text` as intents of the merge
/// request on its source branch; with
/// `closer`, applies every unapplied intent of (repository, source branch) in the closer's project,
/// locking every branch's unapplied row of each such (item, source_ref) in (item, source_ref, branch)
/// order, as [`apply_tx`] marks them all. A source branch that is no Lore id records nothing.
async fn merged_tx(
    conn: &mut PgConnection,
    e: &reviewevents::Merged,
    text: &str,
    closer: Option<&Closer>,
) -> Result<(), sqlx::Error> {
    if !is_lore_id(&e.source_branch) {
        if !closing(text).0.is_empty() {
            tracing::warn!(repository = %e.repository, branch_len = e.source_branch.len(), "tracker: a merge names no source branch id; its closing intents are not recorded");
        }
        return Ok(());
    }
    let merge_request = [PushedRevision {
        signature: e.merge_request_id.clone(),
        message: text.to_string(),
        ..PushedRevision::default()
    }];
    let (refs, keys, ns) = closing_refs(&merge_request);
    record_tx(conn, &e.repository, &e.source_branch, &refs, &keys, &ns).await?;
    let Some(closer) = closer else {
        return Ok(());
    };
    let apply: Vec<(String, String)> = sqlx::query_as(
        "SELECT c.item_id::text, c.source_ref FROM tracker.close_intents c \
         WHERE c.applied_at IS NULL AND c.project_id = $3::uuid AND (c.item_id, c.source_ref) IN ( \
           SELECT b.item_id, b.source_ref FROM tracker.close_intents b \
           WHERE b.repository = $1 AND b.branch = $2 AND b.applied_at IS NULL AND b.project_id = $3::uuid) \
         ORDER BY c.item_id, c.source_ref, c.branch FOR UPDATE OF c",
    )
    .bind(&e.repository)
    .bind(&e.source_branch)
    .bind(closer.project())
    .fetch_all(&mut *conn)
    .await?;
    apply_tx(conn, closer, &apply, "review-close").await
}
