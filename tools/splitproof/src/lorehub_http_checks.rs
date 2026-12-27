//! `[LP1]`-`[LP12]` (tag `m` in the monolith): lorehub's user ops (`lorehubapi::User`,
//! lore-my-repositories step 11; the lock reads, lore-portal-review step 14).
//!
//! The at-risk path is the split's crossing: gateway-svc learns lorehub's `#[http]` routes from
//! lorehub-svc's `describe()` manifest over `LOREHUB_EDGE_ADDR` and dispatches each op Remote to
//! lorehub-svc, which asks authz-svc for the caller's actions and accounts-svc's directory for
//! handles over its stubs. Every call below goes through `front`: gateway-svc in the split, the
//! monolith's own router in parity. Each answer is one only lorehub's handler gives (its reason
//! string, a grant row it wrote), so a gateway that answers for itself (a 404 for an unknown
//! route, a 503 for a dead peer) fails the check. An op error's body is the plain-text reason
//! (`modules/gateway/src/reply.rs` `error_response`), compared whole.
//!
//! Fixtures, by SQL: lorehub's anonymous client `PROOF_LOREHUB_PUBLIC_CLIENT_ID` (the `Proof` fleet's
//! `LOREHUB_PUBLIC_CLIENT_ID` in both topologies), seeded so authz's client check accepts it; a
//! granted repository R on which user A holds lorehub's creator role; a granted repository Q on
//! which A holds the creator role too; and on each a decoy grant of `public-viewer` to a client
//! the fleet does not configure as the anonymous one. B holds nothing on R; C is the member A
//! adds. The fleet runs lorehub with the bridge (the fake loreserver), which holds, before R and Q are
//! registered, R's locks by A and by B and Q's locks by A and by C; the bridge's reconcile copies
//! them into `lorehub.locks`, which the lock ops read, and the pass waits for the four rows.
//!
//! - [LP1] `lorehub.list` as A -> 200 with R, its name and the `owner` action; as B -> 200
//!   without R (a list that ignored grants shows it).
//! - [LP2] `lorehub.members` on R as A -> 200, A the one member under the creator role and
//!   `viewer` grantable; as B -> 404 [`UNKNOWN_REPOSITORY`] (I7: never Forbidden).
//! - [LP3] `lorehub.addMember` as A, C by handle as `viewer` -> 201 naming C, the authz grant
//!   row written, and C's own `lorehub.list` then shows R with `read` and without `owner`.
//! - [LP4] `lorehub.setVisibility` on R as A, public -> 204 and the anonymous client's
//!   `public-viewer` row on R beside the decoy's; private again -> 204, the anonymous client's
//!   row gone and the decoy's kept: the op writes the configured client's grant, no other.
//! - [LP5] `lorehub.create` as A, who holds no global `create-repo` -> 403
//!   [`MAY_NOT_REGISTER`] and no create intent for A: the op ran lorehub's authz check before it
//!   wrote anything. I8 (create Unavailable without a bridge) is not reachable here: the
//!   `Proof` fleet always runs the bridge; lorehub's unit tests prove it.
//! - [LP6] R made public again; `lorehub.publicList` (`auth = "none"`) with the API key and NO
//!   bearer -> 200 listing R under its name with no actions and no `last_push_by`, and not Q,
//!   which only the decoy client and A can read: the list reads the configured client's grants,
//!   not any client's `public-viewer`, nor a user's. Limit 0 -> 400 [`ZERO_LIMIT`], which
//!   only lorehub's handler answers; no API key -> 401.
//! - [LP7] `lorehub.locks` on R as A and as C (a viewer since [LP3]) -> 200 with exactly R's two
//!   locks, each naming R, its owner's id and handle; as B, who cannot read R -> 404
//!   [`UNKNOWN_REPOSITORY`] (a lock read that skipped the read check answers B's page).
//! - [LP8] `lorehub.myLocks` as A -> 200 with exactly A's locks on R and Q, not B's or C's (a page
//!   that dropped the owner filter shows them); as C, who reads R but not Q -> 200 and empty,
//!   though C holds Q's lock (a page that dropped the readable-repositories filter shows it;
//!   C reads R, so the empty-readable shortcut does not answer for it); as B -> 200 and empty.
//! - [LP9] R public since [LP6]; `lorehub.publicUsers` (`auth = "none"`) with a key holding the
//!   `lore-portal` policy `scripts/lib/portal.sh` installs (read as [TR5] reads it) and NO bearer,
//!   ids [A, an unknown user, B] on R -> 200 with [A's handle, "", B's handle]: one handle per id in
//!   the order sent, from accounts' directory (accounts-svc in the split), "" for the unknown one.
//!   The unknown id starts with 00000000 and sorts before any real id, and lorehub sorts the ids
//!   before its lookup, so an answer in sorted order starts with "" and fails every run; on
//!   Q, which only the decoy client and A read -> 404 [`UNKNOWN_REPOSITORY`]: the op asked authz
//!   (authz-svc in the split) for the configured anonymous client's read, not any client's.
//! - [LP10] `lorehub.updateDetails` on R and on Q as A, over the never set description and no topics
//!   -> 204; the same edit of R again -> 409 [`DETAILS_CHANGED`]; as B, who cannot read R -> 404
//!   [`UNKNOWN_REPOSITORY`]. Then `lorehub.publicSearch` (`auth = "none"`) with [LP9]'s key and NO
//!   bearer, for a part of the description in another case and the topic only this pass's R and Q
//!   have -> 200 with exactly R, its description and topics as edited, no actions and no
//!   `last_push_by`: a search that skipped the anonymous client's read (authz-svc in the split) finds Q too.
//! - [LP11] R public since [LP6]; `lorehub.setStar` with [LP9]'s key as B, who holds nothing on R -> 204,
//!   and `lorehub.marks` as B -> 200 starred and not watching: the read is the configured anonymous
//!   client's (authz-svc in the split). On Q, which only the decoy client and A read, both -> 404
//!   [`UNKNOWN_REPOSITORY`]. `lorehub.list` as A then shows R with 1 star and no watcher.
//! - [LP12] `lorehub.commitChange` on R as A with a repository token accounts did not mint -> 200 refused as
//!   `token_refused`, the token not in the answer: lorehub-svc asked accounts-svc whether A is an agent, then whose
//!   the token is. As C, a viewer since [LP3] -> 403 [`MAY_NOT_COMMIT`]; as B -> 404 [`UNKNOWN_REPOSITORY`].
//! - [LP0] / [LP0m] report a fault no check records: a refused fixture write or a failed call.
//!
//! The pass deletes R's and Q's grants and rows (their locks cascade) and A's create intents and
//! drops R and Q from the fake, whether or not it completed; a repository an earlier, crashed
//! run left behind is deleted first, by its name prefix.

use std::time::Duration;

use accountsapi::grant_types::AUTHORIZATION_CODE;
use anyhow::{bail, Context as _, Result};
use authzapi::CREATOR_ROLE;
use lorehubapi::reasons::{DETAILS_CHANGED, MAY_NOT_COMMIT, MAY_NOT_REGISTER, UNKNOWN_REPOSITORY, ZERO_LIMIT};
use processctl::PROOF_LOREHUB_PUBLIC_CLIENT_ID;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::time::Instant;

use crate::lorehub_bridge_checks::{hex, id, wire_lock, FakeLore, Repo};
use crate::tracker_fixture::{drop_seeded_keys, portal_policy, seed_api_key, SeededKey};
use crate::{friends_user, pass_nonce, Ctx, Proof};

/// The authz kind of a Lore repository.
const KIND: &str = "lorehub";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-lore-user-";
/// lorehub's role for the anonymous client.
const PUBLIC_ROLE: &str = "public-viewer";
/// A client holding `public-viewer` on R and Q that no fleet configures as lorehub's anonymous
/// client: [LP4] must leave its grant alone and [LP6] must not list Q for it.
const DECOY_CLIENT: &str = "splitproof-lore-public-decoy";
/// The client API key every call carries but [LP6]'s keyless one.
const API_KEY: &str = "dev-key-client";
/// How long the pass waits for the bridge to copy the fake's locks: a sweep period
/// (`PROOF_LOREHUB_BRIDGE_SWEEP_SECS`) and the reconcile, with room, as [LB3] waits.
const LOCK_WAIT: Duration = Duration::from_secs(45);

/// `[LP1{tag}]`-`[LP12{tag}]` through `front`, `lore` the fake loreserver the fleet's bridge dials.
/// A transport or setup error is ONE named failing check, `[LP0{tag}]`.
pub(super) async fn assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, lore: &FakeLore, front: &str, tag: &str) {
    let nonce = pass_nonce(tag);
    let repository = id(&format!("lp-repo-{nonce}"));
    let private = id(&format!("lp-private-{nonce}"));
    let mut creator = None;
    let mut portal_key = None;
    let outcome = checks(
        ctx,
        pool,
        p,
        lore,
        front,
        &nonce,
        &repository,
        &private,
        &mut creator,
        &mut portal_key,
        tag,
    )
    .await;
    // Rows first, then the fake: a sweep between the two finds no granted R or Q to reconcile.
    let cleanup = match cleanup(pool, &repository, creator.as_deref()).await {
        Ok(()) => cleanup(pool, &private, None).await,
        Err(e) => Err(e),
    };
    // Whatever the repository cleanup did, the seeded key and role go too.
    let dropped = drop_seeded_keys(pool, portal_key.as_slice()).await;
    let cleanup = cleanup.and(dropped);
    lore.forget(&repository);
    lore.forget(&private);
    if let Err(e) = outcome.and(cleanup) {
        p.check(
            &format!("[LP0{tag}] the lorehub user-op pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

/// Deletes the repository's grants and row, and `user`'s create intents; nothing is emitted.
async fn cleanup(pool: &PgPool, repository: &[u8], user: Option<&str>) -> Result<()> {
    sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(KIND)
        .bind(hex(repository))
        .execute(pool)
        .await
        .context("clean up the repository's grants")?;
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(repository)
        .execute(pool)
        .await
        .context("delete the pass's repository")?;
    if let Some(user) = user {
        sqlx::query("DELETE FROM lorehub.repository_intents WHERE user_id = $1")
            .bind(user)
            .execute(pool)
            .await
            .context("clean up the create intents")?;
    }
    Ok(())
}

/// Writes lorehub's anonymous client, a public client (no secret) as accounts stores one; a repeat
/// rewrites it. authz checks a client principal against accounts before it grants it a role.
async fn seed_public_client(pool: &PgPool) -> Result<()> {
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience) \
         VALUES ($1, 'splitproof lore anonymous', $2, $3) \
         ON CONFLICT (client_id) DO UPDATE SET grant_types = EXCLUDED.grant_types, audience = EXCLUDED.audience, \
         secret_digest = NULL",
    )
    .bind(PROOF_LOREHUB_PUBLIC_CLIENT_ID)
    .bind(vec![AUTHORIZATION_CODE.to_string()])
    .bind(accountsapi::SWAROG_AUDIENCE)
    .execute(pool)
    .await
    .context("seed lorehub's anonymous client")?;
    Ok(())
}

/// `POST path` through `front`, with the client API key when `key` and the bearer when
/// `token`, retrying only the gateway's always-on 429. A 2xx body is read as JSON (`Null` when
/// empty); any other as the plain text an op error is, as a JSON string.
async fn post(ctx: &Ctx, front: &str, key: bool, token: Option<&str>, path: &str, body: Value) -> Result<(u16, Value)> {
    post_as(ctx, front, key.then_some(API_KEY), token, path, body).await
}

/// [`post`] with the API key `key`, or none.
async fn post_as(
    ctx: &Ctx,
    front: &str,
    key: Option<&str>,
    token: Option<&str>,
    path: &str,
    body: Value,
) -> Result<(u16, Value)> {
    for _ in 0..15 {
        let mut req = ctx.http.post(format!("{front}{path}")).json(&body);
        if let Some(key) = key {
            req = req.header("X-Api-Key", key);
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
        return Ok((
            code,
            Value::String(
                r.text()
                    .await
                    .with_context(|| format!("read POST {path}'s error body"))?,
            ),
        ));
    }
    bail!("{path} rate-limited out")
}

/// True when an error body is exactly `reason`.
fn is_reason(body: &Value, reason: &str) -> bool {
    body.as_str() == Some(reason)
}

/// The row for `repo` in a `RepositoryPage` body.
fn row<'a>(page: &'a Value, repo: &str) -> Option<&'a Value> {
    page.get("repositories")?
        .as_array()?
        .iter()
        .find(|r| r.get("id").and_then(Value::as_str) == Some(repo))
}

/// The `actions` of a list row.
fn actions(row: &Value) -> Vec<&str> {
    row.get("actions")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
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
    sqlx::query(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)",
    )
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

/// The `(repository, path, owner_id, owner_handle)` of every lock in a `LockPage` body, sorted.
fn lock_rows(page: &Value) -> Vec<(String, String, String, String)> {
    let field = |lock: &Value, key: &str| lock.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
    let mut rows: Vec<_> = page
        .get("locks")
        .and_then(Value::as_array)
        .map(|locks| {
            locks
                .iter()
                .map(|l| {
                    (
                        field(l, "repository"),
                        field(l, "path"),
                        field(l, "owner_id"),
                        field(l, "owner_handle"),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    rows.sort();
    rows
}

/// The `lorehub.locks` rows of `repository`, once there are `want`, or what is there after [`LOCK_WAIT`].
async fn poll_locks(pool: &PgPool, repository: &[u8], want: i64) -> Result<i64> {
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        let found: i64 = sqlx::query_scalar("SELECT count(*) FROM lorehub.locks WHERE repository = $1")
            .bind(repository)
            .fetch_one(pool)
            .await
            .context("count the repository's locks")?;
        if found >= want || Instant::now() >= deadline {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    lore: &FakeLore,
    front: &str,
    nonce: &str,
    repository: &[u8],
    private: &[u8],
    creator: &mut Option<String>,
    portal_key: &mut Option<SeededKey>,
    tag: &str,
) -> Result<()> {
    let leftovers: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lorehub.repositories WHERE name LIKE $1")
        .bind(format!("{NAME_PREFIX}%"))
        .fetch_all(pool)
        .await
        .context("find a repository an earlier run left behind")?;
    for leftover in &leftovers {
        cleanup(pool, leftover, None).await?;
    }
    seed_public_client(pool).await?;
    let a = friends_user(ctx, front, &format!("lp-a-{nonce}@test.local"), &format!("LpA{nonce}")).await?;
    *creator = Some(a.user_id.clone());
    let b = friends_user(ctx, front, &format!("lp-b-{nonce}@test.local"), &format!("LpB{nonce}")).await?;
    let c = friends_user(ctx, front, &format!("lp-c-{nonce}@test.local"), &format!("LpC{nonce}")).await?;
    let repo = hex(repository);
    let name = format!("{NAME_PREFIX}{nonce}");
    let q_repo = hex(private);

    // ---- fixtures: the fake's locks, then R and Q registered and granted, A their creator, the
    // decoy client grants ----
    let branch = id(&format!("lp-branch-{nonce}"));
    let lock = |path: &str, owner: &str| wire_lock(&branch, &Sha256::digest(format!("{path}-{nonce}")), path, owner);
    let (a_path, b_path, q_path, c_path) = (
        "Content/Splitproof/LpA.umap",
        "Content/Splitproof/LpB.umap",
        "Content/Splitproof/LpQ.umap",
        "Content/Splitproof/LpC.umap",
    );
    lore.set(
        repository,
        Repo {
            locks: vec![lock(a_path, &a.user_id), lock(b_path, &b.user_id)],
            ..Default::default()
        },
    );
    lore.set(
        private,
        Repo {
            locks: vec![lock(q_path, &a.user_id), lock(c_path, &c.user_id)],
            ..Default::default()
        },
    );
    let grants = [
        ("user", a.user_id.as_str(), CREATOR_ROLE),
        ("client", DECOY_CLIENT, PUBLIC_ROLE),
    ];
    fixture(pool, repository, &name, &grants).await?;
    fixture(pool, private, &format!("{NAME_PREFIX}private-{nonce}"), &grants).await?;
    let list = json!({"cursor": "", "limit": 100});

    // ---- [LP1] list: A sees R with its actions, B does not -------------------------------------
    let (a_code, a_page) = post(
        ctx,
        front,
        true,
        Some(&a.token),
        "/lorehub/repositories/list",
        list.clone(),
    )
    .await?;
    let (b_code, b_page) = post(
        ctx,
        front,
        true,
        Some(&b.token),
        "/lorehub/repositories/list",
        list.clone(),
    )
    .await?;
    let a_row = row(&a_page, &repo);
    p.check(
        &format!("[LP1{tag}] lorehub.list through {front}: the creator A -> 200 with R, its name and the owner action; B, holding nothing on R -> 200 without R"),
        a_code == 200
            && a_row.is_some_and(|r| r.get("name").and_then(Value::as_str) == Some(name.as_str()) && actions(r).contains(&"owner"))
            && b_code == 200
            && b_page.get("repositories").is_some()
            && row(&b_page, &repo).is_none(),
        format!("a={a_code} a_row={a_row:?} b={b_code} b_has_r={} repository={repo}", row(&b_page, &repo).is_some()),
    );

    // ---- [LP2] members: A reads them, B is NotFound -------------------------------------------
    let path = format!("/lorehub/repositories/{repo}/members/list");
    let (am_code, am) = post(ctx, front, true, Some(&a.token), &path, json!({})).await?;
    let (bm_code, bm) = post(ctx, front, true, Some(&b.token), &path, json!({})).await?;
    let members = am.get("members").and_then(Value::as_array).cloned().unwrap_or_default();
    let grantable: Vec<&str> = am
        .get("grantable")
        .and_then(Value::as_array)
        .map(|g| g.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    p.check(
        &format!("[LP2{tag}] lorehub.members on R through {front}: A -> 200, A the one member under {CREATOR_ROLE} with viewer grantable; B -> 404 {UNKNOWN_REPOSITORY:?} (I7)"),
        am_code == 200
            && members.len() == 1
            && members[0].get("user").and_then(Value::as_str) == Some(a.user_id.as_str())
            && members[0].get("handle").and_then(Value::as_str) == Some(a.handle.as_str())
            && members[0].get("role").and_then(Value::as_str) == Some(CREATOR_ROLE)
            && grantable.contains(&"viewer")
            && bm_code == 404
            && is_reason(&bm, UNKNOWN_REPOSITORY),
        format!("a={am_code} {am} b={bm_code} {bm}"),
    );

    // ---- [LP3] add_member: A gives C viewer -----------------------------------------------------
    let (add_code, added) = post(
        ctx,
        front,
        true,
        Some(&a.token),
        &format!("/lorehub/repositories/{repo}/members"),
        json!({"handle": c.handle, "role": "viewer"}),
    )
    .await?;
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT role FROM authz.grants WHERE kind = $1 AND resource = $2 AND principal_kind = 'user' AND principal_id = $3::uuid::text",
    )
    .bind(KIND)
    .bind(&repo)
    .bind(&c.user_id)
    .fetch_optional(pool)
    .await
    .context("read C's grant on R")?;
    let (c_code, c_page) = post(
        ctx,
        front,
        true,
        Some(&c.token),
        "/lorehub/repositories/list",
        list.clone(),
    )
    .await?;
    let c_actions = row(&c_page, &repo).map(actions);
    p.check(
        &format!("[LP3{tag}] lorehub.addMember on R through {front}: A adds C by handle as viewer -> 201 naming C, the authz grant row viewer, and C's lorehub.list shows R with read and without owner"),
        add_code == 201
            && added.get("user").and_then(Value::as_str) == Some(c.user_id.as_str())
            && added.get("role").and_then(Value::as_str) == Some("viewer")
            && grant.as_deref() == Some("viewer")
            && c_code == 200
            && c_actions.as_ref().is_some_and(|a| a.contains(&"read") && !a.contains(&"owner")),
        format!("add={add_code} {added} grant={grant:?} c_list={c_code} c_actions={c_actions:?}"),
    );

    // ---- [LP4] set_visibility: the anonymous client's grant, written and revoked ---------------
    let visibility = format!("/lorehub/repositories/{repo}/visibility");
    let made_public = json!({"public": true, "shown_public": false});
    let (pub_code, pub_body) = post(ctx, front, true, Some(&a.token), &visibility, made_public.clone()).await?;
    let when_public = client_grants(pool, &repo).await?;
    let (priv_code, priv_body) = post(
        ctx,
        front,
        true,
        Some(&a.token),
        &visibility,
        json!({"public": false, "shown_public": true}),
    )
    .await?;
    let when_private = client_grants(pool, &repo).await?;
    let decoy = (DECOY_CLIENT.to_string(), PUBLIC_ROLE.to_string());
    let anonymous = (PROOF_LOREHUB_PUBLIC_CLIENT_ID.to_string(), PUBLIC_ROLE.to_string());
    let mut want_public = vec![decoy.clone(), anonymous];
    want_public.sort();
    p.check(
        &format!("[LP4{tag}] lorehub.setVisibility on R through {front}: A makes it public -> 204 and {PROOF_LOREHUB_PUBLIC_CLIENT_ID}'s {PUBLIC_ROLE} row on R beside the decoy's; private again -> 204, that row gone and the decoy's kept"),
        pub_code == 204 && when_public == want_public && priv_code == 204 && when_private == [decoy],
        format!("public={pub_code} {pub_body} grants={when_public:?} private={priv_code} {priv_body} grants={when_private:?}"),
    );

    // ---- [LP5] create: A holds no global create-repo -------------------------------------------
    let (create_code, create) = post(
        ctx,
        front,
        true,
        Some(&a.token),
        "/lorehub/repositories",
        json!({"name": format!("{NAME_PREFIX}new-{nonce}"), "description": "", "public": false}),
    )
    .await?;
    let intents: i64 = sqlx::query_scalar("SELECT count(*) FROM lorehub.repository_intents WHERE user_id = $1")
        .bind(&a.user_id)
        .fetch_one(pool)
        .await
        .context("count A's intents")?;
    p.check(
        &format!("[LP5{tag}] lorehub.create through {front}: A without the global create-repo -> 403 {MAY_NOT_REGISTER:?} and no create intent written"),
        create_code == 403 && is_reason(&create, MAY_NOT_REGISTER) && intents == 0,
        format!("code={create_code} {create} intents={intents}"),
    );

    // ---- [LP6] publicList: the API key, no bearer -----------------------------------------------
    // R public again, through the op [LP4] proved; Q stays readable only by A and the decoy client.
    let (again_code, again) = post(ctx, front, true, Some(&a.token), &visibility, made_public).await?;
    let public_list = "/lorehub/public/repositories/list";
    let (list_code, page) = post(ctx, front, true, None, public_list, list.clone()).await?;
    let (zero_code, zero) = post(ctx, front, true, None, public_list, json!({"cursor": "", "limit": 0})).await?;
    let (keyless_code, _) = post(ctx, front, false, None, public_list, list).await?;
    let r_row = row(&page, &repo);
    p.check(
        &format!("[LP6{tag}] lorehub.publicList through {front} with the API key and no bearer, R public again -> 200 listing R by name with no actions and no last_push_by, and not Q (only the decoy client and A read it); limit 0 -> 400 {ZERO_LIMIT:?}; no API key -> 401"),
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

    // ---- [LP9] publicUsers: the portal's key policy, no bearer ---------------------------------
    // R is public since [LP6]; Q stays readable only by A and the decoy client.
    let key = seed_api_key(pool, "lpu", nonce, &portal_policy()?).await?;
    let secret = key.secret.clone();
    *portal_key = Some(key);
    let unknown = format!(
        "00000000-0000-4000-8000-{}",
        &hex(&id(&format!("lp-unknown-{nonce}")))[..12]
    );
    let ids = json!({"ids": [a.user_id, unknown, b.user_id]});
    let users_of = |on: &str| format!("/lorehub/public/repositories/{on}/users");
    let (pu_code, pu) = post_as(ctx, front, Some(&secret), None, &users_of(&repo), ids.clone()).await?;
    let (qu_code, qu) = post_as(ctx, front, Some(&secret), None, &users_of(&q_repo), ids).await?;
    let want_handles = json!([a.handle, "", b.handle]);
    p.check(
        &format!("[LP9{tag}] lorehub.publicUsers through {front} with a lore-portal policy key and no bearer: R (public) and ids [A, unknown, B] -> 200 [A's handle, \"\", B's handle] in the order sent; Q (only the decoy client and A read it) -> 404 {UNKNOWN_REPOSITORY:?}"),
        pu_code == 200
            && pu.get("handles") == Some(&want_handles)
            && qu_code == 404
            && is_reason(&qu, UNKNOWN_REPOSITORY),
        format!("r={pu_code} {pu} want={want_handles} q={qu_code} {qu}"),
    );

    // ---- [LP10] updateDetails, then publicSearch ------------------------------------------------
    // R is public since [LP6]; Q stays readable only by A and the decoy client.
    let topic = format!("lp-{}", &repo[..24]);
    let edit = json!({
        "description": "Splitproof Details",
        "topics": [topic, "proof"],
        "shown_description": null,
        "shown_topics": [],
    });
    let details_of = |on: &str| format!("/lorehub/repositories/{on}/details");
    let (denied_code, denied) = post(ctx, front, true, Some(&b.token), &details_of(&repo), edit.clone()).await?;
    let (edit_code, edited) = post(ctx, front, true, Some(&a.token), &details_of(&repo), edit.clone()).await?;
    let (q_edit_code, q_edited) = post(ctx, front, true, Some(&a.token), &details_of(&q_repo), edit.clone()).await?;
    let (stale_code, stale) = post(ctx, front, true, Some(&a.token), &details_of(&repo), edit).await?;
    let (search_code, found) = post_as(
        ctx,
        front,
        Some(&secret),
        None,
        "/lorehub/public/repositories/search",
        json!({"query": "PROOF det", "topic": topic, "cursor": "", "limit": 100}),
    )
    .await?;
    let found_rows = found.get("repositories").and_then(Value::as_array).map_or(0, Vec::len);
    p.check(
        &format!("[LP10{tag}] lorehub.updateDetails through {front}: B, who cannot read R -> 404 {UNKNOWN_REPOSITORY:?}; A on R and on Q -> 204; A again over the old values -> 409 {DETAILS_CHANGED:?}; lorehub.publicSearch with a lore-portal policy key and no bearer -> 200 with R alone (only the decoy client and A read Q), its new description and topics, no actions and no last_push_by"),
        denied_code == 404
            && is_reason(&denied, UNKNOWN_REPOSITORY)
            && edit_code == 204
            && q_edit_code == 204
            && stale_code == 409
            && is_reason(&stale, DETAILS_CHANGED)
            && search_code == 200
            && found_rows == 1
            && row(&found, &repo).is_some_and(|r| {
                r.get("description").and_then(Value::as_str) == Some("Splitproof Details")
                    && r.get("topics") == Some(&json!([topic, "proof"]))
                    && r.get("actions").and_then(Value::as_array).is_some_and(Vec::is_empty)
                    && r.get("last_push_by").is_none_or(Value::is_null)
            }),
        format!("b={denied_code} {denied} r={edit_code} {edited} q={q_edit_code} {q_edited} stale={stale_code} {stale} search={search_code} {found}"),
    );

    // ---- [LP11] setStar and marks: B, no member of R, over the anonymous client's read ----------
    let star_of = |on: &str| format!("/lorehub/repositories/{on}/star");
    let marks_of = |on: &str| format!("/lorehub/repositories/{on}/marks");
    let (key, b_token) = (Some(secret.as_str()), Some(b.token.as_str()));
    let star = json!({"starred": true});
    let (star_code, starred) = post_as(ctx, front, key, b_token, &star_of(&repo), star.clone()).await?;
    let (marks_code, marks) = post_as(ctx, front, key, b_token, &marks_of(&repo), json!({})).await?;
    let (q_star_code, q_star) = post_as(ctx, front, key, b_token, &star_of(&q_repo), star).await?;
    let (q_marks_code, q_marks) = post_as(ctx, front, key, b_token, &marks_of(&q_repo), json!({})).await?;
    let (counted_code, counted) = post(
        ctx,
        front,
        true,
        Some(&a.token),
        "/lorehub/repositories/list",
        json!({"cursor": "", "limit": 100}),
    )
    .await?;
    let counts = row(&counted, &repo).map(|r| (r.get("stars").cloned(), r.get("watchers").cloned()));
    p.check(
        &format!("[LP11{tag}] lorehub.setStar through {front} as B, no member of the public R -> 204 and lorehub.marks -> 200 starred, not watching; on Q (only the decoy client and A read it) both -> 404 {UNKNOWN_REPOSITORY:?}; lorehub.list as A shows R with 1 star and 0 watchers"),
        star_code == 204
            && marks_code == 200
            && marks == json!({"starred": true, "watching": false})
            && q_star_code == 404
            && is_reason(&q_star, UNKNOWN_REPOSITORY)
            && q_marks_code == 404
            && is_reason(&q_marks, UNKNOWN_REPOSITORY)
            && counted_code == 200
            && counts == Some((Some(json!(1)), Some(json!(0)))),
        format!("star={star_code} {starred} marks={marks_code} {marks} q_star={q_star_code} {q_star} q_marks={q_marks_code} {q_marks} list={counted_code} counts={counts:?}"),
    );

    // ---- [LP12] commitChange: refused by the token, the role and the read check -------------------
    let commit_path = format!("/lorehub/repositories/{repo}/changes");
    let forged = "splitproof-no-token-of-accounts";
    let commit = json!({
        "branch": "1".repeat(32),
        "head": "a".repeat(64),
        "message": "Edit a.txt",
        "files": [{"path": "a.txt", "action": "replace", "content": "Yg=="}],
        "token": forged,
    });
    let (forged_code, refused) = post(ctx, front, true, Some(&a.token), &commit_path, commit.clone()).await?;
    let (viewer_code, viewer) = post(ctx, front, true, Some(&c.token), &commit_path, commit.clone()).await?;
    let (stranger_code, stranger) = post(ctx, front, true, Some(&b.token), &commit_path, commit).await?;
    p.check(
        &format!("[LP12{tag}] lorehub.commitChange on R through {front}: A with a token accounts did not mint -> 200 refused as token_refused, the token not in the answer; C, a viewer -> 403 {MAY_NOT_COMMIT:?}; B, who cannot read R -> 404 {UNKNOWN_REPOSITORY:?}"),
        forged_code == 200
            && refused["state"] == json!("refused")
            && refused["refusal"]["reason"] == json!("token_refused")
            && !refused.to_string().contains(forged)
            && viewer_code == 403
            && is_reason(&viewer, MAY_NOT_COMMIT)
            && stranger_code == 404
            && is_reason(&stranger, UNKNOWN_REPOSITORY),
        format!("a={forged_code} {refused} c={viewer_code} {viewer} b={stranger_code} {stranger}"),
    );

    // ---- [LP7] locks: R's locks for its readers, NotFound for B --------------------------------
    let (r_locks, q_locks) = (
        poll_locks(pool, repository, 2).await?,
        poll_locks(pool, private, 2).await?,
    );
    let locks_path = format!("/lorehub/repositories/{repo}/locks/list");
    let page_req = json!({"branch": "", "cursor": "", "limit": 100});
    let (al_code, al) = post(ctx, front, true, Some(&a.token), &locks_path, page_req.clone()).await?;
    let (cl_code, cl) = post(ctx, front, true, Some(&c.token), &locks_path, page_req.clone()).await?;
    let (bl_code, bl) = post(ctx, front, true, Some(&b.token), &locks_path, page_req.clone()).await?;
    let mine = |path: &str, who: &crate::FriendUser, on: &str| {
        (
            on.to_string(),
            path.to_string(),
            who.user_id.clone(),
            who.handle.clone(),
        )
    };
    let mut want_r = vec![mine(a_path, &a, &repo), mine(b_path, &b, &repo)];
    want_r.sort();
    let named_r = |page: &Value| {
        page.get("locks").and_then(Value::as_array).is_some_and(|locks| {
            locks
                .iter()
                .all(|l| l.get("repository_name").and_then(Value::as_str) == Some(name.as_str()))
        })
    };
    p.check(
        &format!("[LP7{tag}] lorehub.locks on R through {front}, the fake's two locks on R copied by the bridge: A (creator) and C (viewer) -> 200 with exactly R's locks by A and by B, each naming R, its owner's id and handle; B, who cannot read R -> 404 {UNKNOWN_REPOSITORY:?}"),
        r_locks == 2
            && al_code == 200
            && lock_rows(&al) == want_r
            && named_r(&al)
            && cl_code == 200
            && lock_rows(&cl) == want_r
            && named_r(&cl)
            && bl_code == 404
            && is_reason(&bl, UNKNOWN_REPOSITORY),
        format!("lock_rows_r={r_locks} a={al_code} {al} c={cl_code} {cl} b={bl_code} {bl} want={want_r:?}"),
    );

    // ---- [LP8] myLocks: the caller's own locks, in the repositories it reads ------------------
    let my_path = "/lorehub/my-locks/list";
    let my_req = json!({"cursor": "", "limit": 100});
    let (am_code, am) = post(ctx, front, true, Some(&a.token), my_path, my_req.clone()).await?;
    let (cm_code, cm) = post(ctx, front, true, Some(&c.token), my_path, my_req.clone()).await?;
    let (bm_code, bm) = post(ctx, front, true, Some(&b.token), my_path, my_req).await?;
    let mut want_a = vec![mine(a_path, &a, &repo), mine(q_path, &a, &q_repo)];
    want_a.sort();
    p.check(
        &format!("[LP8{tag}] lorehub.myLocks through {front}: A -> 200 with exactly A's locks on R and Q, not B's on R nor C's on Q; C, who reads R but not Q, -> 200 and empty though it holds Q's lock; B, reading neither, -> 200 and empty"),
        q_locks == 2
            && am_code == 200
            && lock_rows(&am) == want_a
            && cm_code == 200
            && lock_rows(&cm).is_empty()
            && cm.get("locks").is_some()
            && bm_code == 200
            && lock_rows(&bm).is_empty()
            && bm.get("locks").is_some(),
        format!("lock_rows_q={q_locks} a={am_code} {am} c={cm_code} {cm} b={bm_code} {bm} want_a={want_a:?}"),
    );
    Ok(())
}
