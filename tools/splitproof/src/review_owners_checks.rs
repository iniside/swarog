//! `[RV22]` (tag `m` in the monolith): a list of code owners saved, and the merge gate that waits for them, through the
//! front door.
//!
//! In the split the save goes through gateway-svc to review-svc, which finds the owners in accounts-svc's directory and
//! asks authz-svc for their right over its edges. review-svc's worker then asks lorehub-svc which rules MR2 touches,
//! and lorehub-svc reads `RevisionDiff` from the fake loreserver: MR2 and `main` both moved since T0, so it reads the
//! diff from the merge base. `review.get` answers the one rule touched, and `review.askOwners` crosses the gateway's
//! data-driven bind. Every call uses the server key: `review.setPathOwners` is outside the dev-client role.
//!
//! Not break-run: it needs a full run, which is the owner's gate. By its assertions it catches a save that never
//! reaches the directory, a worker that does not run or cannot read the diff, an answer that takes the 3-way diff for
//! an empty one, a gate that does not read the answer and a rule no change matches named in it.

use std::time::{Duration, Instant};

use anyhow::Result;
use reviewapi::{NOT_ASKED_REVIEWER, OWNERS_KNOWN, RULE_WAITING};
use serde_json::json;

use crate::review_schema_checks::{server_call, ReviewContext};
use crate::{Ctx, Proof};

/// The file MR2 changes in the fake loreserver.
pub(super) const CHANGED: &str = "Content/Maps/Splitproof.umap";
const MAPS: &str = "Content/Maps/";
/// How long the pass waits for review's worker: a few of its polls, with room.
const WAIT: Duration = Duration::from_secs(45);

/// `[RV22]`, after `[RV13]`, where B asked for changes on MR2, so B is a reviewer.
pub(super) async fn assertions(ctx: &Ctx, p: &mut Proof, front: &str, tag: &str, r: &ReviewContext<'_>) -> Result<()> {
    let a = Some(r.a.token.as_str());
    let request = format!("/review/merge-requests/{}", r.mr2);
    let (save_code, saved) = server_call(
        ctx,
        front,
        a,
        &format!("/review/repositories/{}/path-owners", r.repo),
        json!({ "rules": [
            { "pattern": MAPS, "owners": [r.b.handle] },
            { "pattern": "Docs/", "owners": [r.a.handle] },
        ], "revision": 0 }),
    )
    .await?;

    let get = json!({ "cursor": "", "limit": 0 });
    let deadline = Instant::now() + WAIT;
    let (get_code, view) = loop {
        let (code, view) = server_call(ctx, front, a, &format!("{request}/get"), get.clone()).await?;
        if view["code_owners"]["state"] == OWNERS_KNOWN || Instant::now() >= deadline {
            break (code, view);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let line = format!(
        "waiting for a code owner of {MAPS} to approve the current head: {}",
        r.b.handle
    );
    let blockers = &view["merge_blockers"];
    let waits = blockers.as_array().into_iter().flatten().any(|l| l == line.as_str());
    let (ask_code, asked) = server_call(ctx, front, a, &format!("{request}/ask-owners"), json!({})).await?;
    p.check(
        &format!("[RV22{tag}] a code owners list saved -> 200 at revision 1; review.get of MR2 comes to name the one rule its diff from the merge base touches, with B as the owner it waits for; review.askOwners -> 200 and asks nobody, since B is a reviewer"),
        save_code == 200
            && saved["revision"] == json!(1)
            && get_code == 200
            && view["merge_allowed"] == json!(false)
            && view["review_blocked"] == json!(true)
            && waits
            && view["code_owners"]
                == json!({
                    "state": OWNERS_KNOWN, "awaited": true, "lifted": "",
                    "rules": [{
                        "pattern": MAPS, "state": RULE_WAITING, "count": 1, "example": CHANGED,
                        "owners": [{
                            "handle": r.b.handle, "author": false, "reviewer": true, "approved": false, "may_review": true,
                        }],
                    }],
                })
            && ask_code == 200
            && asked == json!({ "asked": [], "not_asked": [{ "handle": r.b.handle, "reason": NOT_ASKED_REVIEWER }] }),
        format!(
            "save={save_code} {saved} get={get_code} owners={} blockers={blockers} ask={ask_code} {asked}",
            view["code_owners"]
        ),
    );
    Ok(())
}
