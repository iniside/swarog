//! `[RV12]`-`[RV17]` (tag `m` in the monolith): review schema-wave parity across topologies —
//! `merge_revision` + `review.byMergeRevisions`, `verdict_comment`, `resolved_by_handle`,
//! `review.timeline`, `review.commentRevision` + `review.revisionComments`, and `review.reportStatus` with a token
//! accounts checks.

use anyhow::{bail, Result};
use reqwest::Method;
use reviewapi::{
    REVIEWER_CHANGES_REQUESTED, TIMELINE_CLOSED, TIMELINE_EDITED, TIMELINE_MERGED, TIMELINE_OPENED, TIMELINE_REOPENED,
    TIMELINE_RESOLVED, TIMELINE_REVIEWED, VERDICT_REQUEST_CHANGES,
};
use serde_json::{json, Value};

use crate::lorehub_bridge_checks::hex;
use crate::{friends_call, Ctx, FriendUser, Proof};

#[derive(Clone, Copy)]
pub(super) struct ReviewContext<'a> {
    pub(super) a: &'a FriendUser,
    pub(super) b: &'a FriendUser,
    pub(super) repo: &'a str,
    pub(super) unread: &'a str,
    pub(super) main_branch: &'a [u8],
    pub(super) s1: &'a [u8],
    pub(super) s2: &'a [u8],
    pub(super) m: &'a [u8],
    pub(super) mr1: &'a str,
    pub(super) mr1_number: i64,
    pub(super) mr2: &'a str,
    pub(super) hidden_mr: &'a str,
    pub(super) old_comment: &'a str,
}

fn text<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

pub(super) async fn assertions(ctx: &Ctx, p: &mut Proof, front: &str, tag: &str, r: ReviewContext<'_>) -> Result<()> {
    let m_hex = hex(r.m);
    let s1_hex = hex(r.s1);
    let s2_hex = hex(r.s2);
    let main_hex = hex(r.main_branch);

    // ---- [RV12] merge_revision + review.byMergeRevisions ------------------------------------
    let (mr1_get_code, mr1_view) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/get", r.mr1),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let (by_rev_code, by_rev_body) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/repositories/{}/merge-revisions", r.repo),
        Some(json!({ "revisions": [&m_hex, &s2_hex] })),
    )
    .await?;
    let (unread_rev_code, _) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/repositories/{}/merge-revisions", r.unread),
        Some(json!({ "revisions": [&m_hex] })),
    )
    .await?;
    let want_refs = json!([{
        "revision": m_hex,
        "merge_request_id": r.mr1,
        "number": r.mr1_number,
        "target_branch": main_hex,
    }]);
    p.check(
        &format!("[RV12{tag}] merged MR1 carries merge_revision M, review.byMergeRevisions returns only MR1, and an unreadable repository answers 404"),
        mr1_get_code == 200
            && text(&mr1_view, "/merge_request/merge_revision") == m_hex
            && by_rev_code == 200
            && by_rev_body == want_refs
            && unread_rev_code == 404,
        format!("get={mr1_get_code} rev={:?} by_rev={by_rev_code} {by_rev_body} unread={unread_rev_code}", text(&mr1_view, "/merge_request/merge_revision")),
    );

    // ---- [RV13] verdict_comment on Reviewer after review.review ---------------------------
    let (rev_code, rev_body) = friends_call(
        ctx,
        front,
        &r.b.token,
        Method::POST,
        &format!("/review/merge-requests/{}/review", r.mr2),
        Some(json!({ "verdict": VERDICT_REQUEST_CHANGES, "body": "Fix the lighting", "head": &s2_hex })),
    )
    .await?;
    let (mr2_get_code, mr2_view) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/get", r.mr2),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let b_reviewer = mr2_view["reviewers"]
        .as_array()
        .and_then(|arr| arr.iter().find(|item| text(item, "/user_id") == r.b.user_id));
    p.check(
        &format!("[RV13{tag}] B requests changes on MR2 with a body -> 200 with verdict_comment, and review.get surfaces it on Reviewer"),
        rev_code == 200
            && text(&rev_body, "/state") == REVIEWER_CHANGES_REQUESTED
            && text(&rev_body, "/verdict_comment") == "Fix the lighting"
            && mr2_get_code == 200
            && b_reviewer.is_some_and(|item| {
                text(item, "/state") == REVIEWER_CHANGES_REQUESTED
                    && text(item, "/verdict_comment") == "Fix the lighting"
            }),
        format!("rev={rev_code} {rev_body} get={mr2_get_code} reviewer={b_reviewer:?}"),
    );

    // ---- [RV14] resolved_by_handle after review.resolve -----------------------------------
    let (resolve_code, _) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/resolve", r.mr2),
        Some(json!({ "comment_id": r.old_comment })),
    )
    .await?;
    let (resolved_get_code, resolved_view) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/get", r.mr2),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let resolved_comment = resolved_view["comments"]
        .as_array()
        .and_then(|arr| arr.iter().find(|c| text(c, "/id") == r.old_comment));
    p.check(
        &format!(
            "[RV14{tag}] A resolves MR2's comment -> 204, and review.get surfaces resolved=1 with resolved_by_handle"
        ),
        resolve_code == 204
            && resolved_get_code == 200
            && resolved_comment
                .is_some_and(|c| c["resolved"] == json!(1) && text(c, "/resolved_by_handle") == r.a.handle),
        format!("resolve={resolve_code} get={resolved_get_code} comment={resolved_comment:?}"),
    );

    // ---- [RV15] review.timeline returns lifecycle events ----------------------------------
    let (mr2_tl_code, mr2_tl) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/timeline", r.mr2),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let (mr1_tl_code, mr1_tl) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/timeline", r.mr1),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let (unread_tl_code, _) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/merge-requests/{}/timeline", r.hidden_mr),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let (b_unread_tl_code, _) = friends_call(
        ctx,
        front,
        &r.b.token,
        Method::POST,
        &format!("/review/merge-requests/{}/timeline", r.hidden_mr),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    fn kinds(page: &Value) -> Vec<&str> {
        page["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| text(e, "/kind"))
            .collect()
    }
    let mr2_resolved = mr2_tl["items"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| text(e, "/kind") == TIMELINE_RESOLVED));
    let mr1_merged = mr1_tl["items"]
        .as_array()
        .and_then(|arr| arr.iter().find(|e| text(e, "/kind") == TIMELINE_MERGED));
    p.check(
        &format!("[RV15{tag}] review.timeline returns MR2 and MR1 lifecycle events in order and refuses an unreadable MR with 404"),
        mr2_tl_code == 200
            && kinds(&mr2_tl)
                == vec![
                    TIMELINE_OPENED,
                    TIMELINE_CLOSED,
                    TIMELINE_REOPENED,
                    TIMELINE_EDITED,
                    TIMELINE_REVIEWED,
                    TIMELINE_RESOLVED,
                ]
            && mr2_resolved.is_some_and(|e| {
                text(e, "/actor_handle") == r.a.handle
                    && text(e, "/detail") == "Content/Maps/Splitproof.umap"
            })
            && mr1_tl_code == 200
            && kinds(&mr1_tl) == vec![TIMELINE_OPENED, TIMELINE_REVIEWED, TIMELINE_MERGED]
            && mr1_merged.is_some_and(|e| text(e, "/detail") == m_hex)
            && unread_tl_code == 404
            && b_unread_tl_code == 200,
        format!("mr2={mr2_tl_code} {mr2_tl} mr1={mr1_tl_code} {mr1_tl} unread={unread_tl_code}/{b_unread_tl_code}"),
    );

    // ---- [RV16] review.commentRevision + review.revisionComments --------------------------
    let (rc_root_code, rc_root_body) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/repositories/{}/revisions/{m_hex}/comments", r.repo),
        Some(json!({
            "body": "Check the merge commit",
            "file": "Content/Maps/Splitproof.umap",
            "line": 12,
            "side": "new",
            "thread_root": "",
        })),
    )
    .await?;
    let root_id = text(&rc_root_body, "/id").to_string();
    let (rc_reply_code, rc_reply_body) = friends_call(
        ctx,
        front,
        &r.b.token,
        Method::POST,
        &format!("/review/repositories/{}/revisions/{m_hex}/comments", r.repo),
        Some(json!({
            "body": "Reply on revision",
            "file": "",
            "line": 0,
            "side": "",
            "thread_root": &root_id,
        })),
    )
    .await?;
    let reply_id = text(&rc_reply_body, "/id").to_string();
    let (rc_list_code, rc_list_body) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/repositories/{}/revisions/{m_hex}/comments/list", r.repo),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let (unread_rc_write_code, _) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/repositories/{}/revisions/{s1_hex}/comments", r.unread),
        Some(json!({ "body": "No read", "file": "", "line": 0, "side": "", "thread_root": "" })),
    )
    .await?;
    let (unread_rc_list_code, _) = friends_call(
        ctx,
        front,
        &r.a.token,
        Method::POST,
        &format!("/review/repositories/{}/revisions/{s1_hex}/comments/list", r.unread),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let (b_unread_rc_list_code, b_unread_rc_list) = friends_call(
        ctx,
        front,
        &r.b.token,
        Method::POST,
        &format!("/review/repositories/{}/revisions/{s1_hex}/comments/list", r.unread),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let rc_items = rc_list_body["items"].as_array();
    p.check(
        &format!("[RV16{tag}] review.commentRevision + review.revisionComments round-trip root and reply and refuse an unreadable repository with 404"),
        rc_root_code == 201
            && !root_id.is_empty()
            && text(&rc_root_body, "/author_handle") == r.a.handle
            && rc_root_body["line"] == json!(12)
            && text(&rc_root_body, "/side") == "new"
            && rc_reply_code == 201
            && !reply_id.is_empty()
            && text(&rc_reply_body, "/author_handle") == r.b.handle
            && text(&rc_reply_body, "/thread_root") == root_id
            && rc_list_code == 200
            && rc_items.is_some_and(|items| {
                items.len() == 2
                    && text(&items[0], "/id") == root_id
                    && text(&items[0], "/file") == "Content/Maps/Splitproof.umap"
                    && text(&items[1], "/id") == reply_id
                    && text(&items[1], "/thread_root") == root_id
            })
            && unread_rc_write_code == 404
            && unread_rc_list_code == 404
            && b_unread_rc_list_code == 200
            && b_unread_rc_list["items"] == json!([]),
        format!("root={rc_root_code} {rc_root_body} reply={rc_reply_code} {rc_reply_body} list={rc_list_code} {rc_list_body} unread={unread_rc_write_code}/{unread_rc_list_code}/{b_unread_rc_list_code}"),
    );
    required_check(ctx, p, front, tag, &r).await?;
    crate::review_approvals_checks::assertions(ctx, p, front, tag, &r).await
}

/// `method` with `dev-key-server`: the ops of the checks are outside the dev-client role.
pub(super) async fn server_call(
    ctx: &Ctx,
    front: &str,
    bearer: Option<&str>,
    path: &str,
    body: Value,
) -> Result<(u16, Value)> {
    for _ in 0..15 {
        let mut request = ctx
            .http
            .post(format!("{front}{path}"))
            .header("X-Api-Key", "dev-key-server")
            .json(&body);
        if let Some(bearer) = bearer {
            request = request.bearer_auth(bearer);
        }
        let response = request.send().await?;
        let code = response.status().as_u16();
        if code != 429 {
            return Ok((code, response.json().await.unwrap_or(Value::Null)));
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
    bail!("{path} rate-limited out")
}

/// `[RV17]`: MR2, with review off, waits only for a required check, and one report with a token of accounts
/// turns it mergeable. In the split review reaches accounts and authz over the edge.
async fn required_check(ctx: &Ctx, p: &mut Proof, front: &str, tag: &str, r: &ReviewContext<'_>) -> Result<()> {
    let repository = format!("/review/repositories/{}", r.repo);
    let report_path = format!("{repository}/revisions/{}/statuses", hex(r.s2));
    let get_path = format!("/review/merge-requests/{}/get", r.mr2);
    let get = json!({ "cursor": "", "limit": 0 });
    let a = Some(r.a.token.as_str());

    let rules = json!({
        "review_required": false, "round_limit": 2, "approvals_required": 1, "override_allowed": true, "revision": 0,
    });
    let (rules_code, _) = server_call(
        ctx,
        front,
        a,
        &format!("{repository}/rules"),
        json!({ "rules": rules, "revision": 0 }),
    )
    .await?;
    let (checks_code, checks) = server_call(
        ctx,
        front,
        a,
        &format!("{repository}/required-checks"),
        json!({ "contexts": ["splitproof/build"], "revision": 0 }),
    )
    .await?;
    let mut tokens = Vec::new();
    for report in [true, false] {
        let (code, created) = server_call(
            ctx,
            front,
            a,
            "/accounts/pats",
            json!({
                "name": format!("rv17-{report}"), "access": "read", "resource": format!("urc-{}", r.repo),
                "expires_in_days": 1, "report": report,
            }),
        )
        .await?;
        if code != 201 {
            bail!("createPat with report {report} answered {code}");
        }
        tokens.push(text(&created, "/token").to_string());
    }
    let report = |token: &str| json!({ "token": token, "context": "splitproof/build", "state": "success", "description": "", "url": "" });
    let (_, before) = server_call(ctx, front, a, &get_path, get.clone()).await?;
    let (refused_code, _) = server_call(ctx, front, None, &report_path, report(&tokens[1])).await?;
    let (_, still) = server_call(ctx, front, a, &get_path, get.clone()).await?;
    let (report_code, _) = server_call(ctx, front, None, &report_path, report(&tokens[0])).await?;
    let (_, after) = server_call(ctx, front, a, &get_path, get).await?;
    p.check(
        &format!("[RV17{tag}] MR2 waits for a required check nobody reported; a token without the report right gets 401 and changes nothing, one with it 204, and review.get turns merge_allowed true"),
        rules_code == 200
            && checks_code == 200
            && checks["revision"] == json!(1)
            && before["merge_allowed"] == json!(false)
            && before["review_blocked"] == json!(false)
            && before["required_checks"] == json!(["splitproof/build"])
            && refused_code == 401
            && still["merge_allowed"] == json!(false)
            && still["statuses"] == json!([])
            && report_code == 204
            && after["merge_allowed"] == json!(true)
            && text(&after, "/statuses/0/reporter_handle") == r.a.handle,
        format!(
            "rules={rules_code} checks={checks_code} {checks} before={} refused={refused_code} still={} report={report_code} after={} {}",
            before["merge_blockers"], still["merge_blockers"], after["merge_blockers"], after["statuses"]
        ),
    );
    Ok(())
}
