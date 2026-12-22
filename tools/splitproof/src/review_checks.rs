//! `[RV1]`-`[RV11]` and `[RV18]` (tag `m` in the monolith): review's merge requests (review-module step 10h), their
//! inbox rows (review-notifications step 11e), the cross-repository list, open counts, edit and comment
//! side (lore-portal-review step 14a), and `[DL16]`: review's purge of a deleted user.
//!
//! The at-risk path is the split's crossings. Every op goes through gateway-svc's front door
//! Remote to review-svc, which asks authz-svc for `read` on the repository, accounts-svc's
//! directory for handles and lorehub-svc's `lorehubapi::Revisions` for branch heads, each over its
//! edge; lorehub-svc reads the [`FakeLore`] loreserver with the bridge's service token. Merged
//! detection is four processes: lorehub-svc's bridge sees the target move in the fake and emits
//! `lorehub.branch_pushed` on the durable plane, review-svc's delivery queues a merge check, its
//! worker asks lorehub-svc's `merged_heads`, whose ancestry walk reads the fake's `RevisionList`
//! and decodes the blake3-checked state headers, and review-svc marks the request merged with
//! `review.merged`. The monolith runs the same pass in-process.
//!
//! - [RV1] two users with lorehub's creator role on a repository the bridge has reconciled: the
//!   author opens MR1 (feature -> main, the other user its reviewer) and MR2 (other -> main)
//!   -> 201 each; the rows hold the heads the fake answers over `BranchGet` (source head S1 or
//!   S2, base head T0), MR1's reviewer is requested, two `review.opened`, and the fake saw
//!   `BranchGet` for the repository with a bearer.
//! - [RV2] the reviewer comments on a file at S1 -> 201, the `review.comments` row with the
//!   reviewer's handle snapshot, one `review.commented` naming the comment.
//! - [RV3] the reviewer approves with a body -> 200 `approved`, the reviewer row approved, one
//!   `review.reviewed` and still one `review.commented` (the body is not a second comment
//!   event); the author's `get` answers MR1 open with 1 approval and both comments.
//! - [RV4] the author closes and reopens MR2 -> 200 `closed`, then 200 `open`, the row open
//!   again, one `review.closed` and one `review.reopened` naming MR2.
//! - [RV5] once the merge checks RV1's creates queued are done (each read main at T0), the fake's
//!   main moves T0 -> M, a merge revision with parents [T0, S1] -> one `lorehub.branch_pushed`,
//!   review-svc's `review.branch-pushed.v1` cursor at or past it, then exactly one
//!   `review.merged` naming MR1 (source head S1, target head M), MR1 merged with `merged_at` set, MR2 still open, the fake saw
//!   `RevisionList` with a bearer, and the author's `get` through the front door answers MR1 merged. MR2's source
//!   head S2 is a decoy by construction: a child of T0 that no merge reached, a candidate in the
//!   same `merged_heads` call as S1, so a walk that marked every candidate, or one that took page
//!   membership for ancestry, turns RV5 red on MR2. A walk that read past `stop_at` T0 would not:
//!   T0 has no parents; `modules/lorehub/src/tests/revisions.rs` `the_walk_stops_at_stop_at` covers
//!   that. The drain before the move makes the delivery the only route to a merge: without it a
//!   create-queued source re-check still pending at the move would read main at M, walk and mark
//!   MR1 merged with no `lorehub.branch_pushed` delivery at all. The cursor only records which leg
//!   failed (no delivery vs. a handler that did nothing); `merged` already implies it.
//! - [RV6] notifications' `notifications.review-opened.v1` cursor at or past MR1's `review.opened`
//!   (in the split notifications-svc pulls review-svc's event off the shared log), then the
//!   reviewer's `/notifications/list` through the front door holds exactly one
//!   `review.requested` row: subject MR1, the author's handle, the repository, MR1's title.
//! - [RV7] the author comments on MR2 mentioning the reviewer by handle -> 201, the
//!   `review.commented` naming the reviewer in `mentioned_ids`, its delivery cursor at or past
//!   it; the reviewer's list holds exactly one MR2 row, `review.mentioned` with the author's
//!   handle and the comment, and the author's list none for MR2. The author is MR2's author, so
//!   the comment's fan names them as a participant by construction and only the actor rule keeps
//!   their inbox clean; their `review.commented` row for RV2's comment on MR1 shows the list read
//!   is the inbox the deliveries write. Both checks wait on the cursor, not on a row appearing: a
//!   delivery commits its rows in the transaction that moves it, so the counts are final.
//! - [RV8] a second repository only B reads (never registered with lorehub, its grant and one open
//!   merge request by B seeded by SQL): `review.list` with no repository answers A MR1 and MR2 with
//!   counts open 1, merged 1 and nothing of that repository, B all three with open 2, merged 1. B's
//!   answer shows the seeded row is live, so A's is the readability filter and not a fixture no read
//!   sees.
//! - [RV9] `review.openCounts` for both repositories: A's answer holds only the pass's repository
//!   (open 1: MR2), B's both with one open each.
//! - [RV10] the author edits MR2's title and description -> 200 with both; B, a reader and MR1's
//!   reviewer, edits MR2 -> 403; B's `get` reads back the author's title and description.
//! - [RV11] B comments on MR2's line 3 on side `old` -> 201; `review.comments` holds `new` for
//!   RV2's comment and `old` for this one, and the author's `get` of each merge request reads it back.
//! - [RV18] (`review_watch_checks.rs`) B watches the repository once lorehub's `lorehub.review-opened.v1`
//!   cursor passed RV1's two merge requests and before RV5's move, which is on its
//!   default branch, and gets one `repository.pushed` inbox row; A, who does not watch, none.
//! - [RV0] / [RV0m] report a fault no check records: a refused fixture write or a failed read.
//!
//! The revisions are built here with Lore's state header (restated from
//! `modules/lorehub/src/ancestry.rs`, so a decoder that drifts from Lore's layout fails RV5) and
//! signed with blake3 as Lore signs them. The pass deletes its merge requests, merge checks,
//! grants and repository (nothing is emitted) and forgets it in the fake, whether or not it
//! completed; a repository an earlier, crashed run left behind is deleted first, by its name
//! prefix, and the review rows and grant of an unregistered RV8 repository it left are swept by
//! their title, `UNREAD_TITLE` (that repository has no `lorehub.repositories` row to find).
//!
//! Break run (a full splitproof run, then reverted; 2026-12-02, step 10h; the green run had every
//! [RV] and [DL16] check green, 442 passed, 36 failed, all expected, no new or stale red):
//! - the `review.merged` `bus.emit_tx` in `mark_merged` (`modules/review/src/merge_checks.rs`)
//!   made a no-op: RV5 and RV5m red (`merged=[]` with MR1's row `merged` and MR2 open, one
//!   `lorehub.branch_pushed`); RV1-RV4 and DL16 in both topologies green; 440 passed, 38 failed: 36
//!   expected, 2 new, 0 stale.
//! - (2026-12-03, after the drain and the delivery cursor were added; its green run 442 passed, 36
//!   failed, all expected) the push delivery `on_branch_pushed` made a no-op, so `track_push_tx`
//!   queues no target check: RV5 and RV5m red (`delivered=1 merged=[]`, MR1 still `open`,
//!   `revision_lists=0`); RV1-RV4 and DL16 in both topologies green; 440 passed, 38 failed: 36
//!   expected, 2 new, 0 stale. Without the drain a create-queued check could still mark MR1 merged
//!   here.
//! - (2026-12-08, step 11e; its green run 446 passed, 36 failed, all expected) notifications'
//!   `review.opened` and `review.commented` handlers in `modules/notifications/src/lib.rs` each fed
//!   `deliver_fan` an empty `Fan`: RV6, RV7, RV6m and RV7m red (cursors delivered=1, the reviewer's
//!   inbox only its starter `wallet.credit`, the author's without RV2's `review.commented`); RV1-RV5
//!   and DL16 in both topologies green; 442 passed, 40 failed: 36 expected, 4 new, 0 stale.
//! - (2026-12-11, lore-portal-review step 14a; its green run 464 passed, 38 failed: 36 expected and
//!   LU6/LU6m, fixed in step 14b) four breaks in one run, each red only in its own tag: the
//!   no-repository `list` branch in `modules/review/src/service.rs` answering `None` (no readable
//!   filter): RV8 and RV8m red (A's counts open 2); `open_counts` without `asked.retain`: RV9 and
//!   RV9m red (A's answer held both repositories); `edit`'s author check off: RV10 and RV10m red
//!   (B's edit 200); `insert_comment` in `modules/review/src/store.rs` binding `""` for the side:
//!   RV11 and RV11m red (side `""`); 456 passed, 46 failed: 36 expected, 10 new, 0 stale.
//!
//! Not break-run, each by its assertion: RV1 catches a create that fails the crossing, stores
//! heads other than S1/S2 and T0, drops the named reviewer or skips `review.opened` (that `open`
//! reads the heads from `branch_head` and not from `lorehub.branch_heads` is a unit test,
//! `modules/review/src/tests.rs`; here the merge-check worker's `BranchGet` calls count too); RV2 a comment without the directory's handle snapshot or its
//! `review.commented`; RV3 an approve that leaves the reviewer row `requested`, skips
//! `review.reviewed`, also emits its body as a second `review.commented`, or a `get` that
//! miscounts approvals or comments; RV4 a close or reopen that leaves the row's state or skips
//! `review.closed` / `review.reopened`.

use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use authzapi::CREATOR_ROLE;
use reqwest::Method;
use reviewapi::{REVIEWER_APPROVED, REVIEWER_REQUESTED, STATE_CLOSED, STATE_MERGED, STATE_OPEN, VERDICT_APPROVE};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::{events, hex, id, poll_events, wire_branch, FakeLore, Repo};
use crate::{cursor_at_or_past, friends_call, friends_user, inbox_page, pass_nonce, Ctx, FriendUser, Proof};

/// The authz kind of a Lore repository, whose `read` every review op needs.
const KIND: &str = "lorehub";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-review-";
/// The title of the merge request seeded in [`unread_repository`], by which the next run finds
/// one an earlier, crashed run left behind.
const UNREAD_TITLE: &str = "splitproof unreadable";
/// How long a database read waits for a merge request to reach a state.
const WAIT: Duration = Duration::from_secs(45);

/// Lore's `StateData` header, restated from `modules/lorehub/src/ancestry.rs`: the state's size, its
/// magic and a format the walk reads, little-endian; `parent[0]` and `parent[1]` follow the
/// 32-byte header.
const STATE_SIZE: usize = 320;
const STATE_MAGIC: u32 = 0xD37A_208E;
const STATE_FORMAT: u32 = 1;
const PARENTS_AT: usize = 32;
/// No revision: a first revision's parents, the `parent[1]` of one that merged nothing.
pub(super) const NONE: [u8; 32] = [0; 32];

/// A revision `(signature, state)` with `parents`, its signature the blake3 of its state as Lore
/// signs it; `salt` fills the state past the parents, so two revisions with one parent differ.
pub(super) fn revision(parents: [&[u8]; 2], salt: &str) -> (Vec<u8>, Vec<u8>) {
    let mut state = vec![0u8; STATE_SIZE];
    state[..4].copy_from_slice(&STATE_MAGIC.to_le_bytes());
    state[4..8].copy_from_slice(&STATE_FORMAT.to_le_bytes());
    for (i, parent) in parents.into_iter().enumerate() {
        let at = PARENTS_AT + 32 * i;
        state[at..at + 32].copy_from_slice(parent);
    }
    let salt_at = PARENTS_AT + 64;
    state[salt_at..salt_at + 32].copy_from_slice(&Sha256::digest(salt.as_bytes()));
    (blake3::hash(&state).as_bytes().to_vec(), state)
}

fn text<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

/// `[RV1{tag}]`-`[RV11{tag}]` through `front`, the fake answering lorehub's reads. A fault is ONE
/// named failing check, `[RV0{tag}]`.
pub(super) async fn assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, fake: &FakeLore, front: &str, tag: &str) {
    let nonce = pass_nonce(tag);
    let repository = id(&format!("rv-repo-{nonce}"));
    let outcome = checks(ctx, pool, p, fake, front, &nonce, &repository, tag).await;
    fake.forget(&repository);
    let cleanup = match cleanup(pool, &repository).await {
        Ok(()) => cleanup_review(pool, &hex(&unread_repository(&nonce))).await,
        failed => failed,
    };
    if let Err(e) = outcome.and(cleanup) {
        p.check(
            &format!("[RV0{tag}] the review pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

/// Deletes the repository's review rows and lorehub grants ([`cleanup_review`]), then the repository;
/// nothing is emitted.
async fn cleanup(pool: &PgPool, repository: &[u8]) -> Result<()> {
    cleanup_review(pool, &hex(repository)).await?;
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(repository)
        .execute(pool)
        .await
        .context("delete the pass's repository")?;
    Ok(())
}

/// Deletes repository `repo`'s merge requests (their reviewers, comments, timeline events and
/// viewed files by cascade), revision comments, merge checks and lorehub grants; nothing is emitted.
async fn cleanup_review(pool: &PgPool, repo: &str) -> Result<()> {
    for sql in [
        "DELETE FROM review.merge_requests WHERE repository = $1",
        "DELETE FROM review.revision_comments WHERE repository = $1",
        "DELETE FROM review.merge_checks WHERE repository = $1",
        "DELETE FROM authz.grants WHERE kind = 'lorehub' AND resource = $1",
    ] {
        sqlx::query(sql)
            .bind(repo)
            .execute(pool)
            .await
            .with_context(|| format!("clean up: {sql}"))?;
    }
    Ok(())
}

/// The `[RV8]`-`[RV9]` repository only B reads: never registered with lorehub (the bridge leaves it
/// alone), its one merge request seeded by SQL under [`UNREAD_TITLE`].
fn unread_repository(nonce: &str) -> Vec<u8> {
    id(&format!("rv-unread-{nonce}"))
}

/// `(state, source_head, base_head, author_id, merged_at set)` of one merge request.
async fn merge_request(pool: &PgPool, id: &str) -> Result<Option<(String, String, String, String, bool)>> {
    sqlx::query_as(
        "SELECT state, source_head, base_head, author_id, merged_at IS NOT NULL FROM review.merge_requests \
         WHERE id::text = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .context("read a merge request")
}

/// `(user_id, handle, state)` of a merge request's reviewers, in order.
async fn reviewers(pool: &PgPool, id: &str) -> Result<Vec<(String, String, String)>> {
    sqlx::query_as("SELECT user_id, handle, state FROM review.reviewers WHERE merge_request_id::text = $1 ORDER BY ord")
        .bind(id)
        .fetch_all(pool)
        .await
        .context("read a merge request's reviewers")
}

/// How many calls named `method` the fake answered for `repository` with a bearer.
fn calls(fake: &FakeLore, repository: &[u8], method: &str) -> usize {
    fake.seen(repository)
        .iter()
        .filter(|seen| seen.method == method && seen.bearer.is_some())
        .count()
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    fake: &FakeLore,
    front: &str,
    nonce: &str,
    repository: &[u8],
    tag: &str,
) -> Result<()> {
    let leftovers: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lorehub.repositories WHERE name LIKE $1")
        .bind(format!("{NAME_PREFIX}%"))
        .fetch_all(pool)
        .await
        .context("find a repository an earlier run left behind")?;
    for leftover in &leftovers {
        cleanup(pool, leftover).await?;
    }
    let unread_leftovers: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT repository FROM review.merge_requests WHERE title = $1")
            .bind(UNREAD_TITLE)
            .fetch_all(pool)
            .await
            .context("find an unreadable repository an earlier run left behind")?;
    for leftover in &unread_leftovers {
        cleanup_review(pool, leftover).await?;
    }
    let a = friends_user(ctx, front, &format!("rv-a-{nonce}@test.local"), &format!("RvA{nonce}")).await?;
    let b = friends_user(ctx, front, &format!("rv-b-{nonce}@test.local"), &format!("RvB{nonce}")).await?;
    let repo = hex(repository);
    let (main, feature, other) = (
        id(&format!("rv-main-{nonce}")),
        id(&format!("rv-feature-{nonce}")),
        id(&format!("rv-other-{nonce}")),
    );
    let t0 = revision([&NONE, &NONE], &format!("rv-t0-{nonce}"));
    let s1 = revision([&t0.0, &NONE], &format!("rv-s1-{nonce}"));
    let s2 = revision([&t0.0, &NONE], &format!("rv-s2-{nonce}"));
    let m = revision([&t0.0, &s1.0], &format!("rv-m-{nonce}"));

    // ---- fixtures: the fake's three branches, the registration and both users' grants -------
    fake.set(
        repository,
        Repo {
            branches: vec![
                wire_branch(&main, "main", &t0.0),
                wire_branch(&feature, "feature", &s1.0),
                wire_branch(&other, "other", &s2.0),
            ],
            revisions: vec![t0.clone(), s1.clone(), s2.clone()],
            ..Default::default()
        },
    );
    sqlx::query(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)",
    )
    .bind(repository)
    .bind(format!("{NAME_PREFIX}{nonce}"))
    .execute(pool)
    .await
    .context("register the pass's repository")?;
    for user in [&a, &b] {
        sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
             VALUES ($1, $2, 'user', $3::uuid::text, $4)",
        )
        .bind(KIND)
        .bind(&repo)
        .bind(&user.user_id)
        .bind(CREATOR_ROLE)
        .execute(pool)
        .await
        .context("grant a user lorehub's creator role on the repository")?;
    }
    // The bridge's first reconcile, so main's later move is a push and not a first sighting.
    let created = poll_events(pool, "lorehub.branch_created", &repo, 3).await?;
    if created.len() != 3 {
        bail!("the bridge reconciled {} of the repository's 3 branches", created.len());
    }

    // ---- [RV1] create, both heads read from the fake through lorehub ------------------------
    let create = |source: &[u8], title: &str, reviewers: Vec<String>| {
        json!({
            "repository": repo, "source_branch": hex(source), "target_branch": hex(&main), "title": title,
            "description": "opened by the split proof", "draft": 0, "labels": ["splitproof"], "reviewers": reviewers,
        })
    };
    let (mr1_code, mr1_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/review/merge-requests",
        Some(create(&feature, "Merge feature", vec![b.handle.clone()])),
    )
    .await?;
    let (mr2_code, mr2_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/review/merge-requests",
        Some(create(&other, "Merge other", vec![])),
    )
    .await?;
    let (mr1, mr2) = (text(&mr1_body, "/id").to_string(), text(&mr2_body, "/id").to_string());
    let mr1_row = merge_request(pool, &mr1).await?;
    let mr2_row = merge_request(pool, &mr2).await?;
    let mr1_reviewers = reviewers(pool, &mr1).await?;
    let opened = poll_events(pool, "review.opened", &repo, 2).await?;
    let opened_mr1 = opened.iter().find(|(_, e)| text(e, "/merge_request_id") == mr1);
    let branch_gets = calls(fake, repository, "BranchGet");
    let row = |source: &[u8]| {
        Some((
            STATE_OPEN.to_string(),
            hex(source),
            hex(&t0.0),
            a.user_id.clone(),
            false,
        ))
    };
    p.check(
        &format!("[RV1{tag}] the author opens two merge requests into main -> 201 each, rows with the source heads and base head the fake answers over BranchGet, the named reviewer requested, two review.opened, and lorehub read the heads with a bearer"),
        mr1_code == 201
            && mr2_code == 201
            && mr1_row == row(&s1.0)
            && mr2_row == row(&s2.0)
            && mr1_reviewers == vec![(b.user_id.clone(), b.handle.clone(), REVIEWER_REQUESTED.to_string())]
            && opened.len() == 2
            && opened_mr1.is_some_and(|(_, e)| text(e, "/author_handle") == a.handle && e["reviewer_ids"] == json!([b.user_id]))
            && branch_gets >= 4,
        format!("codes={mr1_code}/{mr2_code} mr1={mr1_row:?} mr2={mr2_row:?} reviewers={mr1_reviewers:?} opened={opened:?} branch_gets={branch_gets} body={mr1_body}"),
    );
    if mr1.is_empty() || mr2.is_empty() {
        bail!("no merge request to go on with: {mr1_body} {mr2_body}");
    }

    // ---- [RV2] a comment by the reviewer ---------------------------------------------------
    let (comment_code, comment_body) = friends_call(ctx, front, &b.token, Method::POST, &format!("/review/merge-requests/{mr1}/comments"),
        Some(json!({ "body": "Check the lighting here", "file": "Content/Maps/Splitproof.umap", "line": 7, "side": "new", "revision": hex(&s1.0), "thread_root": "" }))).await?;
    let comment = text(&comment_body, "/id").to_string();
    let comment_row: Option<(String, String, String, i64, String)> = sqlx::query_as(
        "SELECT author_id, author_handle, file, line, revision FROM review.comments WHERE id::text = $1 AND merge_request_id::text = $2",
    )
    .bind(&comment)
    .bind(&mr1)
    .fetch_optional(pool)
    .await
    .context("read the comment")?;
    let commented = poll_events(pool, "review.commented", &repo, 1).await?;
    p.check(
        &format!("[RV2{tag}] the reviewer comments on a file at S1 -> 201, the review.comments row with the reviewer's handle snapshot, one review.commented naming the comment"),
        comment_code == 201
            && comment_row
                == Some((b.user_id.clone(), b.handle.clone(), "Content/Maps/Splitproof.umap".to_string(), 7, hex(&s1.0)))
            && commented.len() == 1
            && text(&commented[0].1, "/comment_id") == comment
            && text(&commented[0].1, "/actor_handle") == b.handle,
        format!("code={comment_code} row={comment_row:?} commented={commented:?} body={comment_body}"),
    );

    // ---- [RV3] an approval with a body, then the author's read ---------------------------------
    let (review_code, review_body) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        &format!("/review/merge-requests/{mr1}/review"),
        Some(json!({ "verdict": VERDICT_APPROVE, "body": "Looks good" })),
    )
    .await?;
    let approved = reviewers(pool, &mr1).await?;
    let reviewed = poll_events(pool, "review.reviewed", &repo, 1).await?;
    let commented_after = events(pool, "review.commented", &repo).await?;
    let (get_code, view) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr1}/get"),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let view_comments = view["comments"].as_array().map_or(0, Vec::len);
    p.check(
        &format!("[RV3{tag}] the reviewer approves with a body -> 200 approved, the reviewer row approved, one review.reviewed and still one review.commented; the author's get answers MR1 open with 1 approval and both comments"),
        review_code == 200
            && text(&review_body, "/state") == REVIEWER_APPROVED
            && approved == vec![(b.user_id.clone(), b.handle.clone(), REVIEWER_APPROVED.to_string())]
            && reviewed.len() == 1
            && text(&reviewed[0].1, "/verdict") == VERDICT_APPROVE
            && text(&reviewed[0].1, "/actor_id") == b.user_id
            && commented_after.len() == 1
            && get_code == 200
            && text(&view, "/merge_request/state") == STATE_OPEN
            && view["approvals"] == json!(1)
            && view_comments == 2,
        format!("code={review_code} body={review_body} reviewers={approved:?} reviewed={reviewed:?} commented={} get={get_code} view={view}", commented_after.len()),
    );

    // ---- [RV4] close and reopen MR2 ------------------------------------------------------------
    let (close_code, close_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr2}/close"),
        None,
    )
    .await?;
    let closed_row = merge_request(pool, &mr2).await?.map(|row| row.0);
    let (reopen_code, reopen_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr2}/reopen"),
        None,
    )
    .await?;
    let reopened_row = merge_request(pool, &mr2).await?.map(|row| row.0);
    let closed = poll_events(pool, "review.closed", &repo, 1).await?;
    let reopened = poll_events(pool, "review.reopened", &repo, 1).await?;
    p.check(
        &format!("[RV4{tag}] the author closes and reopens MR2 -> 200 closed, then 200 open, the row open again, one review.closed and one review.reopened naming MR2"),
        close_code == 200
            && text(&close_body, "/state") == STATE_CLOSED
            && closed_row.as_deref() == Some(STATE_CLOSED)
            && reopen_code == 200
            && text(&reopen_body, "/state") == STATE_OPEN
            && reopened_row.as_deref() == Some(STATE_OPEN)
            && closed.len() == 1
            && text(&closed[0].1, "/merge_request_id") == mr2
            && reopened.len() == 1
            && text(&reopened[0].1, "/merge_request_id") == mr2,
        format!("close={close_code} {closed_row:?} reopen={reopen_code} {reopened_row:?} closed={closed:?} reopened={reopened:?}"),
    );

    // ---- [RV5] main moves to a merge of S1; S2 is the decoy -----------------------------------
    // The checks RV1's creates queued read main's head over BranchGet; one still pending once main
    // is at M would mark MR1 merged without the push delivery, so they finish against T0 first.
    let deadline = Instant::now() + WAIT;
    loop {
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM review.merge_checks WHERE repository = $1")
            .bind(&repo)
            .fetch_one(pool)
            .await
            .context("count the repository's pending merge checks")?;
        if pending == 0 {
            break;
        }
        if Instant::now() >= deadline {
            bail!("{pending} merge checks the creates queued still pending after {WAIT:?}");
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    // A review.opened lorehub takes later would queue B, by then a watcher, a notice of MR2.
    for (event_id, _) in &opened {
        if inbox_delivered(pool, "lorehub.review-opened.v1", event_id).await != 1 {
            bail!("lorehub.review-opened.v1 did not pass review.opened {event_id} within {WAIT:?}");
        }
    }
    let watched = crate::review_watch_checks::watch(ctx, front, &b, &repo).await?;
    fake.set(
        repository,
        Repo {
            default_branch: Some(main.clone()),
            branches: vec![
                wire_branch(&main, "main", &m.0),
                wire_branch(&feature, "feature", &s1.0),
                wire_branch(&other, "other", &s2.0),
            ],
            revisions: vec![t0.clone(), s1.clone(), s2.clone(), m.clone()],
            ..Default::default()
        },
    );
    let pushed = poll_events(pool, "lorehub.branch_pushed", &repo, 1).await?;
    let merged = poll_events(pool, "review.merged", &repo, 1).await?;
    let delivered = match pushed.first() {
        Some((event_id, _)) => cursor_at_or_past(pool, "review.branch-pushed.v1", event_id).await,
        None => 0,
    };
    let deadline = Instant::now() + WAIT;
    let mut mr1_merged = merge_request(pool, &mr1).await?;
    while mr1_merged.as_ref().is_some_and(|row| row.0 != STATE_MERGED) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
        mr1_merged = merge_request(pool, &mr1).await?;
    }
    let mr2_after = merge_request(pool, &mr2).await?.map(|row| row.0);
    let revision_lists = calls(fake, repository, "RevisionList");
    let (merged_get_code, merged_view) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr1}/get"),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    p.check(
        &format!("[RV5{tag}] the fake's main moves T0 -> M (parents T0, S1) -> one lorehub.branch_pushed delivered to review.branch-pushed.v1, exactly one review.merged naming MR1 (source S1, target head M), MR1 merged with merged_at, the decoy MR2 (S2) still open, lorehub walked RevisionList with a bearer, and get through the front door answers merged"),
        pushed.len() == 1
            && text(&pushed[0].1, "/head") == hex(&m.0)
            && delivered == 1
            && merged.len() == 1
            && text(&merged[0].1, "/merge_request_id") == mr1
            && text(&merged[0].1, "/source_head") == hex(&s1.0)
            && text(&merged[0].1, "/target_head") == hex(&m.0)
            && mr1_merged.as_ref().is_some_and(|row| row.0 == STATE_MERGED && row.4)
            && mr2_after.as_deref() == Some(STATE_OPEN)
            && revision_lists >= 1
            && merged_get_code == 200
            && text(&merged_view, "/merge_request/state") == STATE_MERGED,
        format!("pushed={pushed:?} delivered={delivered} merged={merged:?} mr1={mr1_merged:?} mr2={mr2_after:?} revision_lists={revision_lists} get={merged_get_code}"),
    );

    // ---- [RV6] review.opened -> B's inbox, read through the front door ------------------------
    // notifications pulls review's review.opened off the shared log (another process in the
    // split); once its cursor is at or past MR1's event, every row that event makes is there.
    let opened_delivered = match opened_mr1 {
        Some((event_id, _)) => inbox_delivered(pool, "notifications.review-opened.v1", event_id).await,
        None => 0,
    };
    let (b_code, b_rows) = inbox(ctx, front, &b).await?;
    let requested: Vec<&Row> = b_rows.iter().filter(|row| row.0 == "review.requested").collect();
    let want_requested = (
        "review.requested".to_string(),
        mr1.clone(),
        a.handle.clone(),
        repo.clone(),
        "Merge feature".to_string(),
        String::new(),
    );
    p.check(
        &format!("[RV6{tag}] MR1 opened (not a draft) naming B -> notifications delivered review.opened and B's /notifications/list holds exactly one review.requested row: subject MR1, A's handle, the repository, MR1's title"),
        opened_delivered == 1 && b_code == 200 && requested == vec![&want_requested],
        format!("delivered={opened_delivered} code={b_code} rows={b_rows:?}"),
    );

    let head = hex(&m.0);
    crate::review_watch_checks::assertions(ctx, pool, p, front, tag, (&a, &b), (&repo, &head, watched)).await?;

    // ---- [RV7] A mentions B in a comment on MR2 ---------------------------------------------
    // A is MR2's author, so the comment's fan names A as a participant: only the actor rule keeps
    // A's inbox free of it. B is no reviewer of MR2, so B's one row comes from the mention alone.
    let mention = format!("@{} can you check the lighting?", b.handle);
    let (mention_code, mention_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr2}/comments"),
        Some(json!({ "body": &mention, "file": "", "line": 0, "side": "", "revision": "", "thread_root": "" })),
    )
    .await?;
    let mention_comment = text(&mention_body, "/id").to_string();
    let commented_all = poll_events(pool, "review.commented", &repo, 2).await?;
    let mention_event = commented_all
        .iter()
        .find(|(_, e)| !mention_comment.is_empty() && text(e, "/comment_id") == mention_comment);
    let mention_delivered = match mention_event {
        Some((event_id, _)) => inbox_delivered(pool, "notifications.review-commented.v1", event_id).await,
        None => 0,
    };
    // B's RV2 comment on MR1 is the other review.commented; its row in A's inbox shows A's
    // inbox is read and delivered to, so A's empty MR2 list is not an unread inbox.
    let rv2_delivered = match commented.first() {
        Some((event_id, _)) => inbox_delivered(pool, "notifications.review-commented.v1", event_id).await,
        None => 0,
    };
    let (b_code, b_rows) = inbox(ctx, front, &b).await?;
    let (a_code, a_rows) = inbox(ctx, front, &a).await?;
    let b_on_mr2: Vec<&Row> = b_rows.iter().filter(|row| row.1 == mr2).collect();
    let a_on_mr2: Vec<&Row> = a_rows.iter().filter(|row| row.1 == mr2).collect();
    let a_commented_mr1 = a_rows
        .iter()
        .filter(|row| row.0 == "review.commented" && row.1 == mr1 && row.2 == b.handle)
        .count();
    let want_mentioned = (
        "review.mentioned".to_string(),
        mr2.clone(),
        a.handle.clone(),
        repo.clone(),
        "Merge other".to_string(),
        mention.clone(),
    );
    p.check(
        &format!("[RV7{tag}] A comments on MR2 mentioning B -> 201, notifications delivered the review.commented (mentioned_ids [B]); B's list holds exactly one MR2 row, review.mentioned with A's handle and the comment, and A's list none for MR2 (A, the author, is the actor) while it holds B's RV2 review.commented on MR1"),
        mention_code == 201
            && mention_event.is_some_and(|(_, e)| e["mentioned_ids"] == json!([b.user_id]))
            && mention_delivered == 1
            && rv2_delivered == 1
            && b_code == 200
            && b_on_mr2 == vec![&want_mentioned]
            && a_code == 200
            && a_on_mr2.is_empty()
            && a_commented_mr1 == 1,
        format!("code={mention_code} body={mention_body} event={mention_event:?} delivered={mention_delivered}/{rv2_delivered} b={b_code} {b_rows:?} a={a_code} {a_rows:?}"),
    );
    // ---- fixture: a repository only B reads, its one open merge request seeded by SQL ----------
    // A dropped readability filter would show A this merge request and count it; B's reads below
    // show it is live, so A's answers leave it out by the filter and not by a fixture no read sees.
    let unread = hex(&unread_repository(nonce));
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ($1, $2, 'user', $3::uuid::text, $4)",
    )
    .bind(KIND)
    .bind(&unread)
    .bind(&b.user_id)
    .bind(CREATOR_ROLE)
    .execute(pool)
    .await
    .context("grant B lorehub's creator role on the unreadable repository")?;
    let hidden: String = sqlx::query_scalar(
        "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, base_head, \
                 title, description, author_id, author_handle, state, draft, labels) \
         VALUES (gen_random_uuid(), $1, repeat('dd', 16), repeat('ee', 16), repeat('3', 64), repeat('4', 64), \
                 $2, '', $3::uuid::text, $4, 'open', false, '{}') \
         RETURNING id::text",
    )
    .bind(&unread)
    .bind(UNREAD_TITLE)
    .bind(&b.user_id)
    .bind(&b.handle)
    .fetch_one(pool)
    .await
    .context("seed the unreadable repository's merge request")?;

    // ---- [RV8] list across every readable repository ------------------------------------------
    let every_repository =
        || json!({ "repository": "", "state": "", "author_id": "", "reviewer_id": "", "cursor": "", "limit": 0 });
    let ids = |page: &Value| {
        let mut ids: Vec<String> = page["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| text(item, "/id").to_string())
            .collect();
        ids.sort();
        ids
    };
    let sorted = |mut ids: Vec<String>| {
        ids.sort();
        ids
    };
    let counts = |open: i64, merged: i64| json!({ "open": open, "draft": 0, "closed": 0, "merged": merged });
    let (a_list_code, a_list) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/review/merge-requests/list",
        Some(every_repository()),
    )
    .await?;
    let (b_list_code, b_list) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        "/review/merge-requests/list",
        Some(every_repository()),
    )
    .await?;
    p.check(
        &format!("[RV8{tag}] review.list with no repository: A, who reads only the pass's repository, gets MR1 and MR2 and counts open 1, merged 1, without the merge request of the repository only B reads; B's list holds all three and counts it"),
        a_list_code == 200
            && ids(&a_list) == sorted(vec![mr1.clone(), mr2.clone()])
            && a_list["counts"] == counts(1, 1)
            && b_list_code == 200
            && ids(&b_list) == sorted(vec![mr1.clone(), mr2.clone(), hidden.clone()])
            && b_list["counts"] == counts(2, 1),
        format!("a={a_list_code} {a_list} b={b_list_code} {b_list} hidden={hidden}"),
    );

    // ---- [RV9] open counts of a readable and an unreadable repository -------------------------
    let both = || json!({ "repositories": [&repo, &unread] });
    let count_pairs = |answer: &Value| {
        let mut pairs: Vec<(String, i64)> = answer
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| (text(row, "/repository").to_string(), row["open"].as_i64().unwrap_or(-1)))
            .collect();
        pairs.sort();
        pairs
    };
    let (a_counts_code, a_counts) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/review/merge-requests/open-counts",
        Some(both()),
    )
    .await?;
    let (b_counts_code, b_counts) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        "/review/merge-requests/open-counts",
        Some(both()),
    )
    .await?;
    let mut b_want = vec![(repo.clone(), 1), (unread.clone(), 1)];
    b_want.sort();
    p.check(
        &format!("[RV9{tag}] review.openCounts for the pass's repository and the one only B reads: A's answer holds only the pass's repository with MR2 open, B's both, one open each"),
        a_counts_code == 200
            && count_pairs(&a_counts) == vec![(repo.clone(), 1)]
            && b_counts_code == 200
            && count_pairs(&b_counts) == b_want,
        format!("a={a_counts_code} {a_counts} b={b_counts_code} {b_counts}"),
    );

    // ---- [RV10] the author edits MR2, another reader may not ----------------------------------
    let edit_path = format!("/review/merge-requests/{mr2}/edit");
    let (title, description) = (
        format!("Merge other, edited {nonce}"),
        "edited by the split proof".to_string(),
    );
    let (a_edit_code, a_edit) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &edit_path,
        Some(json!({ "title": &title, "description": &description })),
    )
    .await?;
    let (b_edit_code, b_edit) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        &edit_path,
        Some(json!({ "title": "taken over by B", "description": "B is no author" })),
    )
    .await?;
    let (edited_get_code, edited_view) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        &format!("/review/merge-requests/{mr2}/get"),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    p.check(
        &format!("[RV10{tag}] the author edits MR2's title and description -> 200 with both; B, MR1's reviewer, who reads the repository, edits MR2 -> 403; B's get reads back the author's title and description"),
        a_edit_code == 200
            && text(&a_edit, "/title") == title
            && text(&a_edit, "/description") == description
            && b_edit_code == 403
            && edited_get_code == 200
            && text(&edited_view, "/merge_request/title") == title
            && text(&edited_view, "/merge_request/description") == description,
        format!("a={a_edit_code} {a_edit} b={b_edit_code} {b_edit} get={edited_get_code} {edited_view}"),
    );

    // ---- [RV11] a comment's side is stored and read back --------------------------------------
    // RV2 commented on the new side; this one is on the old side, so a side the store dropped or
    // fixed to one value reads back wrong on one of them.
    let (old_code, old_body) = friends_call(ctx, front, &b.token, Method::POST, &format!("/review/merge-requests/{mr2}/comments"),
        Some(json!({ "body": "This line was removed", "file": "Content/Maps/Splitproof.umap", "line": 3, "side": "old", "revision": hex(&s2.0), "thread_root": "" }))).await?;
    let old_comment = text(&old_body, "/id").to_string();
    let side_of = |id: String| async move {
        sqlx::query_scalar::<_, String>("SELECT side FROM review.comments WHERE id::text = $1")
            .bind(id)
            .fetch_optional(pool)
            .await
            .context("read a comment's side")
    };
    let (new_side, old_side) = (side_of(comment.clone()).await?, side_of(old_comment.clone()).await?);
    let viewed_side = |view: &Value, id: &str| {
        view["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| text(c, "/id") == id)
            .map(|c| text(c, "/side").to_string())
    };
    let (mr1_get_code, mr1_view) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr1}/get"),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let (mr2_get_code, mr2_view) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/review/merge-requests/{mr2}/get"),
        Some(json!({ "cursor": "", "limit": 0 })),
    )
    .await?;
    let (new_read, old_read) = (viewed_side(&mr1_view, &comment), viewed_side(&mr2_view, &old_comment));
    p.check(
        &format!("[RV11{tag}] B comments on MR2's line 3 on side old -> 201; review.comments holds side new for RV2's comment and old for this one, and A's get of MR1 and MR2 reads each back"),
        old_code == 201
            && new_side.as_deref() == Some("new")
            && old_side.as_deref() == Some("old")
            && mr1_get_code == 200
            && mr2_get_code == 200
            && new_read.as_deref() == Some("new")
            && old_read.as_deref() == Some("old"),
        format!("code={old_code} body={old_body} stored={new_side:?}/{old_side:?} read={new_read:?}/{old_read:?} gets={mr1_get_code}/{mr2_get_code}"),
    );
    crate::review_schema_checks::assertions(
        ctx,
        p,
        front,
        tag,
        crate::review_schema_checks::ReviewContext {
            a: &a,
            b: &b,
            repo: &repo,
            unread: &unread,
            main_branch: &main,
            s1: &s1.0,
            s2: &s2.0,
            m: &m.0,
            mr1: &mr1,
            mr1_number: mr1_body["number"].as_i64().unwrap_or(0),
            mr2: &mr2,
            hidden_mr: &hidden,
            old_comment: &old_comment,
        },
    )
    .await?;
    Ok(())
}

/// `(kind, subject, actor_handle, repository, title, body)` of one inbox row.
pub(super) type Row = (String, String, String, String, String, String);

/// Every row of `user`'s inbox, read as that user through `front`'s `/notifications/list`
/// (one page: the pass's users hold a handful of rows), with the status.
pub(super) async fn inbox(ctx: &Ctx, front: &str, user: &FriendUser) -> Result<(u16, Vec<Row>)> {
    let (code, items, _) = inbox_page(ctx, front, &user.token, "", 50).await?;
    let field = |item: &Value, key: &str| item[key].as_str().unwrap_or_default().to_string();
    let rows = items
        .iter()
        .map(|item| {
            (
                field(item, "kind"),
                field(item, "subject"),
                field(item, "actor_handle"),
                field(item, "repository"),
                field(item, "title"),
                field(item, "body"),
            )
        })
        .collect();
    Ok((code, rows))
}

/// 1 once the `subscription_id` cursor (notifications' or lorehub's) is at or past `event_id`, else what
/// [`cursor_at_or_past`] answers after [`WAIT`]. A delivery commits its inbox rows in the
/// transaction that moves the cursor, so a 1 means every row of that event is readable.
pub(super) async fn inbox_delivered(pool: &PgPool, subscription_id: &str, event_id: &str) -> i64 {
    let deadline = Instant::now() + WAIT;
    loop {
        let at = cursor_at_or_past(pool, subscription_id, event_id).await;
        if at == 1 || Instant::now() >= deadline {
            return at;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The `[DL16]` fixture, seeded by SQL BEFORE the delete in a repository of this pass: `s`
/// (deleted) authors one merge request and `t` (the survivor) another; on `t`'s, `s` and `t`
/// each comment and mark a file viewed, and `s` is an approved reviewer. Returns the repository.
pub(super) async fn seed_purge(pool: &PgPool, s: &FriendUser, t: &FriendUser, tag: &str) -> Result<String> {
    let repo = hex(&id(&format!("dl-review-{}", pass_nonce(tag))));
    let mut tx = pool.begin().await?;
    let mut ids = Vec::new();
    for (user, source) in [(s, "aa"), (t, "bb")] {
        let id: String = sqlx::query_scalar(
            "INSERT INTO review.merge_requests (id, repository, source_branch, target_branch, source_head, base_head, \
                     title, description, author_id, author_handle, state, draft, labels) \
             VALUES (gen_random_uuid(), $1, repeat($2, 16), repeat('cc', 16), repeat('1', 64), repeat('2', 64), \
                     'purge fixture', '', $3::uuid::text, $4, 'open', false, '{}') \
             RETURNING id::text",
        )
        .bind(&repo)
        .bind(source)
        .bind(&user.user_id)
        .bind(&user.handle)
        .fetch_one(&mut *tx)
        .await
        .context("seed a review purge merge request")?;
        ids.push(id);
    }
    let survivor = &ids[1];
    for user in [s, t] {
        sqlx::query(
            "INSERT INTO review.comments (id, merge_request_id, author_id, author_handle, body, file, line, revision) \
             VALUES (gen_random_uuid(), $1::uuid, $2::uuid::text, $3, 'purge fixture', '', 0, '')",
        )
        .bind(survivor)
        .bind(&user.user_id)
        .bind(&user.handle)
        .execute(&mut *tx)
        .await
        .context("seed a review purge comment")?;
        sqlx::query(
            "INSERT INTO review.viewed_files (merge_request_id, user_id, file, revision) \
             VALUES ($1::uuid, $2::uuid::text, 'Content/Fixture.umap', repeat('1', 64))",
        )
        .bind(survivor)
        .bind(&user.user_id)
        .execute(&mut *tx)
        .await
        .context("seed a review purge viewed file")?;
    }
    sqlx::query(
        "INSERT INTO review.reviewers (merge_request_id, user_id, handle, state, ord) \
         VALUES ($1::uuid, $2::uuid::text, $3, 'approved', 0)",
    )
    .bind(survivor)
    .bind(&s.user_id)
    .bind(&s.handle)
    .execute(&mut *tx)
    .await
    .context("seed a review purge reviewer")?;
    tx.commit().await?;
    Ok(repo)
}

/// `[DL16]`: `s`'s merge request and viewed file gone, `s`'s comment and reviewer row on `t`'s
/// merge request kept with the handle cleared, `t`'s rows untouched, the tombstone planted and
/// swept, and both cursors at or past the event that drove them. Deletes the fixture.
pub(super) async fn check_purge(
    pool: &PgPool,
    p: &mut Proof,
    (s, t): (&FriendUser, &FriendUser),
    repo: &str,
    (planted, swept): (bool, bool),
    (deleted, fire): (&str, &str),
    tag: &str,
) -> Result<()> {
    let authored: Vec<(String, i64)> = sqlx::query_as(
        "SELECT author_id, count(*) FROM review.merge_requests WHERE repository = $1 GROUP BY author_id ORDER BY author_id",
    )
    .bind(repo)
    .fetch_all(pool)
    .await
    .context("count the purge fixture's merge requests")?;
    let mut handles: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT 'comment', c.author_id, c.author_handle FROM review.comments c JOIN review.merge_requests m ON m.id = c.merge_request_id \
          WHERE m.repository = $1 \
         UNION ALL SELECT 'reviewer', r.user_id, r.handle FROM review.reviewers r JOIN review.merge_requests m ON m.id = r.merge_request_id \
          WHERE m.repository = $1 \
         UNION ALL SELECT 'viewed', v.user_id, v.file FROM review.viewed_files v JOIN review.merge_requests m ON m.id = v.merge_request_id \
          WHERE m.repository = $1",
    )
    .bind(repo)
    .fetch_all(pool)
    .await
    .context("read the purge fixture's rows")?;
    handles.sort();
    let tomb = cursor_at_or_past(pool, "review.user-deleted.v1", deleted).await;
    let sweep = cursor_at_or_past(pool, "review.purge-on-scheduler.v1", fire).await;
    let canonical = |id: &str| id.to_lowercase();
    let (sid, tid) = (canonical(&s.user_id), canonical(&t.user_id));
    let mut want = vec![
        ("comment".to_string(), sid.clone(), String::new()),
        ("comment".to_string(), tid.clone(), t.handle.clone()),
        ("reviewer".to_string(), sid.clone(), String::new()),
        ("viewed".to_string(), tid.clone(), "Content/Fixture.umap".to_string()),
    ];
    want.sort();
    p.check(
        &format!("[DL16{tag}] review: the subject's merge request and viewed file gone, the subject's comment and reviewer row on the survivor's merge request kept with the handle cleared, the survivor's rows untouched, both cursors advanced"),
        authored == vec![(tid.clone(), 1)] && handles == want && planted && swept && tomb == 1 && sweep == 1,
        format!("authored={authored:?} rows={handles:?} planted={planted} swept={swept} tomb={tomb} sweep={sweep} repository={repo}"),
    );
    sqlx::query("DELETE FROM review.merge_requests WHERE repository = $1")
        .bind(repo)
        .execute(pool)
        .await
        .context("delete the purge fixture")?;
    Ok(())
}
