//! `[TR11{tag}]`-`[TR12{tag}]` (tag `m` in the monolith): the item list's filters and the saved views through
//! `gateway-svc` (split) and `cmd/server` (monolith parity). The plan is synced with the `tracker` key policy of
//! `scripts/lib/tracker.sh`, everything else is called with the `lore-portal` one of `scripts/lib/portal.sh`.
//!
//! - `[TR11{tag}]`: `listItems` with `plan:<slug> -state:obsolete sort:priority` over two pages lists the plan's live
//!   tasks by priority, the one without a priority last, and neither its obsolete task nor an item outside the plan;
//!   `publicItems` answers the same.
//! - `[TR12{tag}]`: the project admin's `listViews` holds the shared view and not the contributor's private one, whose
//!   edit, share and delete answer it `404` and change nothing (DB-verified, `tracker.saved_views`); the owner lists
//!   both, and `publicViews` only the shared one.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::tracker_fixture::{plan_sync_parts, state_body, str_of, tracker_call};
use crate::tracker_milestone_checks::Run;
use crate::Proof;

/// Runs `[TR11]` and `[TR12]` in the pass's public project, whose cleanup removes the plan, items and views.
/// `vocabulary` is the answer of `tracker.vocabulary`.
pub(super) async fn run(r: &Run<'_>, p: &mut Proof, tracker_key: &str, vocabulary: &Value) -> Result<()> {
    filters(r, p, tracker_key, vocabulary).await?;
    views(r, p).await
}

/// The rows of the list `name` in an answer.
fn rows<'v>(answer: &'v Value, name: &str) -> &'v [Value] {
    answer
        .get(name)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

/// The `field` of each row of the list `name`, in order.
fn column(answer: &Value, name: &str, field: &str) -> Vec<String> {
    rows(answer, name).iter().map(|row| str_of(row, field)).collect()
}

/// The names of the first two live priorities, in position order.
fn two_priorities(vocabulary: &Value) -> Result<(String, String)> {
    let mut live = rows(vocabulary, "priorities")
        .iter()
        .filter(|v| v.get("archived").and_then(Value::as_bool) == Some(false))
        .map(|v| str_of(v, "name"));
    match (live.next(), live.next()) {
        (Some(first), Some(second)) => Ok((first, second)),
        _ => bail!("the vocabulary holds fewer than two live priorities: {vocabulary}"),
    }
}

async fn version_of(r: &Run<'_>, key: &str) -> Result<i64> {
    sqlx::query_scalar(
        "SELECT i.version FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id \
         WHERE p.id::text = $1 AND p.key || '-' || i.n = $2",
    )
    .bind(r.pub_id)
    .bind(key)
    .fetch_one(r.pool)
    .await
    .with_context(|| format!("version of {key}"))
}

async fn set_priority(r: &Run<'_>, key: &str, priority: &str) -> Result<()> {
    let (code, body) = r
        .user(
            r.admin,
            &format!("/tracker/items/{key}/fields"),
            json!({
                "expected_version": version_of(r, key).await?, "title": "", "body": "", "item_type": "",
                "priority": priority, "flags": [], "area": "", "owner": "", "delegate": "", "clear": [],
                "on_behalf_of": "", "model": "splitproof",
            }),
        )
        .await?;
    if code != 200 {
        bail!("set priority {priority} of {key} failed: {code} {body}");
    }
    Ok(())
}

async fn filters(r: &Run<'_>, p: &mut Proof, tracker_key: &str, vocabulary: &Value) -> Result<()> {
    let (first, second) = two_priorities(vocabulary)?;
    let slug = format!("tr-view-plan-{}", r.nonce).to_ascii_lowercase();
    let title = format!("View Plan {}", r.nonce);
    let steps = [
        ("Second by priority", None),
        ("Without a priority", None),
        ("First by priority", None),
        ("Dropped work", None),
    ];
    let (body, steps, sections) = plan_sync_parts(&title, 0, &steps, "Splitproof list fixture.")?;
    let (sync_code, synced) = tracker_call(
        r.ctx,
        r.front,
        tracker_key,
        &r.admin.token,
        &format!("/tracker/projects/{}/documents", r.pub_id),
        json!({
            "slug": slug, "doc_type": "plan", "status": "draft", "title": title, "body": body, "steps": steps,
            "sections": sections, "expected_version": 0, "on_behalf_of": "", "model": "splitproof",
            "priority": "", "area": "",
        }),
    )
    .await?;
    let tasks = column(&synced, "steps", "key");
    let [low, none, high, dropped] = tasks.as_slice() else {
        bail!("sync of the view plan failed: {sync_code} {synced}");
    };
    set_priority(r, low, &second).await?;
    set_priority(r, high, &first).await?;
    set_priority(r, dropped, &first).await?;
    let (state_code, state_body) = r
        .user(
            r.admin,
            &format!("/tracker/items/{dropped}/state"),
            state_body(
                version_of(r, dropped).await?,
                trackerapi::STATE_OBSOLETE,
                "",
                "",
                "",
                "",
                "",
            ),
        )
        .await?;
    if state_code != 200 {
        bail!("obsolete {dropped} failed: {state_code} {state_body}");
    }
    let (_, outside) = r.item(r.pub_id, "Outside every plan").await?;
    set_priority(r, &outside, &first).await?;

    let query = format!("plan:{slug} -state:{} sort:priority", trackerapi::STATE_OBSOLETE);
    let page = |cursor: String, limit: i64| json!({ "query": query, "fields": ["state", "plan"], "cursor": cursor, "limit": limit });
    let list = format!("/tracker/projects/{}/items/list", r.pub_id);
    let (one_code, one) = r.user(r.writer, &list, page(String::new(), 2)).await?;
    let next = str_of(&one, "next");
    let (two_code, two) = r.user(r.writer, &list, page(next.clone(), 2)).await?;
    let (anon_code, anon) = r
        .anon(
            &format!("/tracker/public/projects/{}/items/list", r.pub_id),
            page(String::new(), 50),
        )
        .await?;

    let (one_keys, two_keys) = (column(&one, "items", "key"), column(&two, "items", "key"));
    let anon_keys = column(&anon, "items", "key");
    let on_plan = rows(&one, "items")
        .iter()
        .chain(rows(&two, "items"))
        .all(|i| i.get("plan").is_some_and(|plan| str_of(plan, "slug") == slug));
    p.check(
        &format!("[TR11{}] listItems plan: -state:obsolete sort:priority over two pages holds the plan's live tasks by priority, publicItems the same", r.tag),
        one_code == 200
            && one_keys == [high.clone(), low.clone()]
            && !next.is_empty()
            && two_code == 200
            && two_keys == [none.clone()]
            && two.get("next").and_then(Value::as_str) == Some("")
            && on_plan
            && anon_code == 200
            && anon_keys == [high.clone(), low.clone(), none.clone()],
        format!("tasks={tasks:?} outside={outside} one={one_code}/{one_keys:?} next={next:?} two={two_code}/{two_keys:?} on_plan={on_plan} anon={anon_code}/{anon_keys:?}"),
    );
    Ok(())
}

async fn views(r: &Run<'_>, p: &mut Proof) -> Result<()> {
    let base = format!("/tracker/projects/{}/views", r.pub_id);
    let (shared_name, private_name) = (format!("Shared {}", r.nonce), format!("Private {}", r.nonce));
    let view = |name: &str, shared: bool| json!({ "name": name, "query": "-state:obsolete sort:priority", "columns": ["state", "plan"], "shared": shared });
    let (shared_code, shared) = r.user(r.admin, &base, view(&shared_name, true)).await?;
    let (private_code, private) = r.user(r.writer, &base, view(&private_name, false)).await?;
    let (shared_id, private_id) = (str_of(&shared, "id"), str_of(&private, "id"));
    if shared_code != 201 || private_code != 201 || shared_id.is_empty() || private_id.is_empty() {
        bail!("create views failed: shared={shared_code} {shared} private={private_code} {private}");
    }

    let (other_code, other) = r.user(r.admin, &format!("{base}/list"), json!({})).await?;
    let (owner_code, owner) = r.user(r.writer, &format!("{base}/list"), json!({})).await?;
    let (anon_code, anon) = r
        .anon(&format!("/tracker/public/projects/{}/views/list", r.pub_id), json!({}))
        .await?;

    // The stored version, so only the view's owner stands between the admin and the write.
    let (edit_code, _) = r
        .user(
            r.admin,
            &format!("{base}/edit"),
            json!({ "view": private_id, "expected_version": 1, "name": "Taken over", "query": "", "columns": [] }),
        )
        .await?;
    let target = json!({ "view": private_id, "expected_version": 1 });
    let (share_code, _) = r.user(r.admin, &format!("{base}/share"), target.clone()).await?;
    let (delete_code, _) = r.user(r.admin, &format!("{base}/delete"), target).await?;
    let stored: Option<(String, Option<String>, i64)> =
        sqlx::query_as("SELECT name, owner_user_id::text, version FROM tracker.saved_views WHERE id::text = $1")
            .bind(&private_id)
            .fetch_optional(r.pool)
            .await?;

    let ids = |answer: &Value| column(answer, "views", "id");
    let (other_ids, owner_ids, anon_ids) = (ids(&other), ids(&owner), ids(&anon));
    p.check(
        &format!("[TR12{}] a private view is listed to its owner alone and 404 to the project admin's edit, share and delete, a shared one to all, publicViews included", r.tag),
        other_code == 200
            && other_ids == [shared_id.clone()]
            && owner_code == 200
            && owner_ids == [shared_id.clone(), private_id.clone()]
            && anon_code == 200
            && anon_ids == [shared_id.clone()]
            && (edit_code, share_code, delete_code) == (404, 404, 404)
            && stored == Some((private_name, Some(r.writer.user_id.clone()), 1)),
        format!("shared={shared_id} private={private_id} other={other_code}/{other_ids:?} owner={owner_code}/{owner_ids:?} anon={anon_code}/{anon_ids:?} edit={edit_code} share={share_code} delete={delete_code} stored={stored:?}"),
    );
    Ok(())
}
