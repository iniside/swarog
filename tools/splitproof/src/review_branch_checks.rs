//! `[RV19]` (tag `m` in the monolith), the review pass's last check: the source branch of a merged merge request is
//! deleted through the front door.
//!
//! In the split four processes carry it: `review.deleteSourceBranches` goes through gateway-svc to review-svc,
//! which asks authz-svc for `write` and lorehub-svc's `archive_branch` over its edge; lorehub-svc reads the branch, the
//! default branch and the locks from the fake and calls `BranchDelete` with the bridge's service token. Then its
//! bridge misses the branch in `BranchList` and emits `lorehub.branch_deleted`, whose delivery queues a source check that
//! review-svc's worker settles with another `branch_head`.
//!
//! MR2, open, is asked for in the same call and stays. Asking again answers `already_deleted` and the timeline keeps its one
//! row, which names A. The mark is read once the queue is empty after the delivery, so it is the event's check
//! that left it, not only the deletion's own write.
//!
//! Not break-run: it needs a full run, which is the owner's gate. By its assertions it catches an archive that
//! fails the crossing (`unknown`, no `BranchDelete`), a deletion with no or two timeline rows, and a delivery that clears
//! the mark or never queues.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use reqwest::Method;
use reviewapi::{
    DELETION_ALREADY_DELETED, DELETION_DELETED, DELETION_NOT_MERGED, TIMELINE_BRANCH_DELETED, TIMELINE_SOURCE_DELETED,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::{hex, poll_events, FakeLore};
use crate::review_checks::inbox_delivered;
use crate::review_schema_checks::server_call;
use crate::{friends_call, Ctx, FriendUser, Proof};

/// How long the source checks the delivery queued may take.
const WAIT: Duration = Duration::from_secs(45);

/// MR1 is merged from `feature` at `s1`, MR2 open; both are `a`'s.
pub(super) struct Merged<'a> {
    pub(super) a: &'a FriendUser,
    pub(super) repository: &'a [u8],
    pub(super) feature: &'a [u8],
    pub(super) s1: &'a [u8],
    pub(super) mr1: &'a str,
    pub(super) mr2: &'a str,
}

/// `[RV19]`.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    fake: &FakeLore,
    front: &str,
    tag: &str,
    pass: Merged<'_>,
) -> Result<()> {
    let repo = hex(pass.repository);
    let delete = |ids: Vec<&str>| {
        let body = json!({ "merge_request_ids": ids });
        async move {
            let path = "/review/source-branches/delete";
            server_call(ctx, front, Some(pass.a.token.as_str()), path, body).await
        }
    };
    let deletes = || {
        fake.seen(pass.repository)
            .iter()
            .filter(|seen| seen.method == "BranchDelete" && seen.bearer.is_some())
            .count()
    };
    let (code, answer) = delete(vec![pass.mr1, pass.mr2]).await?;
    let gone = poll_events(pool, "lorehub.branch_deleted", &repo, 1).await?;
    let delivered = match gone.first() {
        Some((event_id, _)) => inbox_delivered(pool, "review.branch-deleted.v1", event_id).await,
        None => 0,
    };
    let deadline = Instant::now() + WAIT;
    let pending = loop {
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM review.source_checks WHERE repository = $1")
            .bind(&repo)
            .fetch_one(pool)
            .await
            .context("count the repository's source checks")?;
        if pending == 0 || Instant::now() >= deadline {
            break pending;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let (again_code, again) = delete(vec![pass.mr1]).await?;
    let (get_code, view) = friends_call(
        ctx,
        front,
        &pass.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/get", pass.mr1),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let rows: Vec<(String, Option<String>, String)> = sqlx::query_as(
        "SELECT kind, actor_id, detail FROM review.timeline_events WHERE merge_request_id::text = ANY($1) AND kind = ANY($2)",
    )
    .bind(vec![pass.mr1, pass.mr2])
    .bind(vec![TIMELINE_BRANCH_DELETED, TIMELINE_SOURCE_DELETED])
    .fetch_all(pool)
    .await
    .context("read the deletion's timeline rows")?;
    let results = |answer: &Value| -> Vec<String> {
        let items = answer.as_array().into_iter().flatten();
        items
            .map(|item| item["result"].as_str().unwrap_or_default().to_string())
            .collect()
    };
    let shown = &view["merge_request"];
    p.check(
        &format!("[RV19{tag}] A deletes the source branch of merged MR1 and asks for open MR2's in the same call -> 200 deleted at S1 and not_merged, one BranchDelete with a bearer, one lorehub.branch_deleted delivered to review.branch-deleted.v1, MR1 still merged and shown with its source deleted by name, one timeline row naming A; asking again answers already_deleted"),
        code == 200
            && results(&answer) == [DELETION_DELETED, DELETION_NOT_MERGED]
            && answer[0]["head"] == json!(hex(pass.s1))
            && gone.len() == 1
            && gone[0].1["branch"] == json!(hex(pass.feature))
            && delivered == 1
            && pending == 0
            && again_code == 200
            && results(&again) == [DELETION_ALREADY_DELETED]
            && deletes() == 1
            && get_code == 200
            && shown["state"] == json!("merged")
            && shown["source_deleted_at"].as_str().is_some_and(|at| !at.is_empty())
            && shown["source_branch_name"] == json!("feature")
            && rows == [(TIMELINE_BRANCH_DELETED.to_string(), Some(pass.a.user_id.clone()), hex(pass.s1))],
        format!("delete={code} {answer} gone={gone:?} delivered={delivered} pending={pending} again={again_code} {again} deletes={} get={get_code} {shown} rows={rows:?}", deletes()),
    );
    Ok(())
}
