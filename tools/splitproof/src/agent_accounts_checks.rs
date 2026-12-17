//! [AG1]-[AG6]: agent accounts across the split. A user creates an agent and lists it through
//! gateway-svc, which reaches `accounts.agent_accounts` on accounts-svc's internal edge (the
//! `agent_accounts_rpc::register_server` face and its registry `provide`, proven only here); the
//! parent issues the agent a session under the dev client `dev-game`; the agent writes a tracker
//! item and claims it through gateway-svc -> tracker-svc, which asks accounts-svc's wire-only
//! `accounts.agents` (`Agents::parents_of`) for the parent, so the stored `on_behalf_of` and
//! `claimed_for` are the parent's user id; the parent suspends the agent and its next write is 401
//! within [`REFUSAL_BOUND`] (one `token_state` pull), a new session is refused with
//! `ACCOUNT_SUSPENDED`; the parent deletes the agent.
//!
//! The agent is made a contributor of the project, so a human caller naming the agent's own handle
//! as `on_behalf_of` would pass `named_member`; [AG3]'s 400 for exactly that write is the agent
//! branch of `effective_member` answering, which needs the `parents_of` answer from accounts-svc.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use sqlx::PgPool;

use crate::accounts_token_checks::{until_refused, REFUSAL_BOUND};
use crate::{accounts_me, pass_nonce, register_capture, Ctx, Proof};

pub(super) async fn assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, tag: &str) -> Result<()> {
    let nonce = pass_nonce(tag);
    let held = checks(ctx, pool, p, front, tag, &nonce).await;
    // The parent's global role exists only for this pass; it goes whatever the checks answered.
    let cleanup = sqlx::query(
        "DELETE FROM authz.global_roles WHERE kind = $1 AND principal_kind = 'user' AND principal_id IN \
         (SELECT id::text FROM accounts.users WHERE display_name = $2)",
    )
    .bind(trackerapi::AUTHZ_KIND)
    .bind(parent_name(&nonce))
    .execute(pool)
    .await;
    if let Err(e) = held {
        p.check(
            &format!("[AG0{tag}] agent accounts pass completes"),
            false,
            format!("{e:#}"),
        );
    }
    if let Err(e) = cleanup {
        p.check(
            &format!("[AG0{tag}] agent accounts pass drops its project-creator role"),
            false,
            format!("{e:#}"),
        );
    }
    Ok(())
}

/// The parent's display name, unique per pass so the cleanup finds only this pass's user.
fn parent_name(nonce: &str) -> String {
    format!("AgP{}", &nonce[..8])
}

async fn checks(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, tag: &str, nonce: &str) -> Result<()> {
    let str_of = |v: &serde_json::Value, k: &str| v.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();

    let (pid, ptoken) = register_capture(ctx, front, &format!("ag-{nonce}@test.local"), &parent_name(nonce)).await?;
    let (me_code, me) = accounts_me(ctx, front, &ptoken).await?;
    let parent_handle = str_of(&me, "handle");
    if me_code != 200 || parent_handle.is_empty() {
        bail!("fixture: parent /accounts/me {me_code}: {me}");
    }

    // [AG1] create and list through gateway-svc -> accounts-svc: the agent's row names the parent.
    let (create_code, agent) = call(
        ctx,
        "POST",
        &format!("{front}/accounts/agents"),
        &ptoken,
        serde_json::json!({ "displayName": "AgBot" }),
    )
    .await?;
    let agent_id = str_of(&agent, "id");
    let agent_handle = str_of(&agent, "handle");
    let parent_of: Option<String> =
        sqlx::query_scalar("SELECT parent_id::text FROM accounts.agents WHERE agent_id::text = $1")
            .bind(&agent_id)
            .fetch_optional(pool)
            .await
            .context("read the agent row")?;
    let (list_code, list) = call(
        ctx,
        "GET",
        &format!("{front}/accounts/agents"),
        &ptoken,
        serde_json::Value::Null,
    )
    .await?;
    let listed: Vec<String> = list
        .as_array()
        .map(|a| a.iter().map(|v| str_of(v, "id")).collect())
        .unwrap_or_default();
    p.check(
        &format!("[AG1{tag}] accounts.createAgent and accounts.listAgents through gateway-svc: the agent's row names its parent"),
        create_code == 201
            && !agent_id.is_empty()
            && agent_handle.starts_with("AgBot#")
            && agent.get("suspended").and_then(|v| v.as_bool()) == Some(false)
            && parent_of.as_deref() == Some(pid.as_str())
            && list_code == 200
            && listed == vec![agent_id.clone()],
        format!("create={create_code} agent={agent} parent_of={parent_of:?} pid={pid} list={list_code} listed={listed:?}"),
    );
    if parent_of.as_deref() != Some(pid.as_str()) {
        bail!("fixture: no agent of {pid} ({create_code}: {agent})");
    }

    // [AG2] the parent issues the agent a session under dev-game: its bearer is the agent at
    // /accounts/me, and an agent calling an agent op is 403.
    let issue = serde_json::json!({ "agentId": agent_id, "clientId": accountsapi::DEV_GAME_CLIENT_ID });
    let (issue_code, session) = call(
        ctx,
        "POST",
        &format!("{front}/accounts/agents/session"),
        &ptoken,
        issue.clone(),
    )
    .await?;
    let atoken = str_of(&session, "token");
    let (agent_me_code, agent_me) = accounts_me(ctx, front, &atoken).await?;
    let (agent_list_code, _) = call(
        ctx,
        "GET",
        &format!("{front}/accounts/agents"),
        &atoken,
        serde_json::Value::Null,
    )
    .await?;
    p.check(
        &format!(
            "[AG2{tag}] an agent session under dev-game is the agent at /accounts/me; the agent listing agents is 403"
        ),
        issue_code == 201
            && str_of(&session, "user_id") == agent_id
            && !str_of(&session, "refresh_token").is_empty()
            && agent_me_code == 200
            && str_of(&agent_me, "user_id") == agent_id
            && agent_list_code == 403,
        format!(
            "issue={issue_code} me={agent_me_code} me_id={:?} agent_list={agent_list_code}",
            str_of(&agent_me, "user_id")
        ),
    );
    if agent_me_code != 200 {
        bail!("fixture: no live agent bearer ({issue_code}, me {agent_me_code})");
    }

    // Fixture: the parent may create a project (the global creator role, as an operator grants it),
    // creates one, and makes the agent a contributor so the agent can write there.
    sqlx::query(
        "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) VALUES ($1, 'user', $2, $3) \
         ON CONFLICT DO NOTHING",
    )
    .bind(trackerapi::AUTHZ_KIND)
    .bind(&pid)
    .bind(trackerapi::PROJECT_CREATOR_ROLE)
    .execute(pool)
    .await
    .context("grant the parent project-creator")?;
    let key: String = nonce.bytes().take(8).map(|b| (b'A' + (b % 26)) as char).collect();
    let new_project =
        serde_json::json!({ "key": key, "name": format!("Agents {nonce}"), "description": "", "public": false });
    let (project_code, project) = call(ctx, "POST", &format!("{front}/tracker/projects"), &ptoken, new_project).await?;
    let project_id = str_of(&project, "id");
    let (member_code, member) = call(
        ctx,
        "POST",
        &format!("{front}/tracker/projects/{project_id}/members"),
        &ptoken,
        serde_json::json!({ "handle": agent_handle, "role": trackerapi::CONTRIBUTOR_ROLE }),
    )
    .await?;
    let (vocab_code, vocab) = call(
        ctx,
        "POST",
        &format!("{front}/tracker/vocabulary"),
        &ptoken,
        serde_json::json!({}),
    )
    .await?;
    let item_type = vocab
        .get("types")
        .and_then(|t| t.as_array())
        .and_then(|t| {
            t.iter()
                .find(|v| v.get("archived").and_then(|a| a.as_bool()) == Some(false))
        })
        .map(|v| str_of(v, "name"))
        .unwrap_or_default();
    if project_code != 201 || project_id.is_empty() || member_code != 201 || item_type.is_empty() {
        bail!(
            "fixture: project {project_code} {project}; member {member_code} {member}; vocabulary {vocab_code} {vocab}"
        );
    }
    let items_url = format!("{front}/tracker/projects/{project_id}/items");
    let item = |title: String, on_behalf_of: &str| {
        serde_json::json!({
            "title": title, "body": "", "item_type": item_type, "priority": "", "flags": [], "area": "",
            "owner": "", "delegate": "", "on_behalf_of": on_behalf_of, "model": "splitproof",
            "distinct_because": "splitproof agent pass", "claim_token": "",
        })
    };
    let item_row = |sql: &'static str, id: String| async move {
        sqlx::query_as::<_, (Option<String>, Option<String>)>(sql)
            .bind(id)
            .fetch_optional(pool)
            .await
            .with_context(|| format!("read: {sql}"))
    };

    // [AG3] the agent writes with an empty on_behalf_of: tracker-svc asks accounts-svc's
    // parents_of and stores the parent. Naming the agent's own handle, a project member a human
    // could name, is 400: the agent branch, not named_member, answered.
    let (created_code, created) = call(
        ctx,
        "POST",
        &items_url,
        &atoken,
        item(format!("Agent item {nonce}"), ""),
    )
    .await?;
    let created_item = created.get("created").cloned().unwrap_or_default();
    let (item_id, item_key) = (str_of(&created_item, "id"), str_of(&created_item, "key"));
    let stored = item_row(
        "SELECT on_behalf_of::text, created_by::text FROM tracker.items WHERE id::text = $1",
        item_id.clone(),
    )
    .await?;
    let (own_code, own) = call(
        ctx,
        "POST",
        &items_url,
        &atoken,
        item(format!("Agent own item {nonce}"), &agent_handle),
    )
    .await?;
    p.check(
        &format!("[AG3{tag}] an agent's tracker item through gateway-svc names its parent as on_behalf_of; naming itself is 400"),
        created_code == 200
            && str_of(&created_item, "on_behalf_of") == parent_handle
            && str_of(&created_item, "created_by") == agent_handle
            && stored == Some((Some(pid.clone()), Some(agent_id.clone())))
            && own_code == 400,
        format!("create={created_code} item={created_item} stored={stored:?} pid={pid} agent={agent_id} own={own_code} {own}"),
    );

    // [AG4] the agent claims the item with an empty claimed_for: the claim is held for the parent.
    let (claim_code, claim) = call(
        ctx,
        "POST",
        &format!("{front}/tracker/items/{item_key}/claim"),
        &atoken,
        serde_json::json!({ "claimed_for": "", "model": "splitproof", "ttl_secs": 0 }),
    )
    .await?;
    let claimed = item_row(
        "SELECT claimed_for::text, claimed_by::text FROM tracker.items WHERE id::text = $1",
        item_id,
    )
    .await?;
    p.check(
        &format!("[AG4{tag}] an agent's claim through gateway-svc is held by the agent for its parent"),
        claim_code == 200 && claimed == Some((Some(pid.clone()), Some(agent_id.clone()))),
        format!("claim={claim_code} {claim} stored={claimed:?} pid={pid} agent={agent_id}"),
    );

    // [AG5] the parent suspends the agent: its next write is 401 within one token_state pull, the
    // parent's bearer stays live, and a new session for the agent is refused as suspended.
    let by_id = serde_json::json!({ "agentId": agent_id });
    let (disable_code, disabled) = call(
        ctx,
        "POST",
        &format!("{front}/accounts/agents/disable"),
        &ptoken,
        by_id.clone(),
    )
    .await?;
    let since = Instant::now();
    let probes = AtomicU32::new(0);
    let write = until_refused(since, || {
        let body = item(
            format!("Agent probe {} {nonce}", probes.fetch_add(1, Ordering::Relaxed)),
            "",
        );
        let (items_url, atoken) = (&items_url, &atoken);
        async move { Ok(call(ctx, "POST", items_url, atoken, body).await?.0) }
    })
    .await?;
    let (parent_me, _) = accounts_me(ctx, front, &ptoken).await?;
    let (reissue_code, reissue) =
        call(ctx, "POST", &format!("{front}/accounts/agents/session"), &ptoken, issue).await?;
    let suspension: Option<String> =
        sqlx::query_scalar("SELECT suspended_by FROM accounts.suspensions WHERE user_id::text = $1")
            .bind(&agent_id)
            .fetch_optional(pool)
            .await
            .context("read the agent's suspension")?;
    let suspended_text = accountsapi::ACCOUNT_SUSPENDED.trim_start_matches("accounts: ");
    p.check(
        &format!("[AG5{tag}] a suspended agent's next tracker write is 401 within the pull bound; a new session is ACCOUNT_SUSPENDED"),
        disable_code == 200
            && disabled.get("suspended").and_then(|v| v.as_bool()) == Some(true)
            && suspension.as_deref() == Some("parent")
            && write.refused
            && parent_me == 200
            && reissue_code == 401
            && reissue.as_str().is_some_and(|m| m.contains(suspended_text)),
        format!(
            "disable={disable_code} suspended_by={suspension:?} write=({write}) bound_ms={} parent_me={parent_me} \
             reissue={reissue_code} {reissue}",
            REFUSAL_BOUND.as_millis()
        ),
    );

    // [AG6] the parent deletes the agent: its user and agent rows go and listAgents is empty.
    let (delete_code, _) = call(ctx, "POST", &format!("{front}/accounts/agents/delete"), &ptoken, by_id).await?;
    let users: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.users WHERE id::text = $1")
        .bind(&agent_id)
        .fetch_one(pool)
        .await
        .context("count the agent's user row")?;
    let agents: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.agents WHERE parent_id::text = $1")
        .bind(&pid)
        .fetch_one(pool)
        .await
        .context("count the parent's agents")?;
    let (after_code, after) = call(
        ctx,
        "GET",
        &format!("{front}/accounts/agents"),
        &ptoken,
        serde_json::Value::Null,
    )
    .await?;
    p.check(
        &format!("[AG6{tag}] the parent deletes the agent through gateway-svc: its rows go and listAgents is empty"),
        delete_code == 204
            && users == 0
            && agents == 0
            && after_code == 200
            && after.as_array().is_some_and(|a| a.is_empty()),
        format!("delete={delete_code} users={users} agents={agents} list={after_code} {after}"),
    );
    Ok(())
}

/// One bearer call through a front door with the dev server API key, retrying only past the
/// always-on 429 (the bound `post_json` uses), answering `(status, body)`; a body that is not
/// json (the gateway's plain-text error message) is a json string. A `Null` request body sends none (the GET ops). The key is
/// `dev-key-server` (policy `full`) because this check tests the bearer token, not the API key.
async fn call(
    ctx: &Ctx,
    method: &str,
    url: &str,
    token: &str,
    body: serde_json::Value,
) -> Result<(u16, serde_json::Value)> {
    for _ in 0..15 {
        let req = match method {
            "GET" => ctx.http.get(url),
            _ => ctx.http.post(url),
        }
        .header("X-Api-Key", "dev-key-server")
        .header("Authorization", format!("Bearer {token}"));
        let req = if body.is_null() { req } else { req.json(&body) };
        let r = req.send().await.with_context(|| format!("{method} {url}"))?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        let text = r.text().await.unwrap_or_default();
        let parsed = serde_json::from_str(&text).unwrap_or(serde_json::Value::String(text));
        return Ok((code, parsed));
    }
    bail!("{method} {url} rate-limited out")
}
