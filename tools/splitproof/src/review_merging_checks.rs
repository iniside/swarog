//! `[RV23]` (tag `m` in the monolith): `review.mergeNow` through the front door, refused by name, and a merge whose
//! process stopped before its push, settled by the worker.
//!
//! In the split the call crosses the gateway's data-driven bind to review-svc, which asks accounts-svc whether the
//! caller is an agent, authz-svc for their right and lorehub-svc for the source branch, then hands lorehub-svc the
//! merge over its edge. The token posted is none accounts minted, so lorehub-svc refuses it by name before loreserver
//! is asked: a refusal that needs every hop, and nothing is built or pushed. The gate is opened by A's override and the
//! rule that lets it.
//!
//! The recovery is an attempt row as a review-svc that died after its commit leaves it: open, its push long out of
//! time, built on another head than the target has. Its revision is S2, one the fake holds and `main` does not. review-svc's worker reads the target's history from the fake
//! loreserver, does not find the revision and closes it as `target_moved`; the view shows the running merge and then
//! the refusal, and closing the merge request is refused while it runs.
//!
//! `[RV24]`: `review.updateBranch` of the same request with the same token crosses the same hops and lorehub's
//! `build_update`, is refused by the same name and changes nothing; a head nobody has there answers as moved.
//!
//! `[RV25]`: `review.proposeChange` onto a new branch, with the same token. review-svc commits the change, lorehub's
//! `build_change` refuses it by the same name, the row stays open without the token, and another change under the same
//! branch id is refused by name.
//!
//! Not break-run: it needs a full run, which is the owner's gate. By its assertions it catches an op that is not
//! registered on the gateway or on review-svc's edge, a review-svc without lorehub's `Merges` or `Changes`, a token in the answer,
//! and a worker that leaves an attempt open.

use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use reviewapi::{
    CHANGE_REFUSED, MERGE_KIND_MERGE, MERGE_KIND_SQUASH, MERGE_REFUSED, REFUSED_OTHER_CHANGE, REFUSED_SOURCE_MOVED,
    REFUSED_TARGET_MOVED, UPDATE_REFUSED,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::hex;
use crate::review_schema_checks::{server_call, ReviewContext};
use crate::{Ctx, Proof};

/// How long the pass waits for review's worker: a few of its polls, with room.
const WAIT: Duration = Duration::from_secs(45);
const TOKEN: &str = "splitproof-no-token-of-accounts";

/// `[RV23]`, after `[RV22]`: MR2 is open at S2, its target `main` at M.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    tag: &str,
    r: &ReviewContext<'_>,
) -> Result<()> {
    let a = Some(r.a.token.as_str());
    let request = format!("/review/merge-requests/{}", r.mr2);
    let head = hex(r.s2);
    let merge = json!({ "head": head, "kind": MERGE_KIND_MERGE, "token": TOKEN });
    let (gated_code, gated) = server_call(ctx, front, a, &format!("{request}/merge"), merge.clone()).await?;
    let (override_code, _) = server_call(
        ctx,
        front,
        a,
        &format!("{request}/override"),
        json!({ "head": head, "reason": "splitproof merges" }),
    )
    .await?;
    let (merge_code, merged) = server_call(ctx, front, a, &format!("{request}/merge"), merge).await?;
    let squash = json!({ "head": head, "kind": MERGE_KIND_SQUASH, "token": TOKEN });
    let (squash_code, squashed) = server_call(ctx, front, a, &format!("{request}/merge"), squash).await?;

    sqlx::query(
        "INSERT INTO review.merge_attempts \
           (id, merge_request_id, repository, kind, source_head, target_head, revision, person_id, person_handle, \
            start_by, not_before) \
         VALUES (gen_random_uuid(), $1::uuid, $2, 'squash', $3, repeat('d', 64), $3, $4, $5, \
                 now() - interval '1 hour', now() + interval '10 seconds')",
    )
    .bind(r.mr2)
    .bind(r.repo)
    .bind(&head)
    .bind(&r.a.user_id)
    .bind(&r.a.handle)
    .execute(pool)
    .await
    .context("leave an open merge attempt")?;
    let get = json!({ "cursor": "", "limit": 0 });
    let (_, during) = server_call(ctx, front, a, &format!("{request}/get"), get.clone()).await?;
    let (close_code, _) = server_call(ctx, front, a, &format!("{request}/close"), json!({})).await?;
    let deadline = Instant::now() + WAIT;
    let after = loop {
        let (_, view) = server_call(ctx, front, a, &format!("{request}/get"), get.clone()).await?;
        if view["running_merge"].is_null() || Instant::now() >= deadline {
            break view;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let refusal = &after["last_refusal"];
    let answers = [&gated, &merged, &squashed].map(Value::to_string);
    p.check(
        &format!("[RV23{tag}] review.mergeNow of MR2 waits for its gate -> 409; overridden, with a token accounts did not mint -> 200 refused as token_refused, a squash too, the token in no answer; a squash attempt left open by a stopped process is shown as running, refuses a close with 409, and review's worker closes it as target_moved, which the view then shows"),
        gated_code == 409
            && override_code == 200
            && merge_code == 200
            && merged["state"] == json!(MERGE_REFUSED)
            && merged["refusal"]["reason"] == json!("token_refused")
            && squash_code == 200
            && squashed["refusal"]["reason"] == json!("token_refused")
            && during["running_merge"]["kind"] == json!(MERGE_KIND_SQUASH)
            && answers.iter().all(|answer| !answer.contains(TOKEN))
            && during["running_merge"]["by_handle"] == json!(r.a.handle)
            && close_code == 409
            && after["merge_request"]["state"] == json!("open")
            && after["running_merge"].is_null()
            && refusal["reason"] == json!(REFUSED_TARGET_MOVED)
            && refusal["by_handle"] == json!(r.a.handle),
        format!(
            "gated={gated_code} {gated} override={override_code} merge={merge_code} {merged} squash={squash_code} {squashed} during={} close={close_code} after={refusal}",
            during["running_merge"]
        ),
    );

    let path = format!("{request}/update");
    let update = json!({ "head": head, "token": TOKEN });
    let (update_code, updated) = server_call(ctx, front, a, &path, update).await?;
    let other = json!({ "head": "d".repeat(64), "token": TOKEN });
    let (moved_code, moved) = server_call(ctx, front, a, &path, other).await?;
    let (_, view) = server_call(ctx, front, a, &format!("{request}/get"), get).await?;
    p.check(
        &format!("[RV24{tag}] review.updateBranch of MR2 with a token accounts did not mint -> 200 refused as token_refused, the token in no answer; at a head the branch does not have -> refused as source_moved; MR2 stays open at its head"),
        update_code == 200
            && updated["state"] == json!(UPDATE_REFUSED)
            && updated["refusal"]["reason"] == json!("token_refused")
            && moved_code == 200
            && moved["refusal"]["reason"] == json!(REFUSED_SOURCE_MOVED)
            && [&updated, &moved].iter().all(|answer| !answer.to_string().contains(TOKEN))
            && view["merge_request"]["state"] == json!("open")
            && view["merge_request"]["source_head"] == json!(head),
        format!("update={update_code} {updated} moved={moved_code} {moved} after={}", view["merge_request"]),
    );

    let (branch, main) = ("5".repeat(32), hex(r.main_branch));
    let change = |title: &str| {
        json!({
            "change": {
                "repository": r.repo, "branch": branch, "name": "splitproof-change", "parent": main, "start": hex(r.m),
                "target_branch": main, "title": title, "description": "", "message": "Change a file",
                "files": [{ "path": "splitproof.txt", "action": "add", "content": "cHJvb2Y=" }]
            },
            "token": TOKEN
        })
    };
    let (change_code, changed) = server_call(ctx, front, a, "/review/changes", change("One")).await?;
    let (other_code, other) = server_call(ctx, front, a, "/review/changes", change("Another")).await?;
    let kept: Option<(String, String)> =
        sqlx::query_as("SELECT c.state, c::text FROM review.branch_changes c WHERE repository = $1 AND branch = $2")
            .bind(r.repo)
            .bind(&branch)
            .fetch_optional(pool)
            .await
            .context("read the change kept for its person")?;
    // The monolith's pass sends the same id.
    sqlx::query("DELETE FROM review.branch_changes WHERE repository = $1 AND branch = $2")
        .bind(r.repo)
        .bind(&branch)
        .execute(pool)
        .await
        .context("drop the change")?;
    p.check(
        &format!("[RV25{tag}] review.proposeChange with a token accounts did not mint -> 200 refused as token_refused, not for good; another change under the same branch id -> refused as other_change; the change is kept open, the token in no answer and not in its row"),
        change_code == 200
            && changed["state"] == json!(CHANGE_REFUSED)
            && changed["refusal"]["reason"] == json!("token_refused")
            && changed["refusal"]["lasting"] == json!(false)
            && other_code == 200
            && other["refusal"]["reason"] == json!(REFUSED_OTHER_CHANGE)
            && [&changed, &other].iter().all(|answer| !answer.to_string().contains(TOKEN))
            && kept.as_ref().is_some_and(|(state, row)| state == "open" && !row.contains(TOKEN)),
        format!("change={change_code} {changed} other={other_code} {other} kept={kept:?}"),
    );
    Ok(())
}
