//! `[TR7]` and `[TR8]`: cross-process tracker bridge & purge proofs.
//!
//! - `[TR7{tag}]`: `FakeLore` -> `lorehub-svc` -> `tracker-svc` (`lorehub.branch_pushed`,
//!   `tracker.commits`, `lore-revision` `implemented-by` links, F3 plan step union, and
//!   `on_default_branch` closing intent crossing `tracker-svc` -> `authz-svc`).
//! - `[TR8{tag}]`: `accounts-svc` + `scheduler-svc` -> `tracker-svc` (`user.deleted` tombstone,
//!   `scheduler.fired{user-purge}` sweep clearing `owner` / setting `on_behalf_of_deleted`, and
//!   `tracker.itemHistory` rendering `"a deleted user"`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use authzapi::CREATOR_ROLE;
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::{
    encode_lore_metadata_v1, hex, id, poll_events, wire_branch, FakeLore, Repo,
};
use crate::review_checks::{revision, NONE};
use crate::tracker_checks::{
    accounts_call, poll_wait, str_of, tracker_call, tracker_public_call, SeededUser, WAIT,
};
use crate::{
    accounts_me, cursor_at_or_past, first_purge_fire_after, friends_call, poll_count, poll_swept,
    register_capture, Ctx, Proof,
};

pub(super) struct BridgeCleanup {
    pub(super) repository: Option<Vec<u8>>,
    pub(super) repo_hex: Option<String>,
    pub(super) victim_user_id: Option<String>,
    pub(super) victim_handle: Option<String>,
}

impl BridgeCleanup {
    pub(super) fn empty() -> Self {
        Self {
            repository: None,
            repo_hex: None,
            victim_user_id: None,
            victim_handle: None,
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    lore: &FakeLore,
    front: &str,
    tag: &str,
    nonce: &str,
    tracker_key: &str,
    portal_key: &str,
    admin: &SeededUser,
    pub_id: &str,
    pub_key: &str,
    item_type: &str,
    plan_slug: &str,
    step_key: &str,
    step_item_id: &str,
    cleanup: &mut BridgeCleanup,
) -> Result<()> {
    tr7_commit_bridge(
        ctx,
        pool,
        p,
        lore,
        front,
        tag,
        nonce,
        tracker_key,
        portal_key,
        admin,
        pub_id,
        pub_key,
        plan_slug,
        step_key,
        step_item_id,
        cleanup,
    )
    .await?;

    tr8_user_purge(
        ctx,
        pool,
        p,
        front,
        tag,
        nonce,
        tracker_key,
        admin,
        pub_id,
        item_type,
        cleanup,
    )
    .await?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn tr7_commit_bridge(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    lore: &FakeLore,
    front: &str,
    tag: &str,
    nonce: &str,
    tracker_key: &str,
    portal_key: &str,
    admin: &SeededUser,
    pub_id: &str,
    pub_key: &str,
    plan_slug: &str,
    step_key: &str,
    step_item_id: &str,
    cleanup: &mut BridgeCleanup,
) -> Result<()> {
    // Wait until tracker-svc's AfterRegistration commit-links cursors exist and are active before
    // emitting any branch push, closing the startup/registration race.
    let subs_ready = poll_wait(WAIT, || async {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM asyncevents.subscriptions \
             WHERE subscription_id = ANY($1) AND state = 'active'",
        )
        .bind(vec![
            "tracker.commit-links-pushed.v1",
            "tracker.commit-links-created.v1",
        ])
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        Ok(count == 2)
    })
    .await?;
    if !subs_ready {
        bail!("tracker.commit-links-* subscriptions did not become active in time");
    }

    let repository = id(&format!("tr-repo-{nonce}"));
    let repo_hex = hex(&repository);
    cleanup.repository = Some(repository.clone());
    cleanup.repo_hex = Some(repo_hex.clone());

    let branch = id(&format!("tr-main-{nonce}"));
    let r0 = revision([&NONE, &NONE], &format!("tr-r0-{nonce}"));
    lore.set(
        &repository,
        Repo {
            branches: vec![wire_branch(&branch, "main", &r0.0)],
            revisions: vec![r0.clone()],
            default_branch: Some(branch.clone()),
            ..Default::default()
        },
    );
    sqlx::query(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted) \
         VALUES ($1, $2, 'splitproof', true)",
    )
    .bind(&repository)
    .bind(format!("splitproof-tracker-{nonce}"))
    .execute(pool)
    .await
    .context("seed lorehub repository for [TR7]")?;

    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ('lorehub', $1, 'user', $2::uuid::text, $3)",
    )
    .bind(&repo_hex)
    .bind(&admin.user_id)
    .bind(CREATOR_ROLE)
    .execute(pool)
    .await
    .context("grant admin lorehub creator role for [TR7]")?;

    // Wait for both the initial branch_created reconcile and the NotificationService::subscribe
    // stream before updating the fake with the closing commit.
    let created = poll_events(pool, "lorehub.branch_created", &repo_hex, 1).await?;
    let subscribed = poll_wait(WAIT, || async { Ok(lore.has_subscriber(&repository)) }).await?;
    if created.len() != 1 || !subscribed {
        bail!(
            "initial lorehub reconcile/subscription did not settle: created={} subscribed={subscribed}",
            created.len()
        );
    }

    let (link_repo_code, link_repo_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/repository"),
        json!({ "repository": repo_hex, "shown_repository": "" }),
    )
    .await?;
    let (by_repo_code, by_repo_body) = tracker_public_call(
        ctx,
        front,
        portal_key,
        "/tracker/public/projects/by-repository",
        json!({ "repository": repo_hex }),
    )
    .await?;
    if link_repo_code != 204 {
        bail!("setRepository failed: {link_repo_code} {link_repo_body}");
    }

    let commit_msg = format!(
        "feat(test): finish ({plan_slug} step 1)\n\nFixes {step_key}\n\nTask: {step_key}\nCo-Authored-By: Claude <claude@anthropic.com>\n"
    );
    let (meta_hash, meta_payload) = encode_lore_metadata_v1(
        &commit_msg,
        &admin.handle,
        &admin.handle,
        1_765_750_000_000,
    );
    let r1 = revision([&r0.0, &NONE], &format!("tr-r1-{nonce}"));
    let r1_hex = hex(&r1.0);
    let rev_ref = format!("{repo_hex}:{r1_hex}");

    let mut revision_metadata = HashMap::new();
    revision_metadata.insert(r1.0.clone(), meta_hash);
    let mut metadata_blobs = HashMap::new();
    metadata_blobs.insert(meta_hash, meta_payload);

    lore.set(
        &repository,
        Repo {
            branches: vec![wire_branch(&branch, "main", &r1.0)],
            revisions: vec![r0, r1.clone()],
            revision_metadata,
            metadata_blobs,
            default_branch: Some(branch.clone()),
            ..Default::default()
        },
    );
    lore.notify_push(&repository, &branch, &r1.0, &admin.user_id);

    type CommitRow = (String, Option<String>, Option<String>, Option<String>, bool);
    let deadline = Instant::now() + WAIT;
    let mut commit_row: Option<CommitRow> = None;
    let mut link_row: Option<(String, String)> = None;
    let mut item_state: Option<String> = None;
    while Instant::now() < deadline {
        commit_row = sqlx::query_as(
            "SELECT pushed_by::text, task_key, plan, step, metadata_read \
             FROM tracker.commits WHERE repository = $1 AND signature = $2",
        )
        .bind(&repo_hex)
        .bind(&r1_hex)
        .fetch_optional(pool)
        .await?;
        link_row = sqlx::query_as(
            "SELECT kind, source FROM tracker.links \
             WHERE from_kind = 'item' AND from_id = $1 AND to_kind = 'lore-revision' AND to_id = $2",
        )
        .bind(step_item_id)
        .bind(&rev_ref)
        .fetch_optional(pool)
        .await?;
        item_state = sqlx::query_scalar("SELECT state FROM tracker.items WHERE id::text = $1")
            .bind(step_item_id)
            .fetch_optional(pool)
            .await?;
        if commit_row.is_some() && link_row.is_some() && item_state.as_deref() == Some("done") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    let (commits_code, commits_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        "/tracker/commits",
        json!({
            "project": pub_id,
            "pushed_by": "",
            "model": "",
            "agent_type": "",
            "kind": "",
            "task": "",
            "item": "",
            "repository": "",
            "plan": plan_slug,
            "cursor": "",
            "limit": 10,
        }),
    )
    .await?;
    let commits_ok = commits_body
        .get("commits")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|c| {
                str_of(c, "signature") == r1_hex
                    && c.get("pushed_by").and_then(Value::as_str) == Some(admin.user_id.as_str())
                    && c.get("task_key").and_then(Value::as_str) == Some(step_key)
                    && c.get("plan").and_then(Value::as_str) == Some(plan_slug)
                    && c.get("step").and_then(Value::as_str) == Some("1")
            })
        });

    let (doc_code, doc_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/documents/get"),
        json!({ "slug": plan_slug }),
    )
    .await?;
    let doc_has_commit = doc_body
        .get("commits")
        .and_then(Value::as_array)
        .is_some_and(|arr| arr.iter().any(|c| str_of(c, "signature") == r1_hex));
    let doc_step_done = doc_body
        .get("steps")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter()
                .any(|s| str_of(s, "key") == step_key && str_of(s, "state") == "done")
        });

    let (step_get_code, step_get_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        &format!("/tracker/items/{step_key}/get"),
        json!({}),
    )
    .await?;
    let step_has_rev_link = step_get_body
        .get("links")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|l| {
                str_of(l, "kind") == "implemented-by"
                    && str_of(l, "to_kind") == "lore-revision"
                    && str_of(l, "to") == rev_ref
            })
        });

    p.check(
        &format!(
            "[TR7{tag}] lorehub-svc -> tracker-svc commit bridge: lore-revision link, tracker.commits, F3 plan step union & closing intent -> done"
        ),
        by_repo_code == 200
            && str_of(&by_repo_body, "key") == pub_key
            && str_of(&by_repo_body, "repository").is_empty()
            && commit_row
                == Some((
                    admin.user_id.clone(),
                    Some(step_key.to_string()),
                    Some(plan_slug.to_string()),
                    Some("1".to_string()),
                    true,
                ))
            && link_row == Some(("implemented-by".to_string(), "commit".to_string()))
            && item_state.as_deref() == Some("done")
            && commits_code == 200
            && commits_ok
            && doc_code == 200
            && doc_has_commit
            && doc_step_done
            && step_get_code == 200
            && str_of(&step_get_body.pointer("/item").cloned().unwrap_or(Value::Null), "state")
                == "done"
            && step_has_rev_link,
        format!(
            "by_repo={by_repo_code} commit_row={commit_row:?} link_row={link_row:?} state={item_state:?} \
             commits={commits_code}/{commits_ok} doc={doc_code}/{doc_has_commit}/{doc_step_done} \
             step={step_get_code}/{step_has_rev_link}"
        ),
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn tr8_user_purge(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    tag: &str,
    nonce: &str,
    tracker_key: &str,
    admin: &SeededUser,
    pub_id: &str,
    item_type: &str,
    cleanup: &mut BridgeCleanup,
) -> Result<()> {
    let short = &nonce[..nonce.len().min(8)];
    let (victim_id, victim_token) = register_capture(
        ctx,
        front,
        &format!("tr-del-{nonce}@test.local"),
        &format!("TrD{short}"),
    )
    .await?;
    cleanup.victim_user_id = Some(victim_id.clone());
    let (me_code, me_body) = accounts_me(ctx, front, &victim_token).await?;
    let victim_handle = str_of(&me_body, "handle");
    if me_code != 200 || victim_handle.is_empty() {
        bail!("victim /accounts/me failed: {me_code} {me_body}");
    }
    cleanup.victim_handle = Some(victim_handle.clone());

    let (add_code, add_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/members"),
        json!({ "handle": victim_handle, "role": trackerapi::CONTRIBUTOR_ROLE }),
    )
    .await?;
    if add_code != 201 {
        bail!("add victim member failed: {add_code} {add_body}");
    }

    let (create_code, create_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/items"),
        json!({
            "title": format!("Purge target {nonce}"),
            "body": "owned and acted on behalf of victim",
            "item_type": item_type,
            "priority": "",
            "flags": [],
            "area": "",
            "owner": victim_handle,
            "delegate": "",
            "on_behalf_of": victim_handle,
            "model": "splitproof",
            "distinct_because": "purge fixture",
            "claim_token": "",
        }),
    )
    .await?;
    let del_item = create_body.get("created").cloned().unwrap_or(Value::Null);
    let del_id = str_of(&del_item, "id");
    let del_key = str_of(&del_item, "key");
    if create_code != 200 || del_id.is_empty() || del_key.is_empty() {
        bail!("create purge item failed: {create_code} {create_body}");
    }

    let (comment_code, comment_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &victim_token,
        &format!("/tracker/items/{del_key}/comment"),
        json!({
            "body": "victim comment",
            "on_behalf_of": victim_handle,
            "model": "splitproof",
        }),
    )
    .await?;
    let (edit_code, edit_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &victim_token,
        &format!("/tracker/items/{del_key}/fields"),
        json!({
            "expected_version": 1,
            "title": format!("Purge target edited {nonce}"),
            "body": "",
            "item_type": "",
            "priority": "",
            "flags": [],
            "area": "",
            "owner": "",
            "delegate": "",
            "clear": [],
            "on_behalf_of": victim_handle,
            "model": "splitproof",
        }),
    )
    .await?;
    if comment_code != 200 || edit_code != 200 {
        bail!("victim item activity failed: comment={comment_code} {comment_body}, edit={edit_code} {edit_body}");
    }

    // Delete the throwaway user through accounts-svc (gateway -> accounts).
    let (begin_code, begin_body) = friends_call(
        ctx,
        front,
        &victim_token,
        Method::POST,
        "/accounts/delete/begin",
        None,
    )
    .await?;
    let ticket = str_of(&begin_body, "ticket");
    if begin_code != 200 || ticket.is_empty() {
        bail!("accounts/delete/begin failed: {begin_code} {begin_body}");
    }
    let (del_code, del_body) = accounts_call(
        ctx,
        front,
        &victim_token,
        "/accounts/delete",
        json!({ "ticket": ticket }),
    )
    .await?;
    if del_code != 200 {
        bail!("accounts/delete failed: {del_code} {del_body}");
    }

    let ready = poll_wait(WAIT, || async {
        let ev: Option<String> = sqlx::query_scalar(
            "SELECT event_id FROM asyncevents.events \
             WHERE topic = 'user.deleted' AND payload->>'user_id' = $1 \
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(&victim_id)
        .fetch_optional(pool)
        .await?;
        Ok(ev.is_some())
    })
    .await?;
    if !ready {
        bail!("user.deleted event not observed for {victim_id}");
    }
    let deleted_event_id: String = sqlx::query_scalar(
        "SELECT event_id FROM asyncevents.events \
         WHERE topic = 'user.deleted' AND payload->>'user_id' = $1 \
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(&victim_id)
    .fetch_one(pool)
    .await
    .context("read user.deleted event_id")?;

    let tombstone_planted = poll_count(
        pool,
        "SELECT count(*) FROM tracker.purged_users WHERE user_id::text = $1",
        &victim_id,
        1,
    )
    .await;
    let purged_swept = poll_swept(
        pool,
        "SELECT count(*) FROM tracker.purged_users WHERE user_id::text = $1 AND swept_at IS NOT NULL",
        &victim_id,
        1,
    )
    .await;
    let fire = first_purge_fire_after(pool, &deleted_event_id)
        .await
        .unwrap_or_default();
    let tomb_cursor = cursor_at_or_past(pool, "tracker.user-deleted.v1", &deleted_event_id).await;
    let sweep_cursor = if fire.is_empty() {
        0
    } else {
        cursor_at_or_past(pool, "tracker.purge-on-scheduler.v1", &fire).await
    };

    let item_row: Option<(Option<String>, Option<String>, bool)> = sqlx::query_as(
        "SELECT owner::text, on_behalf_of::text, on_behalf_of_deleted \
         FROM tracker.items WHERE id::text = $1",
    )
    .bind(&del_id)
    .fetch_optional(pool)
    .await?;

    let history_deleted_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tracker.item_history \
         WHERE item_id::text = $1 AND on_behalf_of IS NULL AND on_behalf_of_deleted = true",
    )
    .bind(&del_id)
    .fetch_one(pool)
    .await?;

    let (hist_code, hist_body) = tracker_call(
        ctx,
        front,
        tracker_key,
        &admin.token,
        &format!("/tracker/items/{del_key}/history"),
        json!({ "cursor": "", "limit": 20 }),
    )
    .await?;
    let renders_deleted_on_behalf = hist_body
        .get("entries")
        .and_then(Value::as_array)
        .is_some_and(|entries| {
            entries.iter().any(|e| {
                e.get("version").and_then(Value::as_i64) == Some(2)
                    && str_of(e, "actor") == "a deleted user"
                    && str_of(e, "on_behalf_of") == "a deleted user"
            })
        });

    p.check(
        &format!(
            "[TR8{tag}] accounts-svc + scheduler-svc -> tracker-svc user.deleted purge: owner cleared, on_behalf_of_deleted set, itemHistory renders \"a deleted user\""
        ),
        tombstone_planted
            && purged_swept
            && tomb_cursor == 1
            && sweep_cursor == 1
            && item_row == Some((None, None, true))
            && history_deleted_count >= 2
            && hist_code == 200
            && renders_deleted_on_behalf,
        format!(
            "tomb={tombstone_planted} swept={purged_swept} cursors={tomb_cursor}/{sweep_cursor} \
             item_row={item_row:?} hist_deleted={history_deleted_count} hist_code={hist_code} \
             renders={renders_deleted_on_behalf} body={hist_body}"
        ),
    );
    Ok(())
}
