//! `[RV21]` (tag `m` in the monolith): a draft comment saved and then sent with a review through the front door.
//!
//! In the split both calls go through gateway-svc to review-svc; the send asks accounts-svc for B's handle and for the
//! mentioned one and authz-svc for both users' actions over its edges, all before its transaction. `draft_ids` crosses
//! the gateway's data-driven bind and the edge: one that lost it would answer 400 to a review with nothing to send.
//!
//! Not break-run: it needs a full run, which is the owner's gate. By its assertions it catches a draft that another
//! user reads, a send that drops the list, the place or the mentions, one that leaves the draft behind, one that
//! publishes it twice, and a `comment` that touches B's stored verdict.

use anyhow::Result;
use reviewapi::VERDICT_COMMENT;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::{events, hex};
use crate::review_schema_checks::{server_call, ReviewContext};
use crate::{Ctx, Proof};

const BODY: &str = "splitproof draft";

/// `[RV21]`, after `[RV13]`, where B asked for changes on MR2.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    tag: &str,
    r: &ReviewContext<'_>,
) -> Result<()> {
    let request = format!("/review/merge-requests/{}", r.mr2);
    let (a, b) = (Some(r.a.token.as_str()), Some(r.b.token.as_str()));
    let get = json!({ "cursor": "", "limit": 0 });
    let list_path = format!("{request}/drafts/list");

    let (_, before) = server_call(ctx, front, b, &format!("{request}/get"), get.clone()).await?;
    let body = format!("{BODY} @{}", r.a.handle);
    let (save_code, draft) = server_call(
        ctx,
        front,
        b,
        &format!("{request}/drafts"),
        json!({ "body": body, "file": "Content/Maps/Splitproof.umap", "line": 4, "side": "new", "revision": hex(r.s2) }),
    )
    .await?;
    let (theirs_code, theirs) = server_call(ctx, front, a, &list_path, json!({})).await?;
    let send = json!({
        "verdict": VERDICT_COMMENT, "body": "", "head": hex(r.s2), "model": "splitproof", "draft_ids": [draft["id"]],
    });
    let (send_code, answer) = server_call(ctx, front, b, &format!("{request}/review"), send.clone()).await?;
    let (again_code, _) = server_call(ctx, front, b, &format!("{request}/review"), send).await?;
    let (left_code, left) = server_call(ctx, front, b, &list_path, json!({})).await?;
    let (_, after) = server_call(ctx, front, a, &format!("{request}/get"), get).await?;

    let published: Vec<&Value> = after["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["body"] == body.as_str())
        .collect();
    let mut commented = events(pool, "review.commented", r.repo).await?;
    commented.retain(|(_, e)| e["merge_request_id"] == r.mr2 && e["body"] == body.as_str());
    let commented: Vec<&Value> = commented.iter().map(|(_, e)| e).collect();
    let mut reviewed = events(pool, "review.reviewed", r.repo).await?;
    reviewed.retain(|(_, e)| e["merge_request_id"] == r.mr2 && e["verdict"] == VERDICT_COMMENT);
    let reviewed: Vec<&Value> = reviewed.iter().map(|(_, e)| e).collect();
    p.check(
        &format!("[RV21{tag}] B saves a draft on MR2 -> 200 and A lists none; B sends it with the verdict comment -> 200 with B's stored verdict unchanged, a second send -> 409; A's get holds the comment once in its place, B has no draft left, and one review.commented and one review.reviewed share a review_id and name A as mentioned"),
        save_code == 200
            && theirs_code == 200
            && theirs == json!([])
            && send_code == 200
            && again_code == 409
            && left_code == 200
            && left == json!([])
            && after["reviewers"] == before["reviewers"]
            && before["reviewers"].as_array().is_some_and(|all| all.contains(&answer))
            && published.len() == 1
            && published[0]["line"] == json!(4)
            && published[0]["side"] == json!("new")
            && published[0]["revision"] == json!(hex(r.s2))
            && published[0]["model"] == json!("splitproof")
            && commented.len() == 1
            && reviewed.len() == 1
            && reviewed[0]["review_id"].as_str().is_some_and(|id| !id.is_empty())
            && commented[0]["review_id"] == reviewed[0]["review_id"]
            && reviewed[0]["comment_count"] == json!(1)
            && reviewed[0]["mentioned_ids"] == json!([r.a.user_id]),
        format!("save={save_code} {draft} theirs={theirs_code} {theirs} send={send_code} {answer} again={again_code} left={left_code} {left} reviewers={} published={published:?} commented={commented:?} reviewed={reviewed:?}", after["reviewers"]),
    );
    Ok(())
}
