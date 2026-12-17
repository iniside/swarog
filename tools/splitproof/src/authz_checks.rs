//! `[DL15]` (the authz purge of a deleted user, both topologies) and `[AZ1e]`-`[AZ4e]` (the
//! authz wire ops over authz-svc's internal edge, split-only).
//!
//! Every authz op is wire-only, so the front door never routes one. The split half of D13 dials
//! authz-svc's INTERNAL mTLS edge directly, the `[GR4e]` convention; the monolith hosts no
//! internal edge, and its half is `modules/authz/src/wire_tests.rs` (the generated glue over an
//! in-process edge). The purge needs no wire op: its fixtures are seeded by SQL, so `[DL15]`
//! runs in both topologies.

use anyhow::{anyhow, bail, Context as _, Result};
use authzapi::{Actions, Holder, HoldersPage, Principal, PrincipalKind, CREATOR_ROLE, UNKNOWN_KIND, USER_DELETED};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::{cursor_at_or_past, envelope_status, friends_user, pass_nonce, Ctx, FriendUser, Proof};

const OWNER: &str = "splitproof";

fn user(id: &str) -> Principal {
    Principal {
        kind: PrincipalKind::User,
        id: id.to_string(),
    }
}

/// A user's grants and global roles on `kind`, the rows the sweep deletes.
async fn principal_rows(pool: &PgPool, kind: &str, user: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM authz.grants \
                  WHERE kind = $1 AND principal_kind = 'user' AND principal_id = $2::uuid::text) \
              + (SELECT count(*) FROM authz.global_roles \
                  WHERE kind = $1 AND principal_kind = 'user' AND principal_id = $2::uuid::text)",
    )
    .bind(kind)
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap_or(-1)
}

async fn grants_on(pool: &PgPool, kind: &str, resource: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(kind)
        .bind(resource)
        .fetch_one(pool)
        .await
        .unwrap_or(-1)
}

/// Deletes every row of `kind`; authz itself never deletes a kind.
async fn drop_kind(pool: &PgPool, kind: &str) {
    for table in ["grants", "global_roles", "dropped_resources", "kinds", "roles"] {
        let _ = sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM authz.{table} WHERE kind = $1"
        )))
        .bind(kind)
        .execute(pool)
        .await;
    }
}

/// Seeds the purge fixture by SQL BEFORE the delete: a kind of this pass, and for each of `s`
/// (deleted) and `t` (the survivor) a grant on its own resource, a grant on one SHARED
/// resource and a global role: three rows each. The shared resource is why a sweep that
/// deleted by resource rather than by principal fails on `t`. Returns the kind.
pub(super) async fn seed_purge(pool: &PgPool, s: &FriendUser, t: &FriendUser, tag: &str) -> Result<String> {
    let kind = format!("splitproof-dl-{}", pass_nonce(tag));
    let mut tx = pool.begin().await?;
    // The kind's creator-role key is DEFERRABLE INITIALLY DEFERRED, as in the first declaration.
    sqlx::query("INSERT INTO authz.kinds (kind, owner, actions, creator_role) VALUES ($1, $2, '{read}', $3)")
        .bind(&kind)
        .bind(OWNER)
        .bind(CREATOR_ROLE)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO authz.roles (kind, name, actions, full_catalog) VALUES ($1, $2, '{}', true)")
        .bind(&kind)
        .bind(CREATOR_ROLE)
        .execute(&mut *tx)
        .await?;
    for (user, own) in [(s, "own-s"), (t, "own-t")] {
        for resource in [own, "shared"] {
            sqlx::query(
                "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
                 VALUES ($1, $2, 'user', $3::uuid::text, $4)",
            )
            .bind(&kind)
            .bind(resource)
            .bind(&user.user_id)
            .bind(CREATOR_ROLE)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
             VALUES ($1, 'user', $2::uuid::text, $3)",
        )
        .bind(&kind)
        .bind(&user.user_id)
        .bind(CREATOR_ROLE)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let (before, survivor) = (
        principal_rows(pool, &kind, &s.user_id).await,
        principal_rows(pool, &kind, &t.user_id).await,
    );
    if before != 3 || survivor != 3 {
        bail!("authz purge fixtures differ: subject={before} survivor={survivor}");
    }
    Ok(kind)
}

/// `[DL15]`: the subject's three rows gone, the survivor's three kept (its grant on the shared
/// resource among them), the tombstone planted and swept, and both cursors at or past the event
/// that drove them.
pub(super) async fn check_purge(
    pool: &PgPool,
    p: &mut Proof,
    (s, t): (&FriendUser, &FriendUser),
    kind: &str,
    (planted, swept): (bool, bool),
    (deleted, fire): (&str, &str),
    tag: &str,
) -> Result<()> {
    let after = principal_rows(pool, kind, &s.user_id).await;
    let survivor = principal_rows(pool, kind, &t.user_id).await;
    let shared = grants_on(pool, kind, "shared").await;
    let tomb = cursor_at_or_past(pool, "authz.user-deleted.v1", deleted).await;
    let sweep = cursor_at_or_past(pool, "authz.purge-on-scheduler.v1", fire).await;
    p.check(&format!("[DL15{tag}] authz: the subject's 2 grants and global role gone, the survivor's 3 rows kept (the shared resource's grant among them), both cursors advanced"),
        after == 0 && survivor == 3 && shared == 1 && planted && swept && tomb == 1 && sweep == 1,
        format!("after={after} survivor={survivor} shared={shared} planted={planted} swept={swept} tomb={tomb} sweep={sweep} kind={kind}"));
    drop_kind(pool, kind).await;
    Ok(())
}

/// One op over the edge: the envelope's `(status, err, value)`.
pub(super) async fn call(client: &edge::Client, method: &str, req: Value) -> Result<(String, String, Value)> {
    let raw = client
        .call_raw(method, req.to_string().as_bytes())
        .await
        .map_err(|e| anyhow!("{method} over authz-svc's edge: {e}"))?;
    let v: Value = serde_json::from_slice(&raw).with_context(|| format!("{method}: the answer is not JSON"))?;
    let status = envelope_status(&v).unwrap_or("").to_string();
    let err = v.get("err").and_then(Value::as_str).unwrap_or("").to_string();
    Ok((status, err, v.get("value").cloned().unwrap_or(Value::Null)))
}

/// `[AZ1e]`-`[AZ4e]` over authz-svc's internal edge, with transport errors collapsed into ONE
/// named failing check, `[AZ0e]`.
pub(super) async fn edge_assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, addr: std::net::SocketAddr) {
    if let Err(e) = edge_checks(ctx, pool, p, front, addr).await {
        p.check("[AZ0e] the authz edge pass ran to completion", false, format!("{e:#}"));
    }
}

async fn edge_checks(ctx: &Ctx, pool: &PgPool, p: &mut Proof, front: &str, addr: std::net::SocketAddr) -> Result<()> {
    let nonce = pass_nonce("");
    let kind = format!("splitproof-az-{nonce}");
    // Live users: a grant asks accounts' Directory (accounts-svc, over authz-svc's own stub)
    // before anything else. `w` is live in accounts but recorded deleted in authz.
    let a = friends_user(ctx, front, &format!("az-a-{nonce}@test.local"), &format!("AzA{nonce}")).await?;
    let w = friends_user(ctx, front, &format!("az-w-{nonce}@test.local"), &format!("AzW{nonce}")).await?;
    let ca = edge::DevCA::load(
        ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
        ctx.ca_key.to_str().context("CA key path not UTF-8")?,
    )
    .map_err(|e| anyhow!("load dev CA: {e}"))?;
    let client = edge::Client::dial(addr, &ca)
        .await
        .map_err(|e| anyhow!("dial authz-svc edge: {e}"))?;
    let result = edge_ops(pool, p, &client, &kind, &a, &w).await;
    client.close();
    drop_kind(pool, &kind).await;
    result
}

async fn edge_ops(
    pool: &PgPool,
    p: &mut Proof,
    client: &edge::Client,
    kind: &str,
    a: &FriendUser,
    w: &FriendUser,
) -> Result<()> {
    // ---- [AZ1e] declare_kind, grant, actions, holders ------------------------------------
    let declared = call(
        client,
        "authz.declareKind",
        json!({"kind": kind, "owner": OWNER, "actions": ["read", "write"]}),
    )
    .await?;
    let catalog: Option<Vec<String>> = sqlx::query_scalar("SELECT actions FROM authz.kinds WHERE kind = $1")
        .bind(kind)
        .fetch_optional(pool)
        .await?;
    // A role edit is not on the wire: `reader` is seeded by SQL, NOT `full_catalog`, so its
    // answer is its stored actions filtered by the catalog.
    sqlx::query(
        "INSERT INTO authz.roles (kind, name, actions, full_catalog) VALUES ($1, 'reader', '{read,write}', false)",
    )
    .bind(kind)
    .execute(pool)
    .await?;
    let granted = call(
        client,
        "authz.grant",
        json!({"kind": kind, "resource": "r1", "principal": user(&a.user_id), "role": "reader"}),
    )
    .await?;
    let row: Option<String> = sqlx::query_scalar(
        "SELECT role FROM authz.grants WHERE kind = $1 AND resource = 'r1' AND principal_kind = 'user' AND principal_id = $2::uuid::text",
    )
    .bind(kind)
    .bind(&a.user_id)
    .fetch_optional(pool)
    .await?;
    let actions = call(
        client,
        "authz.actions",
        json!({"principal": user(&a.user_id), "kind": kind, "resource": "r1"}),
    )
    .await?;
    let holders = call(
        client,
        "authz.holders",
        json!({"kind": kind, "resource": "r1", "cursor": null, "limit": 10}),
    )
    .await?;
    let want_actions = serde_json::to_value(Actions {
        global: vec![],
        resource: vec!["read".into(), "write".into()],
    })?;
    let want_holders = serde_json::to_value(HoldersPage {
        holders: vec![Holder {
            principal: user(&a.user_id),
            role: "reader".into(),
            global: false,
        }],
        next: None,
    })?;
    p.check(
        "[AZ1e] authz.declareKind, grant, actions and holders over authz-svc's internal edge -> Ok + the declared catalog, the grant row, its actions and its one holder",
        declared.0 == "Ok"
            && catalog == Some(vec!["read".to_string(), "write".to_string()])
            && granted.0 == "Ok"
            && row.as_deref() == Some("reader")
            && actions.0 == "Ok"
            && actions.2 == want_actions
            && holders.0 == "Ok"
            && holders.2 == want_holders,
        format!("declare={declared:?} catalog={catalog:?} grant={granted:?} row={row:?} actions={actions:?} holders={holders:?} kind={kind}"),
    );

    // ---- [AZ2e] the catalog filter --------------------------------------------------------
    // `reader` still stores `write`; the redeclare drops it from the answer at once.
    let redeclared = call(
        client,
        "authz.declareKind",
        json!({"kind": kind, "owner": OWNER, "actions": ["read"]}),
    )
    .await?;
    let narrowed = call(
        client,
        "authz.actions",
        json!({"principal": user(&a.user_id), "kind": kind, "resource": "r1"}),
    )
    .await?;
    let want_narrowed = serde_json::to_value(Actions {
        global: vec![],
        resource: vec!["read".into()],
    })?;
    p.check(
        "[AZ2e] a redeclare without write -> the same authz.actions over the edge answers read only",
        redeclared.0 == "Ok" && narrowed.0 == "Ok" && narrowed.2 == want_narrowed,
        format!("redeclare={redeclared:?} actions={narrowed:?}"),
    );

    // ---- [AZ3e] UNKNOWN_KIND keeps its message ----------------------------------------------
    // The edge's own unknown-method answer is NotFound too; a caller tells them apart by `err`.
    let undeclared = format!("{kind}-none");
    let unknown = call(
        client,
        "authz.actions",
        json!({"principal": user(&a.user_id), "kind": undeclared, "resource": null}),
    )
    .await?;
    p.check(
        "[AZ3e] authz.actions on an undeclared kind over the edge -> NotFound with the UNKNOWN_KIND message",
        unknown.0 == "NotFound" && unknown.1 == UNKNOWN_KIND,
        format!("answer={unknown:?}"),
    );

    // ---- [AZ4e] the tombstone write guard ---------------------------------------------------
    // `w` is live in accounts, so the Directory check passes; the tombstone is planted by SQL as
    // `authz.user-deleted.v1` plants it. The next sweep finds no rows of `w` to delete.
    sqlx::query("INSERT INTO authz.purged_users (user_id) VALUES ($1::uuid) ON CONFLICT DO NOTHING")
        .bind(&w.user_id)
        .execute(pool)
        .await?;
    let refused = call(
        client,
        "authz.grant",
        json!({"kind": kind, "resource": "r2", "principal": user(&w.user_id), "role": "reader"}),
    )
    .await?;
    let rows = grants_on(pool, kind, "r2").await;
    p.check(
        "[AZ4e] authz.grant naming a user authz recorded deleted, over the edge -> Conflict with the USER_DELETED message AND no row written",
        refused.0 == "Conflict" && refused.1 == USER_DELETED && rows == 0,
        format!("answer={refused:?} rows={rows} user={}", w.user_id),
    );
    Ok(())
}
