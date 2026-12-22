//! `[TR1]`-`[TR8]` (tag `m` in the monolith): end-to-end tracker proof through `gateway-svc`
//! (split) and `cmd/server` (monolith parity), using real seeded `tracker` and `lore-portal`
//! apikeys role policies matching `scripts/lib/tracker.sh` and `scripts/lib/portal.sh`.
//!
//! - `[TR1{tag}]`: project lifecycle, members, last-admin refusal (`409`), areas & archived area
//!   `400`, DB-verified (`tracker.projects`, `tracker.areas`).
//! - `[TR2{tag}]`: item create, structured `DuplicatesFound { candidates }`, `distinct_because`
//!   override, OCC `409` on stale `expected_version`, DB-verified (`tracker.items`, `tracker.item_history`).
//! - `[TR3{tag}]`: state preconditions (`needs-decision`), `on_behalf_of` authz isolation (`403`
//!   when `write`-only member passes `on_behalf_of = admin`), `decision` records (`recorded_by != decided_by`),
//!   DB-verified (`tracker.decisions`, `tracker.item_history`).
//! - `[TR4{tag}]`: claim lease (`tracker.claim` with `claimed_for = writer`) & human release via
//!   `tracker.unclaim` without `claim_token`, DB-verified (`claimed_by IS NULL`).
//! - `[TR5{tag}]`: private project refusal (`404`), anonymous `public*` reads with `lore-portal`
//!   key alone, private link target redaction in `publicItem` / `publicItemHistory` / `publicItemLinks`,
//!   and `lore-portal` policy refusal (`403`) on CLI-only `tracker.claim`.
//! - `[TR6{tag}]`: F3 `syncDocument` (`### Step 1 (KEY-n): ...` + `addresses`), `listDocuments`,
//!   `getDocument`, `documentDecision`, and anonymous `publicDocuments` / `publicDocument` (private
//!   `addresses` target redacted).
//! - `[TR7{tag}]` & `[TR8{tag}]`: delegated to [`crate::tracker_bridge_checks`].
//! - `[TR9{tag}]` & `[TR10{tag}]` (F2 milestones and duplicate pairs): delegated to
//!   [`crate::tracker_milestone_checks`].
//! - `[TR11{tag}]` & `[TR12{tag}]` (list filters and saved views): delegated to [`crate::tracker_view_checks`].

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lorehub_bridge_checks::FakeLore;
use crate::tracker_bridge_checks::BridgeCleanup;
use crate::tracker_fixture::{
    drop_seeded_keys, new_item_body, plan_sync_parts, portal_policy, project_key, seed_api_key, state_body, str_of,
    tracker_call, tracker_policy, tracker_public_call, SeededKey, SeededUser,
};
use crate::{accounts_me, pass_nonce, register_capture, Ctx, Proof};

struct CleanupState {
    keys: Vec<SeededKey>,
    user_ids: Vec<String>,
    handles: Vec<String>,
    project_ids: Vec<String>,
    bridge: BridgeCleanup,
}

impl CleanupState {
    fn new() -> Self {
        Self {
            keys: Vec::new(),
            user_ids: Vec::new(),
            handles: Vec::new(),
            project_ids: Vec::new(),
            bridge: BridgeCleanup::empty(),
        }
    }
}

pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    lore: &FakeLore,
    front: &str,
    tag: &str,
) -> Result<()> {
    let nonce = pass_nonce(tag);
    let mut state = CleanupState::new();
    let outcome = checks(ctx, pool, p, lore, front, tag, &nonce, &mut state).await;
    let cleaned = cleanup(pool, lore, &state).await;
    if let Err(e) = outcome {
        p.check(&format!("[TR0{tag}] tracker pass completes"), false, format!("{e:#}"));
    }
    if let Err(e) = cleaned {
        p.check(&format!("[TR0{tag}] tracker pass cleanup"), false, format!("{e:#}"));
    }
    Ok(())
}

async fn cleanup(pool: &PgPool, lore: &FakeLore, state: &CleanupState) -> Result<()> {
    if let Some(repo) = &state.bridge.repository {
        lore.forget(repo);
    }
    for proj in &state.project_ids {
        sqlx::query("SELECT tracker.delete_project($1::uuid)")
            .bind(proj)
            .execute(pool)
            .await
            .with_context(|| format!("delete tracker project {proj}"))?;
    }
    if !state.project_ids.is_empty() {
        sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = ANY($2)")
            .bind(trackerapi::AUTHZ_KIND)
            .bind(&state.project_ids)
            .execute(pool)
            .await
            .context("delete seeded tracker grants")?;
    }
    if let Some(repo) = &state.bridge.repository {
        sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
            .bind(repo)
            .execute(pool)
            .await
            .context("delete seeded lorehub repository")?;
    }
    if let Some(repo_hex) = &state.bridge.repo_hex {
        sqlx::query("DELETE FROM authz.grants WHERE kind = 'lorehub' AND resource = $1")
            .bind(repo_hex)
            .execute(pool)
            .await
            .context("delete seeded lorehub grants")?;
    }
    let mut all_users = state.user_ids.clone();
    if let Some(victim_id) = &state.bridge.victim_user_id {
        all_users.push(victim_id.clone());
    }
    if !all_users.is_empty() {
        sqlx::query(
            "DELETE FROM authz.global_roles WHERE kind = $1 AND principal_kind = 'user' AND principal_id = ANY($2)",
        )
        .bind(trackerapi::AUTHZ_KIND)
        .bind(&all_users)
        .execute(pool)
        .await
        .context("delete seeded tracker global roles")?;
        sqlx::query("DELETE FROM tracker.purged_users WHERE user_id::text = ANY($1)")
            .bind(&all_users)
            .execute(pool)
            .await
            .context("delete seeded tracker purged_users rows")?;
    }
    drop_seeded_keys(pool, &state.keys).await?;
    let mut all_handles = state.handles.clone();
    if let Some(vh) = &state.bridge.victim_handle {
        all_handles.push(vh.clone());
    }
    for handle in &all_handles {
        if let Some((name, disc)) = handle.rsplit_once('#') {
            sqlx::query("DELETE FROM accounts.handles WHERE display_name_lower = $1 AND discriminator = $2")
                .bind(name.to_lowercase())
                .bind(disc)
                .execute(pool)
                .await
                .context("delete seeded handle reservation")?;
        }
    }
    if !all_users.is_empty() {
        sqlx::query("DELETE FROM accounts.handles WHERE user_id::text = ANY($1)")
            .bind(&all_users)
            .execute(pool)
            .await
            .context("delete seeded accounts.handles by user_id")?;
        sqlx::query("DELETE FROM accounts.deletion_receipts WHERE user_id::text = ANY($1)")
            .bind(&all_users)
            .execute(pool)
            .await
            .context("delete seeded accounts.deletion_receipts")?;
        sqlx::query("DELETE FROM accounts.users WHERE id::text = ANY($1)")
            .bind(&all_users)
            .execute(pool)
            .await
            .context("delete seeded accounts.users")?;
    }
    Ok(())
}

async fn register_user(
    ctx: &Ctx,
    front: &str,
    email: &str,
    display_name: &str,
    state: &mut CleanupState,
) -> Result<SeededUser> {
    let (user_id, token) = register_capture(ctx, front, email, display_name).await?;
    state.user_ids.push(user_id.clone());
    let (code, me) = accounts_me(ctx, front, &token).await?;
    let handle = str_of(&me, "handle");
    if code != 200 || handle.is_empty() {
        bail!("accounts/me for {email} failed: {code} {me}");
    }
    state.handles.push(handle.clone());
    Ok(SeededUser { user_id, token, handle })
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    lore: &FakeLore,
    front: &str,
    tag: &str,
    nonce: &str,
    state: &mut CleanupState,
) -> Result<()> {
    let cli_key = seed_api_key(pool, "cli", nonce, &tracker_policy()?).await?;
    let tracker_key = cli_key.secret.clone();
    state.keys.push(cli_key);

    let prt_key = seed_api_key(pool, "prt", nonce, &portal_policy()?).await?;
    let portal_key = prt_key.secret.clone();
    state.keys.push(prt_key);

    let short = &nonce[..nonce.len().min(8)];
    let admin = register_user(
        ctx,
        front,
        &format!("tr-admin-{nonce}@test.local"),
        &format!("TrA{short}"),
        state,
    )
    .await?;
    let writer = register_user(
        ctx,
        front,
        &format!("tr-write-{nonce}@test.local"),
        &format!("TrW{short}"),
        state,
    )
    .await?;

    sqlx::query(
        "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) VALUES ($1, 'user', $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(trackerapi::AUTHZ_KIND)
    .bind(&admin.user_id)
    .bind(trackerapi::PROJECT_CREATOR_ROLE)
    .execute(pool)
    .await
    .context("grant admin project-creator role")?;

    let (vocab_code, vocab) =
        tracker_call(ctx, front, &tracker_key, &admin.token, "/tracker/vocabulary", json!({})).await?;
    let item_type = vocab
        .get("types")
        .and_then(Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|v| v.get("archived").and_then(Value::as_bool) == Some(false))
        })
        .map(|v| str_of(v, "name"))
        .unwrap_or_default();
    if vocab_code != 200 || item_type.is_empty() {
        bail!("vocabulary lookup failed: {vocab_code} {vocab}");
    }

    // ---- [TR1] Project lifecycle, members, last-admin refusal & areas ----------------
    let pub_key = project_key("tr-pub", nonce);
    let (create_proj_code, pub_proj) = tracker_call(
        ctx, front, &tracker_key, &admin.token, "/tracker/projects",
        json!({ "key": pub_key, "name": format!("Tracker Pub {nonce}"), "description": "splitproof public tracker project", "public": true }),
    ).await?;
    let pub_id = str_of(&pub_proj, "id");
    if pub_id.is_empty() {
        bail!("create public project failed: {create_proj_code} {pub_proj}");
    }
    state.project_ids.push(pub_id.clone());

    let (add_mem_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/members"),
        json!({ "handle": writer.handle, "role": trackerapi::CONTRIBUTOR_ROLE }),
    )
    .await?;
    let (mem_list_code, mem_list) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/members/list"),
        json!({}),
    )
    .await?;
    let admin_role = mem_list
        .get("members")
        .and_then(Value::as_array)
        .and_then(|arr| arr.iter().find(|m| str_of(m, "user") == admin.user_id))
        .map(|m| str_of(m, "role"))
        .unwrap_or_default();
    let (rem_last_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/members/remove"),
        json!({ "user": admin.user_id, "shown_role": admin_role }),
    )
    .await?;

    let (add_area_code, area_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/areas"),
        json!({ "name": "gameplay" }),
    )
    .await?;
    let area_id = str_of(&area_body, "id");
    let (arch_area_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/areas/archive"),
        json!({ "area": area_id }),
    )
    .await?;
    let (arch_item_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/items"),
        new_item_body(format!("Archived area item {nonce}"), &item_type, &area_id, ""),
    )
    .await?;

    let proj_db: Option<(String, bool)> =
        sqlx::query_as("SELECT key, public FROM tracker.projects WHERE id::text = $1")
            .bind(&pub_id)
            .fetch_optional(pool)
            .await?;
    let area_db: Option<(String, bool)> =
        sqlx::query_as("SELECT name, archived FROM tracker.areas WHERE id::text = $1")
            .bind(&area_id)
            .fetch_optional(pool)
            .await?;

    p.check(
        &format!("[TR1{tag}] project lifecycle, members, last-admin 409, archived area 400 & DB rows"),
        create_proj_code == 201
            && add_mem_code == 201
            && mem_list_code == 200
            && !admin_role.is_empty()
            && rem_last_code == 409
            && add_area_code == 201
            && arch_area_code == 204
            && arch_item_code == 400
            && proj_db == Some((pub_key.clone(), true))
            && area_db == Some(("gameplay".to_string(), true)),
        format!("proj={create_proj_code} mem={add_mem_code}/{mem_list_code} rem_last={rem_last_code} area={add_area_code}/{arch_area_code}/item={arch_item_code} proj_db={proj_db:?} area_db={area_db:?}"),
    );

    // ---- [TR2] Item create, structured DuplicatesFound + override & OCC 409 ----------
    let (it1_code, it1_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/items"),
        new_item_body(format!("Fix crash in login flow {nonce}"), &item_type, "", ""),
    )
    .await?;
    let item1 = it1_body.get("created").cloned().unwrap_or(Value::Null);
    let (key1, id1) = (str_of(&item1, "key"), str_of(&item1, "id"));
    if it1_code != 200 || key1.is_empty() || id1.is_empty() {
        bail!("create item1 failed: {it1_code} {it1_body}");
    }

    let (dup_code, dup_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/items"),
        new_item_body(format!("Fix crash in login flow {nonce} again"), &item_type, "", ""),
    )
    .await?;
    let dup_candidates = dup_body
        .get("candidates")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let (ov_code, ov_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/items"),
        new_item_body(
            format!("Fix crash in login flow {nonce} again"),
            &item_type,
            "",
            "separate regression",
        ),
    )
    .await?;
    let item2 = ov_body.get("created").cloned().unwrap_or(Value::Null);
    let (key2, id2) = (str_of(&item2, "key"), str_of(&item2, "id"));
    if ov_code != 200 || key2.is_empty() || id2.is_empty() {
        bail!("create item2 override failed: {ov_code} {ov_body}");
    }

    let set_fields_body = |expected_version: i64, title: String| {
        json!({
            "expected_version": expected_version, "title": title, "body": "", "item_type": "",
            "priority": "", "flags": [], "area": "", "owner": "", "delegate": "", "clear": [],
            "on_behalf_of": "", "model": "splitproof",
        })
    };
    let (sf_ok_code, sf_ok_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/items/{key2}/fields"),
        set_fields_body(1, format!("Updated {nonce}")),
    )
    .await?;
    let (sf_occ_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/items/{key2}/fields"),
        set_fields_body(1, format!("Stale {nonce}")),
    )
    .await?;

    let item2_ver: Option<i64> = sqlx::query_scalar("SELECT version FROM tracker.items WHERE id::text = $1")
        .bind(&id2)
        .fetch_optional(pool)
        .await?;
    let hist2_rows: Vec<(i64, Value)> =
        sqlx::query_as("SELECT version, changes FROM tracker.item_history WHERE item_id::text = $1 ORDER BY version")
            .bind(&id2)
            .fetch_all(pool)
            .await?;
    let has_distinct = hist2_rows
        .first()
        .is_some_and(|(v, c)| *v == 1 && c.get("distinct_because").is_some());

    p.check(
        &format!("[TR2{tag}] item create, DuplicatesFound + distinct_because override, OCC 409 & item_history DB rows"),
        dup_code == 200
            && dup_body.get("created").is_some_and(Value::is_null)
            && dup_candidates.iter().any(|c| str_of(c, "key") == key1)
            && ov_body.get("candidates").and_then(Value::as_array).is_some_and(Vec::is_empty)
            && sf_ok_code == 200
            && sf_ok_body.get("version").and_then(Value::as_i64) == Some(2)
            && sf_occ_code == 409
            && item2_ver == Some(2)
            && hist2_rows.len() == 2
            && has_distinct,
        format!("dup={dup_code}/{dup_candidates:?} ov={ov_code} sf={sf_ok_code}/{sf_occ_code} ver={item2_ver:?} hist_len={} distinct={has_distinct}", hist2_rows.len()),
    );

    // ---- [TR3] State preconditions, on_behalf_of authz isolation & decision records ---
    let (nd_code, nd_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/items/{key1}/state"),
        state_body(1, trackerapi::STATE_NEEDS_DECISION, "Which transport?", "", "", "", ""),
    )
    .await?;
    // Write-only member passing on_behalf_of = admin must still get 403 when closing needs-decision.
    let (obo_forbid_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &writer.token,
        &format!("/tracker/items/{key1}/state"),
        state_body(
            2,
            trackerapi::STATE_DONE,
            "",
            &admin.handle,
            "Use gRPC",
            "quoted",
            &admin.handle,
        ),
    )
    .await?;
    let (rec_dec_code, rec_dec_body) = tracker_call(
        ctx, front, &tracker_key, &writer.token, &format!("/tracker/items/{key1}/decision"),
        json!({ "decided_by": admin.handle, "what": "Approve gRPC", "quote": "yes", "on_behalf_of": "", "model": "splitproof" }),
    ).await?;
    let (close_dec_code, close_dec_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/items/{key1}/state"),
        state_body(
            2,
            trackerapi::STATE_DONE,
            "",
            &admin.handle,
            "Closing decision",
            "confirmed",
            "",
        ),
    )
    .await?;

    let dec_count: i64 = sqlx::query_scalar("SELECT count(*) FROM tracker.decisions WHERE item_id::text = $1")
        .bind(&id1)
        .fetch_one(pool)
        .await?;
    let hist1_v3: Option<Value> =
        sqlx::query_scalar("SELECT changes FROM tracker.item_history WHERE item_id::text = $1 AND version = 3")
            .bind(&id1)
            .fetch_optional(pool)
            .await?;

    p.check(
        &format!("[TR3{tag}] needs-decision preconditions, on_behalf_of 403 authz isolation, decision records & DB rows"),
        nd_code == 200
            && str_of(&nd_body, "state") == trackerapi::STATE_NEEDS_DECISION
            && obo_forbid_code == 403
            && rec_dec_code == 200
            && str_of(&rec_dec_body, "recorded_by") == writer.handle
            && str_of(&rec_dec_body, "decided_by") == admin.handle
            && str_of(&rec_dec_body, "recorded_by") != str_of(&rec_dec_body, "decided_by")
            && close_dec_code == 200
            && str_of(&close_dec_body, "state") == trackerapi::STATE_DONE
            && dec_count == 2
            && hist1_v3.as_ref().and_then(|c| c.get("state")) == Some(&json!(["needs-decision", "done"])),
        format!("nd={nd_code} obo={obo_forbid_code} rec={rec_dec_code}/{rec_dec_body} close={close_dec_code} dec_count={dec_count} hist_v3={hist1_v3:?}"),
    );

    // ---- [TR4] Claim lease & claimed_for release -------------------------------------
    let (inp_code, _) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &writer.token,
        &format!("/tracker/items/{key2}/state"),
        state_body(2, trackerapi::STATE_IN_PROGRESS, "", "", "", "", ""),
    )
    .await?;
    let (claim_code, claim_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/items/{key2}/claim"),
        json!({ "claimed_for": writer.handle, "model": "splitproof", "ttl_secs": 300 }),
    )
    .await?;
    let claim_token = str_of(&claim_body, "token");
    let claim_item = claim_body.get("item").cloned().unwrap_or(Value::Null);
    let (unclaim_code, unclaim_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &writer.token,
        &format!("/tracker/items/{key2}/unclaim"),
        json!({ "token": "" }),
    )
    .await?;
    let claimed_row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
        "SELECT claimed_by::text, claimed_for::text, claim_token::text FROM tracker.items WHERE id::text = $1",
    )
    .bind(&id2)
    .fetch_optional(pool)
    .await?;

    p.check(
        &format!(
            "[TR4{tag}] claim lease (claimed_for = human) & human unclaim without claim_token -> claimed_by IS NULL"
        ),
        inp_code == 200
            && claim_code == 200
            && !claim_token.is_empty()
            && str_of(&claim_item, "claimed_by") == admin.handle
            && str_of(&claim_item, "claimed_for") == writer.handle
            && unclaim_code == 200
            && str_of(&unclaim_body, "claimed_by").is_empty()
            && claimed_row == Some((None, None, None)),
        format!("inp={inp_code} claim={claim_code}/{claim_item} unclaim={unclaim_code} row={claimed_row:?}"),
    );

    // ---- [TR5] Private project refusal, anonymous public* reads & private link redaction ----
    let priv_key = project_key("tr-prv", nonce);
    let (cp_code, priv_proj) = tracker_call(
        ctx, front, &tracker_key, &admin.token, "/tracker/projects",
        json!({ "key": priv_key, "name": format!("Tracker Priv {nonce}"), "description": "splitproof private project", "public": false }),
    ).await?;
    let priv_id = str_of(&priv_proj, "id");
    if cp_code != 201 || priv_id.is_empty() {
        bail!("create private project failed: {cp_code} {priv_proj}");
    }
    state.project_ids.push(priv_id.clone());

    let (pi_code, pi_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{priv_id}/items"),
        new_item_body(format!("Secret private item {nonce}"), &item_type, "", ""),
    )
    .await?;
    let priv_item = pi_body.get("created").cloned().unwrap_or(Value::Null);
    let priv_item_key = str_of(&priv_item, "key");
    if pi_code != 200 || priv_item_key.is_empty() {
        bail!("create private item failed: {pi_code} {pi_body}");
    }

    let (lnk_code, _) = tracker_call(
        ctx, front, &tracker_key, &admin.token, &format!("/tracker/items/{key2}/link"),
        json!({ "kind": trackerapi::LINK_BLOCKS, "to_kind": trackerapi::OBJECT_ITEM, "to": priv_item_key, "on_behalf_of": "", "model": "splitproof" }),
    ).await?;

    let (anon_priv_proj, _) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/projects/{priv_id}/get"),
        json!({}),
    )
    .await?;
    let (anon_priv_item, _) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/items/{priv_item_key}/get"),
        json!({}),
    )
    .await?;
    let (anon_pub_proj, anon_pub_proj_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/projects/{pub_id}/get"),
        json!({}),
    )
    .await?;
    let (anon_pub_items, anon_pub_items_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/projects/{pub_id}/items/list"),
        json!({ "query": "", "fields": [], "cursor": "", "limit": 50 }),
    )
    .await?;
    let (anon_pub_item, anon_pub_item_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/items/{key2}/get"),
        json!({}),
    )
    .await?;
    let (anon_pub_hist, anon_pub_hist_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/items/{key2}/history"),
        json!({ "cursor": "", "limit": 50 }),
    )
    .await?;
    let (anon_pub_links, anon_pub_links_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/items/{key2}/links/list"),
        json!({ "cursor": "", "limit": 50 }),
    )
    .await?;
    let (anon_by_repo_miss, _) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        "/tracker/public/projects/by-repository",
        json!({ "repository": "00000000000000000000000000000000" }),
    )
    .await?;

    let (_, admin_hist_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/items/{key2}/history"),
        json!({ "cursor": "", "limit": 50 }),
    )
    .await?;
    let admin_sees_priv_hist = admin_hist_body.to_string().contains(&priv_item_key);
    let anon_pub_item_redacted = !anon_pub_item_body.to_string().contains(&priv_item_key);
    let anon_pub_hist_redacted = !anon_pub_hist_body.to_string().contains(&priv_item_key);
    let anon_pub_links_empty = anon_pub_links_body
        .get("links")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty);

    // lore-portal key is refused (403) on CLI-only tracker.claim even with a valid bearer token.
    let (portal_claim_code, _) = tracker_call(
        ctx,
        front,
        &portal_key,
        &writer.token,
        &format!("/tracker/items/{key2}/claim"),
        json!({ "claimed_for": "", "model": "splitproof", "ttl_secs": 300 }),
    )
    .await?;

    p.check(
        &format!("[TR5{tag}] private 404, anonymous public* reads (lore-portal), private link redacted in publicItem/publicItemHistory/publicItemLinks & lore-portal refused on tracker.claim (403)"),
        lnk_code == 200
            && anon_priv_proj == 404
            && anon_priv_item == 404
            && anon_pub_proj == 200
            && str_of(&anon_pub_proj_body, "key") == pub_key
            && anon_pub_items == 200
            && anon_pub_items_body.get("items").and_then(Value::as_array).is_some_and(|a| a.iter().any(|i| str_of(i, "key") == key2))
            && anon_pub_item == 200
            && anon_pub_item_redacted
            && anon_pub_hist == 200
            && admin_sees_priv_hist
            && anon_pub_hist_redacted
            && anon_pub_links == 200
            && anon_pub_links_empty
            && anon_by_repo_miss == 404
            && portal_claim_code == 403,
        format!("lnk={lnk_code} priv={anon_priv_proj}/{anon_priv_item} pub={anon_pub_proj}/{anon_pub_items} redacted={anon_pub_item_redacted}/{anon_pub_hist_redacted}/{anon_pub_links_empty} admin_hist={admin_sees_priv_hist} by_repo_miss={anon_by_repo_miss} portal_claim={portal_claim_code}"),
    );

    // ---- [TR6] F3 Documents & public doc reads ---------------------------------------
    let plan_slug = format!("tr-plan-{nonce}").to_ascii_lowercase();
    let addresses = format!("Addresses {key2} and {priv_item_key}.");
    let plan_title = format!("Tracker Plan {nonce}");
    let (body_v1, steps_v1, sections_v1) = plan_sync_parts(&plan_title, 0, &[("Implement bridge", None)], &addresses)?;
    let (sync1_code, sync1_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/documents"),
        json!({
            "slug": plan_slug, "doc_type": "plan", "status": "draft",
            "title": plan_title, "body": body_v1, "steps": steps_v1, "sections": sections_v1,
            "expected_version": 0, "on_behalf_of": "", "model": "splitproof",
        }),
    )
    .await?;
    let step_key = sync1_body
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .map(|s| str_of(s, "key"))
        .unwrap_or_default();
    if sync1_code != 200 || step_key.is_empty() {
        bail!("syncDocument v1 failed: {sync1_code} {sync1_body}");
    }

    let (body_v2, steps_v2, sections_v2) =
        plan_sync_parts(&plan_title, 1, &[("Implement bridge", Some(&step_key))], &addresses)?;
    let (sync2_code, sync2_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/documents"),
        json!({
            "slug": plan_slug, "doc_type": "plan", "status": "in progress",
            "title": plan_title, "body": body_v2, "steps": steps_v2, "sections": sections_v2,
            "expected_version": 1, "on_behalf_of": "", "model": "splitproof",
        }),
    )
    .await?;
    if sync2_code != 200 {
        bail!("syncDocument v2 failed: {sync2_code} {sync2_body}");
    }

    let (list_docs_code, list_docs_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/documents/list"),
        json!({ "doc_type": "plan", "query": "", "cursor": "", "limit": 20 }),
    )
    .await?;
    let listed_doc = list_docs_body
        .get("documents")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find(|d| str_of(d, "slug") == plan_slug))
        .cloned()
        .unwrap_or(Value::Null);
    let (doc_dec_code, doc_dec_body) = tracker_call(
        ctx, front, &tracker_key, &admin.token, &format!("/tracker/projects/{pub_id}/documents/decision"),
        json!({ "slug": plan_slug, "decided_by": admin.handle, "what": "Proceed with F3 plan", "quote": "approved", "on_behalf_of": "", "model": "splitproof" }),
    ).await?;
    let (get_doc_code, get_doc_body) = tracker_call(
        ctx,
        front,
        &tracker_key,
        &admin.token,
        &format!("/tracker/projects/{pub_id}/documents/get"),
        json!({ "slug": plan_slug }),
    )
    .await?;
    let (pub_docs_code, pub_docs_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/projects/{pub_id}/documents/list"),
        json!({ "doc_type": "", "query": "", "cursor": "", "limit": 20 }),
    )
    .await?;
    let (pub_doc_code, pub_doc_body) = tracker_public_call(
        ctx,
        front,
        &portal_key,
        &format!("/tracker/public/projects/{pub_id}/documents/get"),
        json!({ "slug": plan_slug }),
    )
    .await?;

    let keys_of = |v: &Value| -> Vec<String> {
        v.get("addresses")
            .and_then(Value::as_array)
            .map(|a| a.iter().map(|i| str_of(i, "key")).collect())
            .unwrap_or_default()
    };
    let get_addrs = keys_of(&get_doc_body);
    let pub_addrs = keys_of(&pub_doc_body);

    let step_item_id: String = sqlx::query_scalar(
        "SELECT i.id::text FROM tracker.items i JOIN tracker.projects p ON p.id = i.project_id WHERE p.id::text = $1 AND p.key || '-' || i.n = $2",
    ).bind(&pub_id).bind(&step_key).fetch_one(pool).await.context("resolve step task item id")?;

    p.check(
        &format!("[TR6{tag}] F3 syncDocument, listDocuments (steps_total/done), getDocument, documentDecision & anonymous publicDocuments/publicDocument (private addresses redacted)"),
        list_docs_code == 200
            && listed_doc.get("steps_total").and_then(Value::as_i64) == Some(1)
            && listed_doc.get("steps_done").and_then(Value::as_i64) == Some(0)
            && doc_dec_code == 200
            && str_of(&doc_dec_body, "document") == plan_slug
            && get_doc_code == 200
            && get_addrs.contains(&key2)
            && get_addrs.contains(&priv_item_key)
            && get_doc_body.get("steps").and_then(Value::as_array).is_some_and(|a| a.iter().any(|s| str_of(s, "key") == step_key))
            && get_doc_body.get("decisions").and_then(Value::as_array).is_some_and(|a| !a.is_empty())
            && pub_docs_code == 200
            && pub_docs_body.get("documents").and_then(Value::as_array).is_some_and(|a| a.iter().any(|d| str_of(d, "slug") == plan_slug))
            && pub_doc_code == 200
            && pub_addrs == vec![key2.clone()],
        format!("list={list_docs_code}/{listed_doc} dec={doc_dec_code} get={get_doc_code}/{get_addrs:?} pub={pub_docs_code}/{pub_doc_code}/{pub_addrs:?}"),
    );

    let f2 = crate::tracker_milestone_checks::Run {
        ctx,
        pool,
        front,
        tag,
        nonce,
        portal_key: &portal_key,
        admin: &admin,
        writer: &writer,
        pub_id: &pub_id,
        item_type: &item_type,
    };
    crate::tracker_milestone_checks::run(&f2, p, &mut state.project_ids).await?;
    crate::tracker_view_checks::run(&f2, p, &tracker_key, &vocab).await?;

    crate::tracker_bridge_checks::run(
        ctx,
        pool,
        p,
        lore,
        front,
        tag,
        nonce,
        &tracker_key,
        &portal_key,
        &admin,
        &pub_id,
        &pub_key,
        &item_type,
        &plan_slug,
        &step_key,
        &step_item_id,
        &mut state.bridge,
    )
    .await
}
