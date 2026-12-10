//! `[LP1]`-`[LP6]` (tag `m` in the monolith): lore's player ops (`loreapi::Player`,
//! lore-my-repositories step 11).
//!
//! The at-risk path is the split's crossing: gateway-svc learns lore's `#[http]` routes from
//! lore-svc's `describe()` manifest over `LORE_EDGE_ADDR` and dispatches each op Remote to
//! lore-svc, which asks authz-svc for the caller's actions and accounts-svc's directory for
//! handles over its stubs. Every call below goes through `front`: gateway-svc in the split, the
//! monolith's own router in parity. Each answer is one only lore's handler gives (its reason
//! string, a grant row it wrote), so a gateway that answers for itself (a 404 for an unknown
//! route, a 503 for a dead peer) fails the check.
//!
//! Fixtures, by SQL: a granted repository R on which player A holds lore's creator role, and a
//! decoy grant of `public-viewer` on R to a client the fleet never configured. B holds nothing
//! on R; C is the member A adds. The `Proof` fleet runs lore without `LORE_PUBLIC_CLIENT_ID`
//! and with the bridge (the fake loreserver), in both topologies.
//!
//! - [LP1] `lore.list` as A -> 200 with R, its name and the `owner` action; as B -> 200
//!   without R (a list that ignored grants shows it).
//! - [LP2] `lore.members` on R as A -> 200, A the one member under the creator role and
//!   `viewer` grantable; as B -> 404 [`UNKNOWN_REPOSITORY`] (I7: never Forbidden).
//! - [LP3] `lore.addMember` as A, C by handle as `viewer` -> 201 naming C, the authz grant
//!   row written, and C's own `lore.list` then shows R with `read` and without `owner`.
//! - [LP4] `lore.setVisibility` on R as A, public -> 400 [`PUBLIC_NOT_CONFIGURED`] and no
//!   grant on R for any client but the decoy: no anonymous client is configured.
//! - [LP5] `lore.create` as A, who holds no global `create-repo` -> 403
//!   [`MAY_NOT_REGISTER`] and no create intent for A: the op ran lore's authz check before it
//!   wrote anything. I8 (create Unavailable without a bridge) is not reachable here: the
//!   `Proof` fleet always runs the bridge; lore's unit tests prove it.
//! - [LP6] `lore.publicList` (`auth = "none"`) with the API key and NO bearer -> 200 and an
//!   empty page (R's decoy client grant does not count: no anonymous client is configured);
//!   limit 0 -> 400 [`ZERO_LIMIT`], which only lore's handler answers; no API key -> 401.
//! - [LP0] / [LP0m] report a fault no check records: a refused fixture write or a failed call.
//!
//! The pass deletes R's grants and row and A's create intents, whether or not it completed; a
//! repository an earlier, crashed run left behind is deleted first, by its name prefix.

use std::time::Duration;

use anyhow::{bail, Context as _, Result};
use authzapi::CREATOR_ROLE;
use loreapi::reasons::{MAY_NOT_REGISTER, PUBLIC_NOT_CONFIGURED, UNKNOWN_REPOSITORY, ZERO_LIMIT};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lore_bridge_checks::{hex, id};
use crate::{friends_call, friends_player, pass_nonce, Ctx, Proof};

/// The authz kind of a Lore repository.
const KIND: &str = "lore";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-lore-player-";
/// The client the decoy `public-viewer` grant names; no fleet configures it as lore's anonymous
/// client, so [LP6] must not list R for it.
const DECOY_CLIENT: &str = "splitproof-lore-public-decoy";

/// `[LP1{tag}]`-`[LP6{tag}]` through `front`. A transport or setup error is ONE named failing
/// check, `[LP0{tag}]`.
pub(super) async fn assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, tag: &str) {
    let nonce = pass_nonce(tag);
    let repository = id(&format!("lp-repo-{nonce}"));
    let mut creator = None;
    let outcome = checks(ctx, pool, p, front, &nonce, &repository, &mut creator, tag).await;
    let cleanup = cleanup(pool, &repository, creator.as_deref()).await;
    if let Err(e) = outcome.and(cleanup) {
        p.check(&format!("[LP0{tag}] the lore player-op pass ran to completion"), false, format!("{e:#}"));
    }
}

/// Deletes the repository's grants and row, and `player`'s create intents; nothing is emitted.
async fn cleanup(pool: &PgPool, repository: &[u8], player: Option<&str>) -> Result<()> {
    sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(KIND)
        .bind(hex(repository))
        .execute(pool)
        .await
        .context("clean up R's grants")?;
    sqlx::query("DELETE FROM lore.repositories WHERE id = $1")
        .bind(repository)
        .execute(pool)
        .await
        .context("delete the pass's repository")?;
    if let Some(player) = player {
        sqlx::query("DELETE FROM lore.repository_intents WHERE player_id = $1")
            .bind(player)
            .execute(pool)
            .await
            .context("clean up the create intents")?;
    }
    Ok(())
}

/// True when a string anywhere in `value` is `reason`: the reason travels in the error body,
/// whatever its envelope.
fn names(value: &Value, reason: &str) -> bool {
    match value {
        Value::String(s) => s == reason,
        Value::Array(items) => items.iter().any(|v| names(v, reason)),
        Value::Object(map) => map.values().any(|v| names(v, reason)),
        _ => false,
    }
}

/// The row for `repo` in a `RepositoryPage` body.
fn row<'a>(page: &'a Value, repo: &str) -> Option<&'a Value> {
    page.get("repositories")?.as_array()?.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(repo))
}

/// The `actions` of a list row.
fn actions(row: &Value) -> Vec<&str> {
    row.get("actions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// `POST /lore/public/repositories/list` with the client API key (`key`) and NO bearer,
/// retrying only the gateway's always-on 429.
async fn public_list(ctx: &Ctx, front: &str, key: Option<&str>, limit: u32) -> Result<(u16, Value)> {
    for _ in 0..15 {
        let mut req = ctx
            .http
            .post(format!("{front}/lore/public/repositories/list"))
            .json(&json!({"cursor": "", "limit": limit}));
        if let Some(key) = key {
            req = req.header("X-Api-Key", key);
        }
        let r = req.send().await.context("POST /lore/public/repositories/list")?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        return Ok((code, r.json().await.unwrap_or(Value::Null)));
    }
    bail!("/lore/public/repositories/list rate-limited out")
}

#[allow(clippy::too_many_arguments)]
async fn checks(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, nonce: &str, repository: &[u8],
    creator: &mut Option<String>, tag: &str) -> Result<()> {
    let leftovers: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lore.repositories WHERE name LIKE $1")
        .bind(format!("{NAME_PREFIX}%"))
        .fetch_all(pool)
        .await
        .context("find a repository an earlier run left behind")?;
    for leftover in &leftovers {
        cleanup(pool, leftover, None).await?;
    }
    let a = friends_player(ctx, front, &format!("lp-a-{nonce}@test.local"), &format!("LpA{nonce}")).await?;
    *creator = Some(a.player_id.clone());
    let b = friends_player(ctx, front, &format!("lp-b-{nonce}@test.local"), &format!("LpB{nonce}")).await?;
    let c = friends_player(ctx, front, &format!("lp-c-{nonce}@test.local"), &format!("LpC{nonce}")).await?;
    let repo = hex(repository);
    let name = format!("{NAME_PREFIX}{nonce}");

    // ---- fixtures: R registered and granted, A its creator, the decoy client grant --------------
    sqlx::query("INSERT INTO lore.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)")
        .bind(repository)
        .bind(&name)
        .execute(pool)
        .await
        .context("register the pass's repository")?;
    for (kind, principal, role) in [("user", a.player_id.as_str(), CREATOR_ROLE), ("client", DECOY_CLIENT, "public-viewer")] {
        sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(KIND)
        .bind(&repo)
        .bind(kind)
        .bind(principal)
        .bind(role)
        .execute(pool)
        .await
        .with_context(|| format!("grant {kind} {principal} {role} on R"))?;
    }
    let list = json!({"cursor": "", "limit": 100});

    // ---- [LP1] list: A sees R with its actions, B does not -------------------------------------
    let (a_code, a_page) = friends_call(ctx, front, &a.token, Method::POST, "/lore/repositories/list", Some(list.clone())).await?;
    let (b_code, b_page) = friends_call(ctx, front, &b.token, Method::POST, "/lore/repositories/list", Some(list.clone())).await?;
    let a_row = row(&a_page, &repo);
    p.check(
        &format!("[LP1{tag}] lore.list through {front}: the creator A -> 200 with R, its name and the owner action; B, holding nothing on R -> 200 without R"),
        a_code == 200
            && a_row.is_some_and(|r| r.get("name").and_then(Value::as_str) == Some(name.as_str()) && actions(r).contains(&"owner"))
            && b_code == 200
            && b_page.get("repositories").is_some()
            && row(&b_page, &repo).is_none(),
        format!("a={a_code} a_row={a_row:?} b={b_code} b_has_r={} repository={repo}", row(&b_page, &repo).is_some()),
    );

    // ---- [LP2] members: A reads them, B is NotFound -------------------------------------------
    let path = format!("/lore/repositories/{repo}/members/list");
    let (am_code, am) = friends_call(ctx, front, &a.token, Method::POST, &path, Some(json!({}))).await?;
    let (bm_code, bm) = friends_call(ctx, front, &b.token, Method::POST, &path, Some(json!({}))).await?;
    let members = am.get("members").and_then(Value::as_array).cloned().unwrap_or_default();
    let grantable: Vec<&str> =
        am.get("grantable").and_then(Value::as_array).map(|g| g.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    p.check(
        &format!("[LP2{tag}] lore.members on R through {front}: A -> 200, A the one member under {CREATOR_ROLE} with viewer grantable; B -> 404 {UNKNOWN_REPOSITORY:?} (I7)"),
        am_code == 200
            && members.len() == 1
            && members[0].get("player").and_then(Value::as_str) == Some(a.player_id.as_str())
            && members[0].get("handle").and_then(Value::as_str) == Some(a.handle.as_str())
            && members[0].get("role").and_then(Value::as_str) == Some(CREATOR_ROLE)
            && grantable.contains(&"viewer")
            && bm_code == 404
            && names(&bm, UNKNOWN_REPOSITORY),
        format!("a={am_code} {am} b={bm_code} {bm}"),
    );

    // ---- [LP3] add_member: A gives C viewer -----------------------------------------------------
    let (add_code, added) = friends_call(ctx, front, &a.token, Method::POST, &format!("/lore/repositories/{repo}/members"),
        Some(json!({"handle": c.handle, "role": "viewer"}))).await?;
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT role FROM authz.grants WHERE kind = $1 AND resource = $2 AND principal_kind = 'user' AND principal_id = $3::uuid::text",
    )
    .bind(KIND)
    .bind(&repo)
    .bind(&c.player_id)
    .fetch_optional(pool)
    .await
    .context("read C's grant on R")?;
    let (c_code, c_page) = friends_call(ctx, front, &c.token, Method::POST, "/lore/repositories/list", Some(list.clone())).await?;
    let c_actions = row(&c_page, &repo).map(actions);
    p.check(
        &format!("[LP3{tag}] lore.addMember on R through {front}: A adds C by handle as viewer -> 201 naming C, the authz grant row viewer, and C's lore.list shows R with read and without owner"),
        add_code == 201
            && added.get("player").and_then(Value::as_str) == Some(c.player_id.as_str())
            && added.get("role").and_then(Value::as_str) == Some("viewer")
            && grant.as_deref() == Some("viewer")
            && c_code == 200
            && c_actions.as_ref().is_some_and(|a| a.contains(&"read") && !a.contains(&"owner")),
        format!("add={add_code} {added} grant={grant:?} c_list={c_code} c_actions={c_actions:?}"),
    );

    // ---- [LP4] set_visibility: no anonymous client configured ----------------------------------
    let (vis_code, vis) = friends_call(ctx, front, &a.token, Method::POST, &format!("/lore/repositories/{repo}/visibility"),
        Some(json!({"public": true, "shown_public": false}))).await?;
    let clients: Vec<String> = sqlx::query_scalar(
        "SELECT principal_id FROM authz.grants WHERE kind = $1 AND resource = $2 AND principal_kind = 'client' ORDER BY principal_id",
    )
    .bind(KIND)
    .bind(&repo)
    .fetch_all(pool)
    .await
    .context("read R's client grants")?;
    p.check(
        &format!("[LP4{tag}] lore.setVisibility on R through {front}: A makes it public with LORE_PUBLIC_CLIENT_ID unset -> 400 PUBLIC_NOT_CONFIGURED and no client grant on R but the decoy"),
        vis_code == 400 && names(&vis, PUBLIC_NOT_CONFIGURED) && clients == [DECOY_CLIENT],
        format!("code={vis_code} {vis} client_grants={clients:?}"),
    );

    // ---- [LP5] create: A holds no global create-repo -------------------------------------------
    let (create_code, create) = friends_call(ctx, front, &a.token, Method::POST, "/lore/repositories",
        Some(json!({"name": format!("{NAME_PREFIX}new-{nonce}"), "description": "", "public": false}))).await?;
    let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM lore.repository_intents WHERE player_id = $1")
        .bind(&a.player_id)
        .fetch_one(pool)
        .await
        .context("count A's intents")?;
    p.check(
        &format!("[LP5{tag}] lore.create through {front}: A without the global create-repo -> 403 {MAY_NOT_REGISTER:?} and no create intent written"),
        create_code == 403 && names(&create, MAY_NOT_REGISTER) && intents == 0,
        format!("code={create_code} {create} intents={intents}"),
    );

    // ---- [LP6] publicList: the API key, no bearer -----------------------------------------------
    let (pub_code, pub_page) = public_list(ctx, front, Some("dev-key-client"), 100).await?;
    let (zero_code, zero) = public_list(ctx, front, Some("dev-key-client"), 0).await?;
    let (keyless_code, _) = public_list(ctx, front, None, 100).await?;
    let empty = pub_page.get("repositories").and_then(Value::as_array).is_some_and(Vec::is_empty)
        && pub_page.get("next").and_then(Value::as_str) == Some("");
    p.check(
        &format!("[LP6{tag}] lore.publicList through {front} with the API key and no bearer -> 200 and an empty page (LORE_PUBLIC_CLIENT_ID unset; R's decoy client grant not listed), limit 0 -> 400 {ZERO_LIMIT:?}; no API key -> 401"),
        pub_code == 200 && empty && zero_code == 400 && names(&zero, ZERO_LIMIT) && keyless_code == 401,
        format!("code={pub_code} {pub_page} zero={zero_code} {zero} keyless={keyless_code}"),
    );
    Ok(())
}
