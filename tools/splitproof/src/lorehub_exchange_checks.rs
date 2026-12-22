//! `[LX1]`-`[LX4]`: the Lore token exchange (lore-token-exchange step 7), RFC 8693 at accounts'
//! `/token`: a user's login access token traded for a token of one Lore repository.
//!
//! The at-risk paths are the split's two dials to authz-svc. lorehub-svc's authz stub carries lorehub's
//! `declare_resource_server`, built from the fleet's `LORE_AUDIENCE` and `LORE_RESOURCE_TEMPLATE`
//! (the exported `processctl::PROOF_LORE_*`, asserted here, never copied), and accounts-svc's
//! optional authz stub carries the exchange's `resource_access`. The monolith runs the same pass on
//! its own router, both calls in-process.
//!
//! - [LX1] lorehub's `/readyz` is 200 (its `lorehub-resource-server` check is green) and
//!   `authz.resource_servers` holds lorehub's row: the fleet's audience and template, `urc-{id}`,
//!   wildcard `urc-*`, required action `read` and the eight Lore actions (the catalog without `create-repo`).
//!   The split boots on a wiped database and [`forget_declaration`] deletes that row before the
//!   monolith boots, so the row exists only if that boot's lorehub declared it.
//! - [LX2] a public client created through the portal with `authorization_code` and the exchange
//!   grant gets a login access token by the code flow; the user is granted lorehub's creator role on a
//!   fresh 32-hex repository (split: `authz.grantCreator` over authz-svc's internal edge, as [LO3e]
//!   does; monolith: SQL, since it hosts no internal edge). The exchange answers 200 with the
//!   access-token URN as `issued_token_type` and no refresh token, and the minted token has `aud`
//!   `PROOF_LORE_AUDIENCE`, the subject's `sub`, `sid` and `client_id`, `resources` the one grant
//!   `urc-<hex>` with exactly the eight actions, and an `exp` after its `iat` and not past the
//!   subject's. The creator role holds the whole catalog, so `create-repo` absent is authz's
//!   intersection with the server's actions.
//! - [LX3] the same exchange for another fresh repository, on which the user holds nothing ->
//!   400 `access_denied` and no token.
//! - [LX4] (split) accounts-svc passed its `/readyz` boot gate before authz-svc was spawned (the
//!   harness spawns the fleet in order, one gate at a time) and is ready now. A `stub:authz` check is
//!   seeded `probe pending` and turns green only on a probe that reaches authz-svc, so a stub that
//!   contributed one would have kept accounts-svc out of the fleet. The boot order is asserted, so a
//!   reordered fleet fails here instead of proving nothing.
//! - [LX0] / [LX0m] report only a fault no check records: a transport error, a failed database
//!   read or write, or a fixture the exchange needs (the client, the user, the login token, the
//!   grant) missing.
//!
//! Break runs (each a full splitproof run, then reverted; 2026-11-29, step 7; the green run had
//! every [LX] check and [SK5]/[SK5m] green and no new or stale red):
//! - Four breaks in one run: the fleet's two `LOREHUB_*` inserts for lorehub-svc dropped
//!   (`tools/processctl/src/fleet.rs`), accounts-svc's optional authz stub removed
//!   (`cmd/accounts-svc/src/lib.rs`), and in authz's `resource_access`
//!   (`modules/authz/src/service.rs`) the `server.actions` filter and the `required_action`
//!   `Denied` branch dropped. LX1 red (`row=None`), LX2 and LX3 red (`token=503
//!   error="temporarily_unavailable"`), LX2m red (`token=200`, the permission carrying
//!   `create-repo`), LX3m red (`token=200 token_minted=true`); LX1m and LX4 green, the rest as
//!   the baseline.
//! - accounts-svc's authz stub made `Stub::new` (`cmd/accounts-svc/src/lib.rs`): the run stopped
//!   at the boot gate, `accounts-svc did not become healthy on :8084`, before any check; [LX4]
//!   asserts the boot order that makes that gate the proof.

use std::net::SocketAddr;

use accountsapi::grant_types::{AUTHORIZATION_CODE, TOKEN_EXCHANGE};
use accountsapi::TOKEN_TYPE_ACCESS;
use anyhow::{anyhow, bail, Context as _, Result};
use authzapi::{Principal, PrincipalKind, CREATOR_ROLE};
use processctl::{PROOF_LORE_AUDIENCE, PROOF_LORE_RESOURCE_TEMPLATE};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::authz_checks::call;
use crate::lorehub_checks::ACTIONS;
use crate::oidc_code_checks::{create_client, jwt_parts, login_access_token, post_form, s, Auth, REDIRECT_URI, TOKEN};
use crate::{pass_nonce, post_json, Ctx, Proof, USER_PASSWORD};

const KIND: &str = "lorehub";
/// How a Lore server names a repository in a token, restated (not imported from `modules/lorehub`)
/// so a declaration that drifts fails.
const RESOURCE_ID_TEMPLATE: &str = "urc-{id}";
const RESOURCE_WILDCARD: &str = "urc-*";
const REQUIRED_ACTION: &str = "read";
/// The one catalog action no repository token carries.
const CREATE_REPO: &str = "create-repo";
/// The `X-Forwarded-For` client of the pass's hosted sign-in, from TEST-NET-3 and used by no
/// other check, so no sign-in bucket another check drained can refuse it.
const SIGN_IN_CLIENT: &str = "203.0.113.82";

/// Where the pass runs, and so how it reaches lorehub and grants the creator role.
pub(super) enum Topology {
    /// lorehub-svc's own front, and authz-svc's internal edge at this address.
    Split { authz_edge: SocketAddr },
    /// The monolith's router, which hosts lorehub and has no internal edge.
    Monolith,
}

/// The eight actions a Lore token may carry, sorted: lorehub's catalog without `create-repo`.
fn token_actions() -> Vec<String> {
    ACTIONS
        .iter()
        .filter(|a| **a != CREATE_REPO)
        .map(|a| a.to_string())
        .collect()
}

fn sorted(mut actions: Vec<String>) -> Vec<String> {
    actions.sort();
    actions
}

/// Deletes lorehub's `authz.resource_servers` row the split's lorehub-svc wrote ahead of the monolith's
/// boot, so [LX1m] sees only a row the monolith's lorehub declared. A database authz never migrated
/// has no table and nothing to forget.
pub(super) async fn forget_declaration(pool: &PgPool) -> Result<()> {
    let table: Option<String> = sqlx::query_scalar("SELECT to_regclass('authz.resource_servers')::text")
        .fetch_one(pool)
        .await
        .context("look up authz.resource_servers")?;
    if table.is_some() {
        sqlx::query("DELETE FROM authz.resource_servers WHERE kind = $1")
            .bind(KIND)
            .execute(pool)
            .await
            .context("forget lorehub's resource server")?;
    }
    Ok(())
}

/// `[LX1{tag}]`-`[LX3{tag}]` through `front` (gateway-svc in the split, the monolith in parity),
/// and `[LX4]` in the split. A transport or setup error is ONE named failing check, `[LX0{tag}]`.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    topology: Topology,
    tag: &str,
) {
    if let Err(e) = checks(ctx, pool, p, front, admin, &topology, tag).await {
        p.check(
            &format!("[LX0{tag}] the Lore token exchange pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

/// The exchange's subject: the client it was issued to, its user, the token and its claims.
struct Subject {
    client_id: String,
    user: String,
    token: String,
    claims: Value,
}

async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    topology: &Topology,
    tag: &str,
) -> Result<()> {
    // ---- [LX1] lorehub's readiness and the row its declaration wrote ------------------------
    let base = match topology {
        Topology::Split { .. } => format!("http://127.0.0.1:{}", ctx.http_port("lorehub-svc")),
        Topology::Monolith => front.to_string(),
    };
    let rdy = ctx
        .http
        .get(format!("{base}/readyz"))
        .send()
        .await
        .context("GET lorehub /readyz")?;
    let status = rdy.status();
    let body = rdy.text().await.unwrap_or_default();
    let row: Option<(String, String, String, String, String, Vec<String>)> = sqlx::query_as(
        "SELECT audience, resource_template, resource_id_template, resource_wildcard, required_action, actions \
         FROM authz.resource_servers WHERE kind = $1",
    )
    .bind(KIND)
    .fetch_optional(pool)
    .await
    .context("read lorehub's resource server")?;
    let declared = row
        .as_ref()
        .is_some_and(|(audience, template, id_template, wildcard, required, actions)| {
            audience == PROOF_LORE_AUDIENCE
                && template == PROOF_LORE_RESOURCE_TEMPLATE
                && id_template == RESOURCE_ID_TEMPLATE
                && wildcard == RESOURCE_WILDCARD
                && required == REQUIRED_ACTION
                && sorted(actions.clone()) == token_actions()
        });
    p.check(
        &format!("[LX1{tag}] {base} /readyz 200 AND this boot's lorehub declared authz.resource_servers kind lorehub: audience {PROOF_LORE_AUDIENCE}, template {PROOF_LORE_RESOURCE_TEMPLATE}, {RESOURCE_ID_TEMPLATE}, wildcard {RESOURCE_WILDCARD}, required action {REQUIRED_ACTION}, the eight actions without {CREATE_REPO}"),
        status.is_success() && declared,
        format!("readyz={status} body={body:?} row={row:?}"),
    );

    // ---- [LX4] accounts-svc's authz stub adds no readiness check ----------------------------
    if let Topology::Split { .. } = topology {
        accounts_ready_before_authz(ctx, p).await?;
    }

    // The client, the user and its login access token: fixtures of [LX2]/[LX3].
    let nonce = pass_nonce(tag);
    let fields = [
        ("grant_types", AUTHORIZATION_CODE),
        ("grant_types", TOKEN_EXCHANGE),
        ("redirect_uris", REDIRECT_URI),
        ("scopes", "openid"),
    ];
    let created = create_client(admin, front, pool, &format!("Lx exchange {nonce}"), &fields).await?;
    let client_id = match &created.row {
        Some(row) if created.status == 303 => row.client_id.clone(),
        _ => bail!("fixture: Create client with the exchange grant: {}", created.detail()),
    };
    let email = format!("lx-{nonce}@test.local");
    let password = format!("{USER_PASSWORD}-{nonce}");
    let register = json!({ "email": email, "password": password, "displayName": "LxA", "clientId": accountsapi::DEV_GAME_CLIENT_ID });
    let (reg_code, reg) = post_json(ctx, &format!("{front}/accounts/register"), register).await?;
    let user = s(&reg, "user_id");
    if !(200..300).contains(&reg_code) || user.is_empty() {
        bail!("fixture: /accounts/register -> {reg_code} {reg}");
    }
    let token = login_access_token(ctx, front, &client_id, &email, &password, &nonce, SIGN_IN_CLIENT).await?;
    let claims = jwt_parts(&token).1;
    let subject = Subject {
        client_id,
        user,
        token,
        claims,
    };

    let (granted, ungranted) = (repository(&nonce, "granted"), repository(&nonce, "ungranted"));
    grant_creator(ctx, pool, topology, &subject.user, &granted).await?;
    let result = exchanges(ctx, p, front, &subject, &granted, &ungranted, tag).await;
    let cleanup = sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(KIND)
        .bind(&granted)
        .execute(pool)
        .await
        .map(|_| ())
        .context("delete the pass's creator grant");
    result.and(cleanup)
}

/// `[LX2]` and `[LX3]`: the exchange for the repository the user holds the creator role on, then
/// for one it holds nothing on.
async fn exchanges(
    ctx: &Ctx,
    p: &mut Proof,
    front: &str,
    subject: &Subject,
    granted: &str,
    ungranted: &str,
    tag: &str,
) -> Result<()> {
    let (code, body) = exchange(ctx, front, subject, granted).await?;
    let (header, claims) = jwt_parts(&s(&body, "access_token"));
    let want = json!([{ "resource_id": RESOURCE_ID_TEMPLATE.replace("{id}", granted), "permission": token_actions() }]);
    let resources = sorted_permissions(&claims["resources"]);
    let (iat, exp, subject_exp) = (
        claims["iat"].as_i64(),
        claims["exp"].as_i64(),
        subject.claims["exp"].as_i64(),
    );
    let lifetime = matches!((iat, exp, subject_exp), (Some(iat), Some(exp), Some(cap)) if iat < exp && exp <= cap);
    let sid = s(&claims, "sid");
    p.check(
        &format!("[LX2{tag}] the exchange for a repository the user holds lorehub's creator role on -> 200, a Bearer at+jwt with aud {PROOF_LORE_AUDIENCE}, the subject's sub, sid and client_id, resources [urc-<id>: the eight actions, no {CREATE_REPO}], exp after iat and not past the subject's, no refresh token"),
        code == 200
            && s(&body, "token_type") == "Bearer"
            && s(&body, "issued_token_type") == TOKEN_TYPE_ACCESS
            && s(&body, "refresh_token").is_empty()
            && s(&header, "typ") == "at+jwt"
            && s(&claims, "aud") == PROOF_LORE_AUDIENCE
            && s(&claims, "sub") == subject.user
            && !sid.is_empty()
            && sid == s(&subject.claims, "sid")
            && s(&claims, "client_id") == subject.client_id
            && resources == want
            && lifetime,
        format!(
            "token={code} error={:?} issued_token_type={:?} refresh={} typ={:?} aud={:?} sub_is_user={} sid_is_subjects={} \
             client_is_subjects={} resources={resources} iat={iat:?} exp={exp:?} subject_exp={subject_exp:?} repository={granted}",
            s(&body, "error"),
            s(&body, "issued_token_type"),
            !s(&body, "refresh_token").is_empty(),
            s(&header, "typ"),
            s(&claims, "aud"),
            s(&claims, "sub") == subject.user,
            !sid.is_empty() && sid == s(&subject.claims, "sid"),
            s(&claims, "client_id") == subject.client_id,
        ),
    );

    let (code, body) = exchange(ctx, front, subject, ungranted).await?;
    p.check(
        &format!(
            "[LX3{tag}] the exchange for a repository the user holds nothing on -> 400 access_denied and no token"
        ),
        code == 400 && s(&body, "error") == "access_denied" && s(&body, "access_token").is_empty(),
        format!(
            "token={code} error={:?} token_minted={} repository={ungranted}",
            s(&body, "error"),
            !s(&body, "access_token").is_empty()
        ),
    );
    Ok(())
}

/// POSTs the token exchange for `repository`'s resource URL as the subject's public client.
async fn exchange(ctx: &Ctx, front: &str, subject: &Subject, repository: &str) -> Result<(u16, Value)> {
    let resource = PROOF_LORE_RESOURCE_TEMPLATE.replace("{id}", repository);
    let form = [
        ("grant_type", TOKEN_EXCHANGE),
        ("subject_token", subject.token.as_str()),
        ("subject_token_type", TOKEN_TYPE_ACCESS),
        ("resource", resource.as_str()),
    ];
    post_form(
        ctx,
        &format!("{front}{TOKEN}"),
        &Auth::Public(&subject.client_id),
        &form,
    )
    .await
}

/// Grants `user` lorehub's creator role on `repository`: over authz-svc's internal edge in the
/// split, by SQL in the monolith.
async fn grant_creator(ctx: &Ctx, pool: &PgPool, topology: &Topology, user: &str, repository: &str) -> Result<()> {
    let Topology::Split { authz_edge } = topology else {
        sqlx::query(
            "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
             VALUES ($1, $2, 'user', $3::uuid::text, $4)",
        )
        .bind(KIND)
        .bind(repository)
        .bind(user)
        .bind(CREATOR_ROLE)
        .execute(pool)
        .await
        .context("seed the creator grant")?;
        return Ok(());
    };
    let ca = edge::DevCA::load(
        ctx.ca_cert.to_str().context("CA cert path not UTF-8")?,
        ctx.ca_key.to_str().context("CA key path not UTF-8")?,
    )
    .map_err(|e| anyhow!("load dev CA: {e}"))?;
    let client = edge::Client::dial(*authz_edge, &ca)
        .await
        .map_err(|e| anyhow!("dial authz-svc edge: {e}"))?;
    let principal = Principal {
        kind: PrincipalKind::User,
        id: user.to_string(),
    };
    let answer = call(
        &client,
        "authz.grantCreator",
        json!({"kind": KIND, "resource": repository, "principal": principal}),
    )
    .await;
    client.close();
    let answer = answer?;
    if answer.0 != "Ok" {
        bail!("fixture: authz.grantCreator over authz-svc's edge -> {answer:?}");
    }
    Ok(())
}

/// `[LX4]`: accounts-svc's place in the boot order against authz-svc's, and its readiness now.
async fn accounts_ready_before_authz(ctx: &Ctx, p: &mut Proof) -> Result<()> {
    let at = |name: &str| ctx.fleet.services().iter().position(|svc| svc.name == name);
    let (accounts, authz) = (at("accounts-svc"), at("authz-svc"));
    let url = format!("http://127.0.0.1:{}/readyz", ctx.http_port("accounts-svc"));
    let rdy = ctx.http.get(&url).send().await.context("GET accounts-svc /readyz")?;
    let status = rdy.status();
    let body = rdy.text().await.unwrap_or_default();
    p.check(
        "[LX4] accounts-svc passed its /readyz boot gate before authz-svc was spawned and is ready now: its optional authz stub adds no stub:authz check",
        accounts.is_some() && authz.is_some() && accounts < authz && status.is_success(),
        format!("boot_index accounts-svc={accounts:?} authz-svc={authz:?} readyz={status} body={body:?}"),
    );
    Ok(())
}

/// A 32-hex repository id (Lore's 16-byte id) fresh to this pass.
fn repository(nonce: &str, label: &str) -> String {
    Sha256::digest(format!("lx-{nonce}-{label}").as_bytes())[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// `resources` with each grant's `permission` sorted, so the compare ignores the catalog order
/// authz answers in.
fn sorted_permissions(resources: &Value) -> Value {
    let mut resources = resources.clone();
    for grant in resources.as_array_mut().into_iter().flatten() {
        if let Some(permission) = grant.get_mut("permission").and_then(Value::as_array_mut) {
            permission.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
    }
    resources
}
