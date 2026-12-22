//! `[RV20]` (tag `m` in the monolith): a number of approvals for a target branch, saved and used by the merge gate
//! through the front door.
//!
//! In the split the save goes through gateway-svc to review-svc, which asks authz-svc for `admin` or `owner` and
//! lorehub-svc's `branch_head` over its edge, and lorehub-svc asks the fake loreserver. The id the fake does not know
//! must come back as "no such branch" (400): an error text the edge changed would answer 503. MR2, open into
//! `main`, then waits for `main`'s two approvals where the repository asks for one.
//!
//! Not break-run: it needs a full run, which is the owner's gate. By its assertions it catches a save that never
//! asks lorehub, one that cannot, a gate that reads only the repository's number and a `set_rules` that
//! drops the list.

use anyhow::Result;
use serde_json::json;

use crate::lorehub_bridge_checks::hex;
use crate::review_schema_checks::{server_call, ReviewContext};
use crate::{Ctx, Proof};

/// `[RV20]`, after `[RV17]`, which left the rules at revision 1.
pub(super) async fn assertions(ctx: &Ctx, p: &mut Proof, front: &str, tag: &str, r: &ReviewContext<'_>) -> Result<()> {
    let repository = format!("/review/repositories/{}", r.repo);
    let save_path = format!("{repository}/branch-approvals");
    let a = Some(r.a.token.as_str());
    let main = hex(r.main_branch);
    let unknown = "f".repeat(main.len());

    let (unknown_code, unknown_body) = server_call(
        ctx,
        front,
        a,
        &save_path,
        json!({ "branches": [{ "branch": unknown, "approvals": 2 }], "revision": 0 }),
    )
    .await?;
    let (save_code, saved) = server_call(
        ctx,
        front,
        a,
        &save_path,
        json!({ "branches": [{ "branch": main, "approvals": 2 }], "revision": 0 }),
    )
    .await?;
    let rules = json!({
        "review_required": true, "round_limit": 20, "approvals_required": 1, "override_allowed": true, "revision": 1,
    });
    let (rules_code, rules) = server_call(
        ctx,
        front,
        a,
        &format!("{repository}/rules"),
        json!({ "rules": rules, "revision": 1 }),
    )
    .await?;
    let (get_code, view) = server_call(
        ctx,
        front,
        a,
        &format!("/review/merge-requests/{}/get", r.mr2),
        json!({ "cursor": "", "limit": 0 }),
    )
    .await?;
    let blockers = &view["merge_blockers"];
    let waits_for_two = blockers
        .as_array()
        .into_iter()
        .flatten()
        .any(|line| line == "0 of 2 required approvals at the current head");
    p.check(
        &format!("[RV20{tag}] an approval number for a branch Lore does not know -> 400; two for main -> 200 at revision 1; review.setRules without the list keeps it; review.get of MR2 answers 2 and waits for 2 where the repository asks for 1"),
        unknown_code == 400
            && save_code == 200
            && saved == json!({ "branches": [{ "branch": main, "approvals": 2 }], "revision": 1 })
            && rules_code == 200
            && rules["approvals_required"] == json!(1)
            && rules["branch_approvals"] == saved
            && get_code == 200
            && view["approvals_required"] == json!(2)
            && view["review_blocked"] == json!(true)
            && waits_for_two,
        format!("unknown={unknown_code} {unknown_body} save={save_code} {saved} rules={rules_code} {rules} get={get_code} required={} blockers={blockers}", view["approvals_required"]),
    );
    Ok(())
}
