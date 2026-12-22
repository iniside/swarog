//! `[TR9{tag}]`-`[TR10{tag}]` (tag `m` in the monolith): tracker F2 milestones and duplicate pairs through
//! `gateway-svc` (split) and `cmd/server` (monolith parity), called with the `lore-portal` key policy of
//! `scripts/lib/portal.sh` (the portal is the one client of these ops, plan D6).
//!
//! - `[TR9{tag}]`: `createMilestone`, `setItemMilestone` by a contributor, `createItem` naming the milestone (on it at
//!   version 1, one link), `listMilestones` / `getMilestone` /
//!   `publicMilestones` / `publicMilestone` counting only the items the caller reads (an item of a private
//!   project planted on the milestone is counted for its admin, not for a contributor of the public project
//!   alone, nor anonymously), and the public twins and `listMilestones` answering `404` for a private project.
//! - `[TR10{tag}]`: `duplicatePairs`, `resolvePair` and `mergeItems` refused (`403`) to a contributor (project
//!   `write`, not `admin`), the admin's dismiss recorded on the pair row, and a merge that moves a manual link to
//!   the survivor, links the merged item as a duplicate of it and marks the pair `merged`, DB-verified
//!   (`tracker.duplicate_pairs`, `tracker.links`, `tracker.items`).

use anyhow::{bail, Result};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::tracker_fixture::{new_item_body, project_key, str_of, tracker_call, tracker_public_call, SeededUser};
use crate::{Ctx, Proof};

/// What the milestone, duplicate and view checks need from the tracker pass that runs them.
pub(super) struct Run<'a> {
    pub(super) ctx: &'a Ctx,
    pub(super) pool: &'a PgPool,
    pub(super) front: &'a str,
    pub(super) tag: &'a str,
    pub(super) nonce: &'a str,
    pub(super) portal_key: &'a str,
    pub(super) admin: &'a SeededUser,
    /// A contributor (`write`) of `pub_id` and no member of any other project.
    pub(super) writer: &'a SeededUser,
    pub(super) pub_id: &'a str,
    pub(super) item_type: &'a str,
}

impl Run<'_> {
    pub(super) async fn user(&self, who: &SeededUser, path: &str, body: Value) -> Result<(u16, Value)> {
        tracker_call(self.ctx, self.front, self.portal_key, &who.token, path, body).await
    }

    pub(super) async fn anon(&self, path: &str, body: Value) -> Result<(u16, Value)> {
        tracker_public_call(self.ctx, self.front, self.portal_key, path, body).await
    }

    /// Creates an item titled `title` in `project` as the admin; answers (id, key).
    pub(super) async fn item(&self, project: &str, title: &str) -> Result<(String, String)> {
        let (code, body) = self
            .user(
                self.admin,
                &format!("/tracker/projects/{project}/items"),
                new_item_body(
                    format!("{title} {}", self.nonce),
                    self.item_type,
                    "",
                    "splitproof F2 fixture",
                ),
            )
            .await?;
        let created = body.get("created").cloned().unwrap_or(Value::Null);
        let (id, key) = (str_of(&created, "id"), str_of(&created, "key"));
        if code != 200 || id.is_empty() || key.is_empty() {
            bail!("create item {title} failed: {code} {body}");
        }
        Ok((id, key))
    }

    async fn version(&self, item_id: &str) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT version FROM tracker.items WHERE id::text = $1")
                .bind(item_id)
                .fetch_one(self.pool)
                .await?,
        )
    }

    /// Seeds a pending pair of two items of `pub_id` as the weekly scan writes it (lower id first); answers its id.
    async fn pair(&self, a: &str, b: &str) -> Result<String> {
        Ok(sqlx::query_scalar(
            "INSERT INTO tracker.duplicate_pairs (id, project_id, lower_item, higher_item, similarity) \
             VALUES (gen_random_uuid(), $1::uuid, least($2::uuid, $3::uuid), greatest($2::uuid, $3::uuid), 0.9) \
             RETURNING id::text",
        )
        .bind(self.pub_id)
        .bind(a)
        .bind(b)
        .fetch_one(self.pool)
        .await?)
    }
}

/// The row of `milestone` in a `Milestones` answer.
fn row_of<'v>(list: &'v Value, milestone: &str) -> Option<&'v Value> {
    list.get("milestones")
        .and_then(Value::as_array)?
        .iter()
        .find(|r| r.get("milestone").is_some_and(|m| str_of(m, "id") == milestone))
}

/// A row's (total, not-done "open" count, whether its top items name `key`).
fn counts(row: Option<&Value>, key: &str) -> (i64, i64, bool) {
    let Some(row) = row else {
        return (-1, -1, false);
    };
    let total = row.get("total").and_then(Value::as_i64).unwrap_or(-1);
    let open = row
        .get("not_done")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find(|c| str_of(c, "state") == trackerapi::STATE_OPEN))
        .and_then(|c| c.get("count").and_then(Value::as_i64))
        .unwrap_or(0);
    let names_key = row
        .get("top")
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|i| str_of(i, "key") == key));
    (total, open, names_key)
}

/// Runs `[TR9]` and `[TR10]`; the projects it creates are pushed to `project_ids` for the pass cleanup.
pub(super) async fn run(r: &Run<'_>, p: &mut Proof, project_ids: &mut Vec<String>) -> Result<()> {
    milestones(r, p, project_ids).await?;
    duplicates(r, p).await
}

async fn milestones(r: &Run<'_>, p: &mut Proof, project_ids: &mut Vec<String>) -> Result<()> {
    let tag = r.tag;
    // A private project only the admin reads: the writer is no member of it.
    let hid_key = project_key("tr-mhid", r.nonce);
    let (hp_code, hid_proj) = r
        .user(
            r.admin,
            "/tracker/projects",
            json!({ "key": hid_key, "name": format!("Tracker Hidden {}", r.nonce), "description": "splitproof private milestone project", "public": false }),
        )
        .await?;
    let hid_id = str_of(&hid_proj, "id");
    if hp_code != 201 || hid_id.is_empty() {
        bail!("create private milestone project failed: {hp_code} {hid_proj}");
    }
    project_ids.push(hid_id.clone());

    let (mc_code, ms_body) = r
        .user(
            r.admin,
            &format!("/tracker/projects/{}/milestones", r.pub_id),
            json!({ "title": format!("Alpha {}", r.nonce), "description": "splitproof milestone", "due_date": "2030-01-31", "on_behalf_of": "", "model": "splitproof" }),
        )
        .await?;
    let ms_id = str_of(&ms_body, "id");
    if mc_code != 201 || ms_id.is_empty() {
        bail!("create milestone failed: {mc_code} {ms_body}");
    }
    let ms_db: Option<(String, String)> =
        sqlx::query_as("SELECT project_id::text, state FROM tracker.milestones WHERE id::text = $1")
            .bind(&ms_id)
            .fetch_optional(r.pool)
            .await?;

    // The contributor (write) sets the milestone on a public item through the op.
    let (seen_id, seen_key) = r.item(r.pub_id, "Milestone seen item").await?;
    let (set_code, set_body) = r
        .user(
            r.writer,
            &format!("/tracker/items/{seen_key}/milestone"),
            json!({ "expected_version": r.version(&seen_id).await?, "milestone": ms_id, "on_behalf_of": "", "model": "splitproof" }),
        )
        .await?;
    let set_shows = set_body.get("milestone").is_some_and(|m| str_of(m, "id") == ms_id);
    let link_db: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tracker.links WHERE from_kind = 'item' AND from_id = $1 AND kind = 'milestone' AND to_kind = 'milestone' AND to_id = $2",
    )
    .bind(&seen_id)
    .bind(&ms_id)
    .fetch_one(r.pool)
    .await?;

    // The contributor creates an item on the milestone in one call.
    let mut placed_body = new_item_body(
        format!("Milestone placed item {}", r.nonce),
        r.item_type,
        "",
        "splitproof F2 fixture",
    );
    placed_body["milestone"] = json!(ms_id);
    let (placed_code, placed) = r
        .user(r.writer, &format!("/tracker/projects/{}/items", r.pub_id), placed_body)
        .await?;
    let placed = placed.get("created").cloned().unwrap_or(placed);
    let placed_shows = placed.get("version").and_then(Value::as_i64) == Some(1)
        && placed.get("milestone").is_some_and(|m| str_of(m, "id") == ms_id);
    let placed_db: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tracker.links WHERE from_kind = 'item' AND from_id = $1 AND kind = 'milestone' AND to_kind = 'milestone' AND to_id = $2",
    )
    .bind(str_of(&placed, "id"))
    .bind(&ms_id)
    .fetch_one(r.pool)
    .await?;

    // An open item of the private project planted on the milestone, as the module's own read test does: no op
    // writes a cross-project milestone link, but the read must count only the items the caller reads.
    let (hid_item, hid_item_key) = r.item(&hid_id, "Milestone hidden item").await?;
    sqlx::query(
        "INSERT INTO tracker.links (id, from_kind, from_id, kind, to_kind, to_id, source) \
         VALUES (gen_random_uuid(), 'item', $1, 'milestone', 'milestone', $2, 'manual')",
    )
    .bind(&hid_item)
    .bind(&ms_id)
    .execute(r.pool)
    .await?;

    let list_path = format!("/tracker/projects/{}/milestones/list", r.pub_id);
    let get_path = format!("/tracker/projects/{}/milestones/get", r.pub_id);
    let (wl_code, wl) = r.user(r.writer, &list_path, json!({})).await?;
    let (al_code, al) = r.user(r.admin, &list_path, json!({})).await?;
    let (pl_code, pl) = r
        .anon(
            &format!("/tracker/public/projects/{}/milestones/list", r.pub_id),
            json!({}),
        )
        .await?;
    let (wg_code, wg) = r.user(r.writer, &get_path, json!({ "milestone": ms_id })).await?;
    let (pg_code, pg) = r
        .anon(
            &format!("/tracker/public/projects/{}/milestones/get", r.pub_id),
            json!({ "milestone": ms_id }),
        )
        .await?;
    let writer_counts = counts(row_of(&wl, &ms_id), &hid_item_key);
    let admin_counts = counts(row_of(&al, &ms_id), &hid_item_key);
    let public_counts = counts(row_of(&pl, &ms_id), &hid_item_key);
    let wget_counts = counts(wg.get("row"), &hid_item_key);
    let pget_counts = counts(pg.get("row"), &hid_item_key);
    let wget_leaks = wg.to_string().contains(&hid_item_key);
    let pget_leaks = pg.to_string().contains(&hid_item_key);

    // A private project through the public twins, and to a user who reads it not, is NotFound.
    let (pl_priv, _) = r
        .anon(&format!("/tracker/public/projects/{hid_id}/milestones/list"), json!({}))
        .await?;
    // A milestone of the private project itself: the admin reads it (200), so the public twin's 404 on the
    // same id is its refusal of a private project, not a missing milestone.
    let (hm_code, hm_body) = r
        .user(
            r.admin,
            &format!("/tracker/projects/{hid_id}/milestones"),
            json!({ "title": format!("Hidden {}", r.nonce), "description": "splitproof private milestone", "due_date": "2030-01-31", "on_behalf_of": "", "model": "splitproof" }),
        )
        .await?;
    let hid_ms = str_of(&hm_body, "id");
    if hm_code != 201 || hid_ms.is_empty() {
        bail!("create private milestone failed: {hm_code} {hm_body}");
    }
    let (ag_priv, _) = r
        .user(
            r.admin,
            &format!("/tracker/projects/{hid_id}/milestones/get"),
            json!({ "milestone": hid_ms }),
        )
        .await?;
    let (pg_priv, _) = r
        .anon(
            &format!("/tracker/public/projects/{hid_id}/milestones/get"),
            json!({ "milestone": hid_ms }),
        )
        .await?;
    let (wl_priv, _) = r
        .user(
            r.writer,
            &format!("/tracker/projects/{hid_id}/milestones/list"),
            json!({}),
        )
        .await?;

    p.check(
        &format!("[TR9{tag}] createMilestone, setItemMilestone and createItem with a milestone by a contributor, list/get/publicMilestones/publicMilestone count only readable items, private project 404 via the public twins"),
        ms_db == Some((r.pub_id.to_string(), "open".to_string()))
            && set_code == 200
            && set_shows
            && link_db == 1
            && placed_code == 200
            && placed_shows
            && placed_db == 1
            && wl_code == 200
            && al_code == 200
            && pl_code == 200
            && wg_code == 200
            && pg_code == 200
            // The admin reads all three items: the planted one is counted and listed, so the others' 2 is not vacuous.
            && admin_counts == (3, 3, true)
            && writer_counts == (2, 2, false)
            && public_counts == (2, 2, false)
            && wget_counts == (2, 2, false)
            && pget_counts == (2, 2, false)
            && !wget_leaks
            && !pget_leaks
            && pl_priv == 404
            && ag_priv == 200
            && pg_priv == 404
            && wl_priv == 404,
        format!("create={mc_code} db={ms_db:?} set={set_code}/{set_shows} link_db={link_db} placed={placed_code}/{placed_shows}/{placed_db} list={wl_code}/{al_code}/{pl_code} get={wg_code}/{pg_code} (total, open, top names hidden) admin={admin_counts:?} writer={writer_counts:?} public={public_counts:?} wget={wget_counts:?} pget={pget_counts:?} leaks={wget_leaks}/{pget_leaks} private={pl_priv}/{ag_priv}/{pg_priv}/{wl_priv}"),
    );
    Ok(())
}

async fn duplicates(r: &Run<'_>, p: &mut Proof) -> Result<()> {
    let tag = r.tag;
    let (from_id, from_key) = r.item(r.pub_id, "Merge source item").await?;
    let (into_id, into_key) = r.item(r.pub_id, "Merge survivor item").await?;
    let (other_id, other_key) = r.item(r.pub_id, "Merge third item").await?;
    let (dis_id, _) = r.item(r.pub_id, "Dismissed pair item").await?;

    // A manual link from the merged item to a third one: the merge re-points it to the survivor.
    let (lnk_code, lnk_body) = r
        .user(
            r.admin,
            &format!("/tracker/items/{from_key}/link"),
            json!({ "kind": trackerapi::LINK_BLOCKS, "to_kind": trackerapi::OBJECT_ITEM, "to": other_key, "on_behalf_of": "", "model": "splitproof" }),
        )
        .await?;
    if lnk_code != 200 {
        bail!("link {from_key} -> {other_key} failed: {lnk_code} {lnk_body}");
    }
    let merge_pair = r.pair(&from_id, &into_id).await?;
    let dismiss_pair = r.pair(&dis_id, &other_id).await?;

    let list_path = format!("/tracker/projects/{}/duplicates/list", r.pub_id);
    let resolve_path = format!("/tracker/projects/{}/duplicates/resolve", r.pub_id);
    let merge_body = |from_version: i64, into_version: i64| json!({ "into": into_key, "expected_from_version": from_version, "expected_into_version": into_version, "on_behalf_of": "", "model": "splitproof" });
    let (from_v, into_v) = (r.version(&from_id).await?, r.version(&into_id).await?);
    let link_count = |from: String, kind: &'static str, to: String| async move {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM tracker.links WHERE from_kind = 'item' AND from_id = $1 AND kind = $2 AND to_kind = 'item' AND to_id = $3",
        )
        .bind(from)
        .bind(kind)
        .bind(to)
        .fetch_one(r.pool)
        .await
    };

    // The contributor holds write, not admin: each pair op is refused through the gateway.
    let (w_list, _) = r
        .user(r.writer, &list_path, json!({ "cursor": "", "limit": 50 }))
        .await?;
    let (w_resolve, _) = r
        .user(
            r.writer,
            &resolve_path,
            json!({ "pair": dismiss_pair, "action": "dismiss", "on_behalf_of": "", "model": "splitproof" }),
        )
        .await?;
    let (w_merge, _) = r
        .user(
            r.writer,
            &format!("/tracker/items/{from_key}/merge"),
            merge_body(from_v, into_v),
        )
        .await?;
    let untouched: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tracker.duplicate_pairs WHERE id::text = ANY($1) AND state = 'pending' AND resolved_by IS NULL",
    )
    .bind(vec![merge_pair.clone(), dismiss_pair.clone()])
    .fetch_one(r.pool)
    .await?;
    let from_state_after_refusal: String = sqlx::query_scalar("SELECT state FROM tracker.items WHERE id::text = $1")
        .bind(&from_id)
        .fetch_one(r.pool)
        .await?;
    let link_after_refusal = link_count(from_id.clone(), trackerapi::LINK_BLOCKS, other_id.clone()).await?;
    let versions_after_refusal = (r.version(&from_id).await?, r.version(&into_id).await?);

    let (a_list, a_list_body) = r
        .user(r.admin, &list_path, json!({ "cursor": "", "limit": 50 }))
        .await?;
    let listed: Vec<String> = a_list_body
        .get("pairs")
        .and_then(Value::as_array)
        .map(|a| a.iter().map(|x| str_of(x, "id")).collect())
        .unwrap_or_default();
    let (a_resolve, a_resolve_body) = r
        .user(
            r.admin,
            &resolve_path,
            json!({ "pair": dismiss_pair, "action": "dismiss", "on_behalf_of": "", "model": "splitproof" }),
        )
        .await?;
    let dismissed_db: Option<(String, bool)> =
        sqlx::query_as("SELECT state, resolved_by::text = $2 FROM tracker.duplicate_pairs WHERE id::text = $1")
            .bind(&dismiss_pair)
            .bind(&r.admin.user_id)
            .fetch_optional(r.pool)
            .await?;

    let (a_merge, a_merge_body) = r
        .user(
            r.admin,
            &format!("/tracker/items/{from_key}/merge"),
            merge_body(from_v, into_v),
        )
        .await?;
    let moved_links = a_merge_body.get("moved_links").and_then(Value::as_i64).unwrap_or(-1);
    let merged_state = a_merge_body
        .get("merged")
        .map(|m| str_of(m, "state"))
        .unwrap_or_default();
    let moved_to_survivor = link_count(into_id.clone(), trackerapi::LINK_BLOCKS, other_id.clone()).await?;
    let left_on_merged = link_count(from_id.clone(), trackerapi::LINK_BLOCKS, other_id.clone()).await?;
    let duplicates_link = link_count(from_id.clone(), trackerapi::LINK_DUPLICATES, into_id.clone()).await?;
    let from_state_db: String = sqlx::query_scalar("SELECT state FROM tracker.items WHERE id::text = $1")
        .bind(&from_id)
        .fetch_one(r.pool)
        .await?;
    let merge_pair_state: Option<String> =
        sqlx::query_scalar("SELECT state FROM tracker.duplicate_pairs WHERE id::text = $1")
            .bind(&merge_pair)
            .fetch_optional(r.pool)
            .await?;

    p.check(
        &format!("[TR10{tag}] duplicatePairs/resolvePair/mergeItems refused to a contributor (403), admin lists, dismisses and merges (link moved, duplicates link, pair merged) & DB rows"),
        w_list == 403
            && w_resolve == 403
            && w_merge == 403
            && untouched == 2
            && from_state_after_refusal != trackerapi::STATE_DUPLICATE
            && link_after_refusal == 1
            && versions_after_refusal == (from_v, into_v)
            && a_list == 200
            && listed.contains(&merge_pair)
            && listed.contains(&dismiss_pair)
            && a_resolve == 200
            && str_of(&a_resolve_body, "state") == "dismissed"
            && dismissed_db == Some(("dismissed".to_string(), true))
            && a_merge == 200
            && moved_links >= 1
            && merged_state == trackerapi::STATE_DUPLICATE
            && moved_to_survivor == 1
            && left_on_merged == 0
            && duplicates_link == 1
            && from_state_db == trackerapi::STATE_DUPLICATE
            && merge_pair_state.as_deref() == Some("merged"),
        format!("writer={w_list}/{w_resolve}/{w_merge} untouched={untouched} from_after_refusal={from_state_after_refusal} link_after_refusal={link_after_refusal} versions_after_refusal={versions_after_refusal:?} before=({from_v}, {into_v}) admin_list={a_list}/{listed:?} resolve={a_resolve}/{dismissed_db:?} merge={a_merge}/{moved_links}/{merged_state} links moved={moved_to_survivor} left={left_on_merged} dup={duplicates_link} from_db={from_state_db} pair={merge_pair_state:?} body={a_merge_body}"),
    );
    Ok(())
}
