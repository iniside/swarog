//! `[LP1]`-`[LP6]` (tag `m` in the monolith): lore's player ops (`loreapi::Player`,
//! lore-my-repositories step 11).
//!
//! The at-risk path is the split's crossing: gateway-svc learns lore's `#[http]` routes from
//! lore-svc's `describe()` manifest over `LORE_EDGE_ADDR` and dispatches each op Remote to
//! lore-svc, which asks authz-svc for the caller's actions and accounts-svc's directory for
//! handles over its stubs. Every call below goes through `front`: gateway-svc in the split, the
//! monolith's own router in parity. Each answer is one only lore's handler gives (its reason
//! string, a grant row it wrote), so a gateway that answers for itself (a 404 for an unknown
//! route, a 503 for a dead peer) fails the check. An op error's body is the plain-text reason
//! (`modules/gateway/src/reply.rs` `error_response`), compared whole.
//!
//! Fixtures, by SQL: lore's anonymous client `PROOF_LORE_PUBLIC_CLIENT_ID` (the `Proof` fleet's
//! `LORE_PUBLIC_CLIENT_ID` in both topologies), seeded so authz's client check accepts it; a
//! granted repository R on which player A holds lore's creator role; a granted repository Q on
//! which A holds the creator role too; and on each a decoy grant of `public-viewer` to a client
//! the fleet does not configure as the anonymous one. B holds nothing on R; C is the member A
//! adds. The fleet runs lore with the bridge (the fake loreserver).
//!
//! - [LP1] `lore.list` as A -> 200 with R, its name and the `owner` action; as B -> 200
//!   without R (a list that ignored grants shows it).
//! - [LP2] `lore.members` on R as A -> 200, A the one member under the creator role and
//!   `viewer` grantable; as B -> 404 [`UNKNOWN_REPOSITORY`] (I7: never Forbidden).
//! - [LP3] `lore.addMember` as A, C by handle as `viewer` -> 201 naming C, the authz grant
//!   row written, and C's own `lore.list` then shows R with `read` and without `owner`.
//! - [LP4] `lore.setVisibility` on R as A, public -> 204 and the anonymous client's
//!   `public-viewer` row on R beside the decoy's; private again -> 204, the anonymous client's
//!   row gone and the decoy's kept: the op writes the configured client's grant, no other.
//! - [LP5] `lore.create` as A, who holds no global `create-repo` -> 403
//!   [`MAY_NOT_REGISTER`] and no create intent for A: the op ran lore's authz check before it
//!   wrote anything. I8 (create Unavailable without a bridge) is not reachable here: the
//!   `Proof` fleet always runs the bridge; lore's unit tests prove it.
//! - [LP6] R made public again; `lore.publicList` (`auth = "none"`) with the API key and NO
//!   bearer -> 200 listing R under its name with no actions and no `last_push_by`, and not Q,
//!   which only the decoy client and A can read: the list reads the configured client's grants,
//!   not any client's `public-viewer`, nor a player's. Limit 0 -> 400 [`ZERO_LIMIT`], which
//!   only lore's handler answers; no API key -> 401.
//! - [LP0] / [LP0m] report a fault no check records: a refused fixture write or a failed call.
//!
//! The pass deletes R's and Q's grants and rows and A's create intents, whether or not it
//! completed; a repository an earlier, crashed run left behind is deleted first, by its name
//! prefix.

use std::time::Duration;

use accountsapi::grant_types::AUTHORIZATION_CODE;
use anyhow::{bail, Context as _, Result};
use authzapi::CREATOR_ROLE;
use loreapi::reasons::{MAY_NOT_REGISTER, UNKNOWN_REPOSITORY, ZERO_LIMIT};
use processctl::PROOF_LORE_PUBLIC_CLIENT_ID;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::lore_bridge_checks::{hex, id};
use crate::{friends_player, pass_nonce, Ctx, Proof};

/// The authz kind of a Lore repository.
const KIND: &str = "lore";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-lore-player-";
/// lore's role for the anonymous client.
const PUBLIC_ROLE: &str = "public-viewer";
/// A client holding `public-viewer` on R and Q that no fleet configures as lore's anonymous
/// client: [LP4] must leave its grant alone and [LP6] must not list Q for it.
const DECOY_CLIENT: &str = "splitproof-lore-public-decoy";
/// The client API key every call carries but [LP6]'s keyless one.
const API_KEY: &str = "dev-key-client";

/// `[LP1{tag}]`-`[LP6{tag}]` through `front`. A transport or setup error is ONE named failing
/// check, `[LP0{tag}]`.
pub(super) async fn assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, tag: &str) {
    let nonce = pass_nonce(tag);
    let repository = id(&format!("lp-repo-{nonce}"));
    let private = id(&format!("lp-private-{nonce}"));
    let mut creator = None;
    let outcome = checks(ctx, pool, p, front, &nonce, &repository, &private, &mut creator, tag).await;
    let cleanup = match cleanup(pool, &repository, creator.as_deref()).await {
        Ok(()) => cleanup(pool, &private, None).await,
        Err(e) => Err(e),
    };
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
        .context("clean up the repository's grants")?;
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

/// Writes lore's anonymous client, a public client (no secret) as accounts stores one; a repeat
/// rewrites it. authz checks a client principal against accounts before it grants it a role.
async fn seed_public_client(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience) \
         VALUES ($1, 'splitproof lore anonymous', $2, $3) \
         ON CONFLICT (client_id) DO UPDATE SET grant_types = EXCLUDED.grant_types, audience = EXCLUDED.audience, \
         secret_digest = NULL",
    )
    .bind(PROOF_LORE_PUBLIC_CLIENT_ID)
    .bind(vec![AUTHORIZATION_CODE.to_string()])
    .bind(accountsapi::SWAROG_AUDIENCE)
    .execute(pool)
    .await
    .context("seed lore's anonymous client")?;
    Ok(())
}

/// `POST path` through `front`, with the client API key when `key` and the bearer when
/// `token`, retrying only the gateway's always-on 429. A 2xx body is read as JSON (`Null` when
/// empty); any other as the plain text an op error is, as a JSON string.
async fn post(ctx: &Ctx, front: &str, key: bool, token: Option<&str>, path: &str, body: Value) -> Result<(u16, Value)> {
    for _ in 0..15 {
        let mut req = ctx.http.post(format!("{front}{path}")).json(&body);
        if key {
            req = req.header("X-Api-Key", API_KEY);
        }
        if let Some(token) = token {
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        let r = req.send().await.with_context(|| format!("POST {path}"))?;
        let code = r.status().as_u16();
        if code == 429 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            continue;
        }
        if r.status().is_success() {
            return Ok((code, r.json().await.unwrap_or(Value::Null)));
        }
        return Ok((code, Value::String(r.text().await.with_context(|| format!("read POST {path}'s error body"))?)));
    }
    bail!("{path} rate-limited out")
}

/// True when an error body is exactly `reason`.
fn is_reason(body: &Value, reason: &str) -> bool {
    body.as_str() == Some(reason)
}

/// The row for `repo` in a `RepositoryPage` body.
fn row<'a>(page: &'a Value, repo: &str) -> Option<&'a Value> {
    page.get("repositories")?.as_array()?.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(repo))
}

/// The `actions` of a list row.
fn actions(row: &Value) -> Vec<&str> {
    row.get("actions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default()
}

/// The client grants on `repo` as (client, role), ordered by client.
async fn client_grants(pool: &PgPool, repo: &str) -> Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT principal_id, role FROM authz.grants WHERE kind = $1 AND resource = $2 AND principal_kind = 'client' \
         ORDER BY principal_id",
    )
    .bind(KIND)
    .bind(repo)
    .fetch_all(pool)
    .await
    .context("read the client grants")
}

/// Registers `repository` as granted under `name` and writes `grants` (principal kind, id, role)
/// on it.
async fn fixture(pool: &PgPool, repository: &[u8], name: &str, grants: &[(&str, &str, &str)]) -> Result<()> {
    sqlx::query("INSERT INTO lore.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)")
        .bind(repository)
        .bind(name)
        .execute(pool)
        .await
        .with_context(|| format!("register {name}"))?;
    for (kind, principal, role) in grants {
        sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(KIND)
        .bind(hex(repository))
        .bind(kind)
        .bind(principal)
        .bind(role)
        .execute(pool)
        .await
        .with_context(|| format!("grant {kind} {principal} {role} on {name}"))?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn checks(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, nonce: &str, repository: &[u8], private: &[u8],
    creator: &mut Option<String>, tag: &str) -> Result<()> {
    let leftovers: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lore.repositories WHERE name LIKE $1")
        .bind(format!("{NAME_PREFIX}%"))
        .fetch_all(pool)
        .await
        .context("find a repository an earlier run left behind")?;
    for leftover in &leftovers {
        cleanup(pool, leftover, None).await?;
    }
    seed_public_client(pool).await?;
    let a = friends_player(ctx, front, &format!("lp-a-{nonce}@test.local"), &format!("LpA{nonce}")).await?;
    *creator = Some(a.player_id.clone());
    let b = friends_player(ctx, front, &format!("lp-b-{nonce}@test.local"), &format!("LpB{nonce}")).await?;
    let c = friends_player(ctx, front, &format!("lp-c-{nonce}@test.local"), &format!("LpC{nonce}")).await?;
    let repo = hex(repository);
    let name = format!("{NAME_PREFIX}{nonce}");
    let q_repo = hex(private);

    // ---- fixtures: R and Q registered and granted, A their creator, the decoy client grants ----
    let grants = [("user", a.player_id.as_str(), CREATOR_ROLE), ("client", DECOY_CLIENT, PUBLIC_ROLE)];
    fixture(pool, repository, &name, &grants).await?;
    fixture(pool, private, &format!("{NAME_PREFIX}private-{nonce}"), &grants).await?;
    let list = json!({"cursor": "", "limit": 100});

    // ---- [LP1] list: A sees R with its actions, B does not -------------------------------------
    let (a_code, a_page) = post(ctx, front, true, Some(&a.token), "/lore/repositories/list", list.clone()).await?;
    let (b_code, b_page) = post(ctx, front, true, Some(&b.token), "/lore/repositories/list", list.clone()).await?;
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
    let (am_code, am) = post(ctx, front, true, Some(&a.token), &path, json!({})).await?;
    let (bm_code, bm) = post(ctx, front, true, Some(&b.token), &path, json!({})).await?;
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
            && is_reason(&bm, UNKNOWN_REPOSITORY),
        format!("a={am_code} {am} b={bm_code} {bm}"),
    );

    // ---- [LP3] add_member: A gives C viewer -----------------------------------------------------
    let (add_code, added) = post(ctx, front, true, Some(&a.token), &format!("/lore/repositories/{repo}/members"),
        json!({"handle": c.handle, "role": "viewer"})).await?;
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT role FROM authz.grants WHERE kind = $1 AND resource = $2 AND principal_kind = 'user' AND principal_id = $3::uuid::text",
    )
    .bind(KIND)
    .bind(&repo)
    .bind(&c.player_id)
    .fetch_optional(pool)
    .await
    .context("read C's grant on R")?;
    let (c_code, c_page) = post(ctx, front, true, Some(&c.token), "/lore/repositories/list", list.clone()).await?;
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

    // ---- [LP4] set_visibility: the anonymous client's grant, written and revoked ---------------
    let visibility = format!("/lore/repositories/{repo}/visibility");
    let made_public = json!({"public": true, "shown_public": false});
    let (pub_code, pub_body) = post(ctx, front, true, Some(&a.token), &visibility, made_public.clone()).await?;
    let when_public = client_grants(pool, &repo).await?;
    let (priv_code, priv_body) =
        post(ctx, front, true, Some(&a.token), &visibility, json!({"public": false, "shown_public": true})).await?;
    let when_private = client_grants(pool, &repo).await?;
    let decoy = (DECOY_CLIENT.to_string(), PUBLIC_ROLE.to_string());
    let anonymous = (PROOF_LORE_PUBLIC_CLIENT_ID.to_string(), PUBLIC_ROLE.to_string());
    let mut want_public = vec![decoy.clone(), anonymous];
    want_public.sort();
    p.check(
        &format!("[LP4{tag}] lore.setVisibility on R through {front}: A makes it public -> 204 and {PROOF_LORE_PUBLIC_CLIENT_ID}'s {PUBLIC_ROLE} row on R beside the decoy's; private again -> 204, that row gone and the decoy's kept"),
        pub_code == 204 && when_public == want_public && priv_code == 204 && when_private == [decoy],
        format!("public={pub_code} {pub_body} grants={when_public:?} private={priv_code} {priv_body} grants={when_private:?}"),
    );

    // ---- [LP5] create: A holds no global create-repo -------------------------------------------
    let (create_code, create) = post(ctx, front, true, Some(&a.token), "/lore/repositories",
        json!({"name": format!("{NAME_PREFIX}new-{nonce}"), "description": "", "public": false})).await?;
    let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM lore.repository_intents WHERE player_id = $1")
        .bind(&a.player_id)
        .fetch_one(pool)
        .await
        .context("count A's intents")?;
    p.check(
        &format!("[LP5{tag}] lore.create through {front}: A without the global create-repo -> 403 {MAY_NOT_REGISTER:?} and no create intent written"),
        create_code == 403 && is_reason(&create, MAY_NOT_REGISTER) && intents == 0,
        format!("code={create_code} {create} intents={intents}"),
    );

    // ---- [LP6] publicList: the API key, no bearer -----------------------------------------------
    // R public again, through the op [LP4] proved; Q stays readable only by A and the decoy client.
    let (again_code, again) = post(ctx, front, true, Some(&a.token), &visibility, made_public).await?;
    let public_list = "/lore/public/repositories/list";
    let (list_code, page) = post(ctx, front, true, None, public_list, list.clone()).await?;
    let (zero_code, zero) = post(ctx, front, true, None, public_list, json!({"cursor": "", "limit": 0})).await?;
    let (keyless_code, _) = post(ctx, front, false, None, public_list, list).await?;
    let r_row = row(&page, &repo);
    p.check(
        &format!("[LP6{tag}] lore.publicList through {front} with the API key and no bearer, R public again -> 200 listing R by name with no actions and no last_push_by, and not Q (only the decoy client and A read it); limit 0 -> 400 {ZERO_LIMIT:?}; no API key -> 401"),
        again_code == 204
            && list_code == 200
            && r_row.is_some_and(|r| {
                r.get("name").and_then(Value::as_str) == Some(name.as_str())
                    && r.get("actions").and_then(Value::as_array).is_some_and(Vec::is_empty)
                    && r.get("last_push_by").is_none_or(Value::is_null)
            })
            && row(&page, &q_repo).is_none()
            && zero_code == 400
            && is_reason(&zero, ZERO_LIMIT)
            && keyless_code == 401,
        format!("public_again={again_code} {again} list={list_code} r_row={r_row:?} has_q={} zero={zero_code} {zero} keyless={keyless_code}",
            row(&page, &q_repo).is_some()),
    );
    Ok(())
}
