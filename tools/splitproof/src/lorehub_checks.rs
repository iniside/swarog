//! `[LO1]`-`[LO3e]`: the `lorehub` resource kind's declaration (lore-skeleton step 3).
//!
//! `lorehub` declares kind `lorehub` from `start`, retrying until authz accepts it; its `/readyz`
//! check `lorehub-catalog` is red until then. In the split the declaration is lorehub-svc's only call
//! through its authz stub, so lorehub-svc's `/readyz` 200 is the proof that `declare_kind` crossed
//! lorehub-svc -> authz-svc. A 200 body names no check, so `[LO1]` also reads what the declaration
//! wrote: the kind's owner, its eleven actions and its creator role. The owner and actions are
//! restated here, not imported from `modules/lorehub`, so a declaration that drifts fails.
//!
//! Which red catches a wrong declaration depends on the database. A kind already held by the
//! right owner answers a wrong owner Conflict: `lorehub-catalog` stays red and the harness's boot
//! gate (`Ctx::wait_healthy`, and the monolith's own `/readyz` wait) fails the run before any
//! named check. An undeclared kind is created as declared, and a wrong action set from the right
//! owner is stored over the old one, so the boot is green and `[LO1]` fails on the owner or the
//! actions.
//!
//! `[LO2e]`/`[LO3e]` dial authz-svc's internal edge, the `[AZ1e]` convention, and are
//! split-only: the monolith hosts no internal edge. They prove authz-svc answers for kind `lorehub`
//! and that its creator role carries the whole catalog. `grant_creator`, `actions`,
//! `resources_for` and `drop_resource` THROUGH lorehub-svc's stub are not exercised here; Step 6's
//! split proof drives them.

use anyhow::{anyhow, Context as _, Result};
use authzapi::{Principal, PrincipalKind, CREATOR_ROLE};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::authz_checks::call;
use crate::{friends_user, pass_nonce, Ctx, Proof};

const KIND: &str = "lorehub";
const OWNER: &str = "lorehub";
/// The catalog `lorehub` declares (plan decision L2), sorted.
pub(super) const ACTIONS: [&str; 11] = [
    "admin",
    "create-repo",
    "migrate",
    "obliterate",
    "owner",
    "presign",
    "push-protected",
    "read",
    "review",
    "set-protected",
    "write",
];

fn sorted(mut actions: Vec<String>) -> Vec<String> {
    actions.sort();
    actions
}

fn catalog() -> Vec<String> {
    ACTIONS.iter().map(|a| a.to_string()).collect()
}

/// `[LO1{tag}]` against `base` (lorehub-svc in the split, the monolith in parity), then, with
/// `edge` (authz-svc's internal edge, split only), `[LO2e]`/`[LO3e]`. A transport or setup
/// error is ONE named failing check, `[LO0{tag}]`.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    base: &str,
    front: &str,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) {
    if let Err(e) = checks(ctx, pool, p, base, front, edge, tag).await {
        p.check(
            &format!("[LO0{tag}] the lorehub catalog pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    base: &str,
    front: &str,
    edge: Option<std::net::SocketAddr>,
    tag: &str,
) -> Result<()> {
    // ---- [LO1] readiness and the declared kind ---------------------------------------------
    let rdy = ctx
        .http
        .get(format!("{base}/readyz"))
        .send()
        .await
        .context("GET /readyz")?;
    let status = rdy.status();
    let body = rdy.text().await.unwrap_or_default();
    let row: Option<(String, Vec<String>, Option<String>)> =
        sqlx::query_as("SELECT owner, actions, creator_role FROM authz.kinds WHERE kind = $1")
            .bind(KIND)
            .fetch_optional(pool)
            .await?;
    let role: Option<bool> = sqlx::query_scalar("SELECT full_catalog FROM authz.roles WHERE kind = $1 AND name = $2")
        .bind(KIND)
        .bind(CREATOR_ROLE)
        .fetch_optional(pool)
        .await?;
    let declared = row.as_ref().is_some_and(|(owner, actions, creator)| {
        owner == OWNER && sorted(actions.clone()) == catalog() && creator.as_deref() == Some(CREATOR_ROLE)
    });
    p.check(
        &format!("[LO1{tag}] {base} /readyz 200 (lorehub-catalog green: declare_kind answered Ok) AND authz.kinds holds kind lorehub, owner lorehub, the eleven actions, creator role {CREATOR_ROLE} (full_catalog)"),
        status.is_success() && declared && role == Some(true),
        format!("readyz={status} body={body:?} kind={row:?} creator_full_catalog={role:?}"),
    );

    let Some(addr) = edge else {
        return Ok(());
    };
    let nonce = pass_nonce("");
    let a = friends_user(ctx, front, &format!("lo-a-{nonce}@test.local"), &format!("LoA{nonce}")).await?;
    let ca = edge::DevCA::load(
        ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
        ctx.ca_key.to_str().context("CA key path not UTF-8")?,
    )
    .map_err(|e| anyhow!("load dev CA: {e}"))?;
    let client = edge::Client::dial(addr, &ca)
        .await
        .map_err(|e| anyhow!("dial authz-svc edge: {e}"))?;
    let resource = format!("splitproof-lo-{nonce}");
    let result = edge_ops(pool, p, &client, &a.user_id, &resource).await;
    client.close();
    let _ = sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(KIND)
        .bind(&resource)
        .execute(pool)
        .await;
    result
}

/// The `Actions` lists of an `authz.actions` answer, each sorted.
fn lists(value: &Value) -> Option<(Vec<String>, Vec<String>)> {
    let list = |key: &str| -> Option<Vec<String>> {
        let items = value.get(key)?.as_array()?;
        items
            .iter()
            .map(|v| v.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .map(sorted)
    };
    Some((list("global")?, list("resource")?))
}

async fn edge_ops(pool: &PgPool, p: &mut Proof, client: &edge::Client, user: &str, resource: &str) -> Result<()> {
    let principal = Principal {
        kind: PrincipalKind::User,
        id: user.to_string(),
    };

    // ---- [LO2e] authz-svc knows kind lorehub; a fresh user holds nothing on the resource ---
    // An undeclared kind is NotFound UNKNOWN_KIND; the empty lists are the baseline [LO3e]'s
    // ten are measured against.
    let before = call(
        client,
        "authz.actions",
        json!({"principal": principal, "kind": KIND, "resource": resource}),
    )
    .await?;
    p.check(
        "[LO2e] authz.actions for kind lorehub over authz-svc's internal edge, before any grant -> Ok + nothing held",
        before.0 == "Ok" && lists(&before.2) == Some((vec![], vec![])),
        format!("answer={before:?} resource={resource}"),
    );

    // ---- [LO3e] the creator grant carries the whole catalog -------------------------------
    let granted = call(
        client,
        "authz.grantCreator",
        json!({"kind": KIND, "resource": resource, "principal": principal}),
    )
    .await?;
    let row: Option<String> = sqlx::query_scalar(
        "SELECT role FROM authz.grants WHERE kind = $1 AND resource = $2 AND principal_kind = 'user' AND principal_id = $3::uuid::text",
    )
    .bind(KIND)
    .bind(resource)
    .bind(user)
    .fetch_optional(pool)
    .await?;
    let after = call(
        client,
        "authz.actions",
        json!({"principal": principal, "kind": KIND, "resource": resource}),
    )
    .await?;
    p.check(
        "[LO3e] authz.grantCreator on kind lorehub then authz.actions over authz-svc's internal edge -> Ok, a creator grant row, and the resource answer is all ten catalog actions",
        granted.0 == "Ok" && row.as_deref() == Some(CREATOR_ROLE) && after.0 == "Ok" && lists(&after.2) == Some((vec![], catalog())),
        format!("grant={granted:?} row={row:?} actions={after:?} resource={resource}"),
    );
    Ok(())
}
