//! `[RV26]` (tag `m` in the monolith): `review.applySuggestion` through the front door.
//!
//! In the split the call crosses the gateway's data-driven bind to review-svc, which asks accounts-svc and authz-svc
//! about the caller and hands lorehub-svc the suggestion over its edge. The token posted is none accounts minted, so
//! lorehub-svc refuses it by name before loreserver is asked: a refusal that needs every hop, and nothing is built.
//!
//! Not break-run: it needs a full run, which is the owner's gate. By its assertions it catches an op that is not
//! registered on the gateway or on review-svc's edge, a review-svc without lorehub's `Changes`, a token in the answer
//! and a thread resolved without an applied suggestion.

use anyhow::Result;
use reviewapi::{REFUSED_NO_SUGGESTION, SUGGESTION_REFUSED};
use serde_json::{json, Value};

use crate::lorehub_bridge_checks::hex;
use crate::review_schema_checks::{server_call, ReviewContext};
use crate::{Ctx, Proof};

const TOKEN: &str = "splitproof-no-token-of-accounts";

/// `[RV26]`, after `[RV24]`: MR2 is open at S2.
pub(super) async fn assertions(ctx: &Ctx, p: &mut Proof, front: &str, tag: &str, r: &ReviewContext<'_>) -> Result<()> {
    let a = Some(r.a.token.as_str());
    let request = format!("/review/merge-requests/{}", r.mr2);
    let head = hex(r.s2);
    let mut answers = Vec::new();
    let mut ids = Vec::new();
    for body in ["Better:\n\n```suggestion\nnew text\n```", "no suggestion"] {
        let comment = json!({
            "body": body, "file": "Content/Maps/Splitproof.umap", "line": 2, "side": "new",
            "revision": head, "thread_root": "",
        });
        let (_, comment) = server_call(
            ctx,
            front,
            Some(r.b.token.as_str()),
            &format!("{request}/comments"),
            comment,
        )
        .await?;
        let apply = json!({ "comment_id": comment["id"], "head": head, "token": TOKEN });
        answers.push(server_call(ctx, front, a, &format!("{request}/apply-suggestion"), apply).await?);
        ids.push(comment["id"].clone());
    }
    let get = json!({ "cursor": "", "limit": 0 });
    let (_, view) = server_call(ctx, front, a, &format!("{request}/get"), get).await?;
    let open = view["comments"]
        .as_array()
        .is_some_and(|all| all.iter().any(|c| c["id"] == ids[0] && c["resolved"] == json!(0)));
    let offered = view["applicable_suggestions"].as_array();
    let reasons: Vec<&Value> = answers.iter().map(|(_, answer)| &answer["refusal"]["reason"]).collect();
    p.check(
        &format!("[RV26{tag}] review.applySuggestion of a comment with a suggestion on MR2, with a token accounts did not mint -> 200 refused as token_refused, the token in no answer, its thread open; a comment without one -> refused as no_suggestion; the view offers the first alone"),
        answers.iter().all(|(code, answer)| {
            *code == 200 && answer["state"] == json!(SUGGESTION_REFUSED) && !answer.to_string().contains(TOKEN)
        }) && reasons == [&json!("token_refused"), &json!(REFUSED_NO_SUGGESTION)]
            && open
            && offered.is_some_and(|offered| offered.contains(&ids[0]) && !offered.contains(&ids[1]))
            && view["merge_request"]["source_head"] == json!(head),
        format!("answers={answers:?} offered={offered:?} open={open}"),
    );
    Ok(())
}
