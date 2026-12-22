//! `[AP1]`-`[AP3]` (tag `m` in the monolith): editable `profile_name` / `show_profile_name`,
//! own-session listing and revocation (`accounts.listSessions` / `accounts.revokeSession`), and
//! Personal Access Tokens (`accounts.createPat` / `accounts.listPats` / `accounts.revokePat`)
//! exchanged at `/accounts/oidc/token` with owner-grant narrowing and live JWT invalidation.

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use lore_wire::lore::user::v1::{user_service_client::UserServiceClient, UserGetRequest};
use processctl::{PROOF_LORE_AUDIENCE, PROOF_LORE_RESOURCE_TEMPLATE};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;
use tonic::{transport::Endpoint, Code};

use crate::accounts_token_checks::{until_refused, PROBE_GAP, REFUSAL_BOUND};
use crate::lorehub_bridge_checks::{hex, id};
use crate::oidc_code_checks::{create_client, jwt_parts, post_form, s, Auth, REDIRECT_URI, TOKEN};
use crate::{
    accounts_me, friends_call, friends_user, handle_shape_ok, pass_nonce, post_json, Ctx, Proof, USER_PASSWORD,
};

const LOREHUB_KIND: &str = "lorehub";
const AUTHORIZATION_CODE: &str = "authorization_code";
const TOKEN_EXCHANGE: &str = "urn:ietf:params:oauth:grant-type:token-exchange";
const TOKEN_TYPE_PAT: &str = "urn:swarog:params:oauth:token-type:pat";
const RPC_DEADLINE: Duration = Duration::from_secs(20);

pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) {
    let nonce = pass_nonce(tag);
    let repo_a = id(&format!("ap-a-{nonce}"));
    let repo_b = id(&format!("ap-b-{nonce}"));
    let outcome = checks(ctx, pool, p, front, admin, &nonce, &repo_a, &repo_b, tag).await;
    let cleanup = match cleanup_repo(pool, &repo_a).await {
        Ok(()) => cleanup_repo(pool, &repo_b).await,
        Err(e) => Err(e),
    };
    if let Err(e) = outcome.and(cleanup) {
        p.check(
            &format!("[AP0{tag}] accounts profile, session, and PAT checks ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    nonce: &str,
    repo_a: &[u8],
    repo_b: &[u8],
    tag: &str,
) -> Result<()> {
    let email_a = format!("ap-a-{nonce}@test.local");
    let display_a = format!("ApA{nonce}");
    let user_a = friends_user(ctx, front, &email_a, &display_a).await?;
    let email_b = format!("ap-b-{nonce}@test.local");
    let display_b = format!("ApB{nonce}");
    let user_b = friends_user(ctx, front, &email_b, &display_b).await?;

    let repo_a_hex = hex(repo_a);
    let repo_b_hex = hex(repo_b);
    seed_repo(pool, repo_a, &format!("splitproof-ap-a-{nonce}"), &user_a.user_id).await?;
    seed_repo(pool, repo_b, &format!("splitproof-ap-b-{nonce}"), &user_a.user_id).await?;

    // [AP1] updateProfile sets profile_name + show_profile_name on accounts.me and lorehub.users
    // while keeping the immutable Name#1234 handle intact.
    let (up_code, up_body) = friends_call(
        ctx,
        front,
        &user_a.token,
        Method::POST,
        "/accounts/profile",
        Some(json!({ "profile_name": "Ada Lovelace", "show_profile_name": true })),
    )
    .await?;
    let (me_code, me_body) = accounts_me(ctx, front, &user_a.token).await?;
    let (lu_code, lu_body) = friends_call(
        ctx,
        front,
        &user_a.token,
        Method::POST,
        &format!("/lorehub/repositories/{repo_a_hex}/users"),
        Some(json!({ "ids": [user_a.user_id] })),
    )
    .await?;
    let lu_user = lu_body
        .get("users")
        .and_then(Value::as_array)
        .and_then(|rows| rows.first());
    let ap1_ok = up_code == 200
        && s(&up_body, "profile_name") == "Ada Lovelace"
        && up_body.get("show_profile_name").and_then(Value::as_bool) == Some(true)
        && s(&up_body, "handle") == user_a.handle
        && handle_shape_ok(&s(&up_body, "handle"))
        && me_code == 200
        && s(&me_body, "profile_name") == "Ada Lovelace"
        && me_body.get("show_profile_name").and_then(Value::as_bool) == Some(true)
        && s(&me_body, "handle") == user_a.handle
        && s(&me_body, "display_name") == display_a
        && lu_code == 200
        && lu_user.is_some_and(|u| {
            s(u, "id") == user_a.user_id
                && s(u, "handle") == user_a.handle
                && s(u, "display_name") == display_a
                && s(u, "profile_name") == "Ada Lovelace"
                && u.get("show_profile_name").and_then(Value::as_bool) == Some(true)
        });
    p.check(
        &format!(
            "[AP1{tag}] accounts.updateProfile updates profile_name and show_profile_name on accounts.me and lorehub.users without changing handle"
        ),
        ap1_ok,
        format!("up=({up_code},{up_body}) me=({me_code},{me_body}) lu=({lu_code},{lu_body})"),
    );

    // [AP2] listSessions shows live sessions with metadata; revokeSession kills own second session
    // and invalidates its token while cross-user revoke returns revoked: false.
    let (login2_code, login2_body) = post_json(
        ctx,
        &format!("{front}/accounts/login"),
        json!({
            "email": email_a,
            "password": USER_PASSWORD,
            "clientId": accountsapi::DEV_GAME_CLIENT_ID
        }),
    )
    .await?;
    let token_a2 = s(&login2_body, "token");
    if login2_code != 200 || token_a2.is_empty() {
        bail!("fixture: second login for {email_a} answered {login2_code}");
    }
    let sid_a1 = s(&jwt_parts(&user_a.token).1, "sid");
    let sid_a2 = s(&jwt_parts(&token_a2).1, "sid");
    let (ls_code, ls_body) = friends_call(ctx, front, &user_a.token, Method::GET, "/accounts/sessions", None).await?;
    let has_meta = |row: &Value| {
        s(row, "grant_kind") == "password" && !s(row, "last_used_at").is_empty() && !s(row, "client_name").is_empty()
    };
    let listed_both = ls_body.as_array().is_some_and(|rows| {
        rows.iter().any(|r| s(r, "id") == sid_a1 && has_meta(r))
            && rows.iter().any(|r| s(r, "id") == sid_a2 && has_meta(r))
    });
    let (xrev_code, xrev_body) = friends_call(
        ctx,
        front,
        &user_b.token,
        Method::POST,
        "/accounts/sessions/revoke",
        Some(json!({ "family_id": sid_a2 })),
    )
    .await?;
    let (rev_code, rev_body) = friends_call(
        ctx,
        front,
        &user_a.token,
        Method::POST,
        "/accounts/sessions/revoke",
        Some(json!({ "family_id": sid_a2 })),
    )
    .await?;
    let revoked_since = Instant::now();
    let refused_a2 = until_refused(revoked_since, || async {
        Ok(accounts_me(ctx, front, &token_a2).await?.0)
    })
    .await?;
    let (alive_a1, _) = accounts_me(ctx, front, &user_a.token).await?;
    let (ls_after_code, ls_after_body) =
        friends_call(ctx, front, &user_a.token, Method::GET, "/accounts/sessions", None).await?;
    let sid_a2_gone = ls_after_body
        .as_array()
        .is_some_and(|rows| rows.iter().any(|r| s(r, "id") == sid_a1) && !rows.iter().any(|r| s(r, "id") == sid_a2));
    let ap2_ok = !sid_a1.is_empty()
        && !sid_a2.is_empty()
        && sid_a1 != sid_a2
        && ls_code == 200
        && listed_both
        && xrev_code == 200
        && xrev_body.get("revoked").and_then(Value::as_bool) == Some(false)
        && rev_code == 200
        && rev_body.get("revoked").and_then(Value::as_bool) == Some(true)
        && refused_a2.refused
        && alive_a1 == 200
        && ls_after_code == 200
        && sid_a2_gone;
    p.check(
        &format!(
            "[AP2{tag}] accounts.listSessions lists live metadata; revokeSession kills own second session and invalidates its token while cross-user revoke returns revoked=false"
        ),
        ap2_ok,
        format!(
            "ls=({ls_code},{listed_both}) xrev=({xrev_code},{xrev_body}) rev=({rev_code},{rev_body}) refused={} alive_a1={alive_a1} ls_after=({ls_after_code},{sid_a2_gone})",
            refused_a2.refused
        ),
    );

    // [AP3] createPat -> listPats -> /accounts/oidc/token PAT exchange narrowing & repo scoping
    // -> revokePat invalidates further exchange and already-minted JWT.
    let client_fields = [
        ("grant_types", AUTHORIZATION_CODE),
        ("grant_types", TOKEN_EXCHANGE),
        ("redirect_uris", REDIRECT_URI),
        ("scopes", "openid"),
    ];
    let created_client = create_client(admin, front, pool, &format!("Ap pat {nonce}"), &client_fields).await?;
    let client_id = match &created_client.row {
        Some(row) if created_client.status == 303 => row.client_id.clone(),
        _ => bail!("fixture: Create client for AP3: {}", created_client.detail()),
    };
    let (cr_read_code, cr_read_body) = friends_call(
        ctx,
        front,
        &user_a.token,
        Method::POST,
        "/accounts/pats",
        Some(json!({ "name": "ci-read", "access": "read", "resource": null, "expires_in_days": 30 })),
    )
    .await?;
    let pat_read_token = s(&cr_read_body, "token");
    let pat_read_id = s(&cr_read_body["summary"], "id");
    let scope_a = format!("urc-{repo_a_hex}");
    let (cr_write_code, cr_write_body) = friends_call(
        ctx,
        front,
        &user_a.token,
        Method::POST,
        "/accounts/pats",
        Some(json!({ "name": "ci-write", "access": "write", "resource": scope_a, "expires_in_days": 30 })),
    )
    .await?;
    let pat_write_token = s(&cr_write_body, "token");
    let pat_write_id = s(&cr_write_body["summary"], "id");
    if cr_read_code != 201
        || cr_write_code != 201
        || !pat_read_token.starts_with(accountsapi::PAT_PREFIX)
        || !pat_write_token.starts_with(accountsapi::PAT_PREFIX)
    {
        bail!(
            "fixture: PAT creation failed: read=({cr_read_code},{cr_read_body}) write=({cr_write_code},{cr_write_body})"
        );
    }
    let (lp_code, lp_body) = friends_call(ctx, front, &user_a.token, Method::GET, "/accounts/pats", None).await?;
    let listed_pats = lp_body.as_array().is_some_and(|rows| {
        rows.iter().any(|r| s(r, "id") == pat_read_id)
            && rows.iter().any(|r| s(r, "id") == pat_write_id)
            && rows.iter().all(|r| r.get("token").is_none())
    });

    let resource_a = PROOF_LORE_RESOURCE_TEMPLATE.replace("{id}", &repo_a_hex);
    let resource_b = PROOF_LORE_RESOURCE_TEMPLATE.replace("{id}", &repo_b_hex);
    let (ex_read_code, ex_read_body) = exchange_pat(ctx, front, &client_id, &pat_read_token, &resource_a).await?;
    let pat_read_jwt = s(&ex_read_body, "access_token");
    let (ex_read_hdr, ex_read_claims) = jwt_parts(&pat_read_jwt);
    let ex_read_resources = sorted_permissions(&ex_read_claims["resources"]);
    let want_read = json!([{ "resource_id": scope_a, "permission": ["presign", "read"] }]);

    let (ex_write_code, ex_write_body) = exchange_pat(ctx, front, &client_id, &pat_write_token, &resource_a).await?;
    let (_, ex_write_claims) = jwt_parts(&s(&ex_write_body, "access_token"));
    let ex_write_resources = sorted_permissions(&ex_write_claims["resources"]);
    let want_write = json!([{ "resource_id": scope_a, "permission": ["presign", "read", "write"] }]);

    let (ex_denied_code, ex_denied_body) = exchange_pat(ctx, front, &client_id, &pat_write_token, &resource_b).await?;

    let mut users_rpc = dial_users(front).await?;
    let pre_revoke = users_rpc
        .user_get(bearing(
            UserGetRequest {
                partition: repo_a.to_vec().into(),
                id: vec![user_a.user_id.clone()],
            },
            &pat_read_jwt,
        )?)
        .await;
    let pre_revoke_ok = pre_revoke
        .as_ref()
        .is_ok_and(|r| r.get_ref().user.iter().any(|u| u.id == user_a.user_id));

    let (xpat_code, xpat_body) = friends_call(
        ctx,
        front,
        &user_b.token,
        Method::POST,
        "/accounts/pats/revoke",
        Some(json!({ "pat_id": pat_write_id })),
    )
    .await?;
    let (rpat_code, rpat_body) = friends_call(
        ctx,
        front,
        &user_a.token,
        Method::POST,
        "/accounts/pats/revoke",
        Some(json!({ "pat_id": pat_read_id })),
    )
    .await?;
    let revoked_pat_since = Instant::now();
    let (ex_after_code, ex_after_body) = exchange_pat(ctx, front, &client_id, &pat_read_token, &resource_a).await?;
    let post_revoke_refused = until_grpc_unauthenticated(
        &mut users_rpc,
        repo_a,
        &user_a.user_id,
        &pat_read_jwt,
        revoked_pat_since,
    )
    .await?;
    let (lp_after_code, lp_after_body) =
        friends_call(ctx, front, &user_a.token, Method::GET, "/accounts/pats", None).await?;
    let read_pat_removed = lp_after_body.as_array().is_some_and(|rows| {
        !rows.iter().any(|r| s(r, "id") == pat_read_id) && rows.iter().any(|r| s(r, "id") == pat_write_id)
    });

    let ap3_ok = lp_code == 200
        && listed_pats
        && ex_read_code == 200
        && s(&ex_read_hdr, "typ") == "at+jwt"
        && s(&ex_read_claims, "aud") == PROOF_LORE_AUDIENCE
        && s(&ex_read_claims, "sub") == user_a.user_id
        && s(&ex_read_claims, "sid") == pat_read_id
        && ex_read_resources == want_read
        && ex_write_code == 200
        && ex_write_resources == want_write
        && ex_denied_code == 400
        && s(&ex_denied_body, "error") == "access_denied"
        && pre_revoke_ok
        && xpat_code == 200
        && xpat_body.get("revoked").and_then(Value::as_bool) == Some(false)
        && rpat_code == 200
        && rpat_body.get("revoked").and_then(Value::as_bool) == Some(true)
        && ex_after_code == 400
        && s(&ex_after_body, "error") == "invalid_grant"
        && post_revoke_refused
        && lp_after_code == 200
        && read_pat_removed;
    p.check(
        &format!(
            "[AP3{tag}] PAT create/list -> /accounts/oidc/token exchange narrows read/write grants and enforces resource scope -> revokePat blocks re-exchange and invalidates live JWT"
        ),
        ap3_ok,
        format!(
            "lp=({lp_code},{listed_pats}) ex_read=({ex_read_code},{ex_read_resources}) ex_write=({ex_write_code},{ex_write_resources}) \
             ex_denied=({ex_denied_code},{ex_denied_body}) pre_rpc={pre_revoke_ok} xrev=({xpat_code},{xpat_body}) rev=({rpat_code},{rpat_body}) \
             ex_after=({ex_after_code},{ex_after_body}) post_rpc_refused={post_revoke_refused} lp_after=({lp_after_code},{read_pat_removed})"
        ),
    );
    Ok(())
}

async fn exchange_pat(ctx: &Ctx, front: &str, client_id: &str, pat: &str, resource: &str) -> Result<(u16, Value)> {
    let form = [
        ("grant_type", TOKEN_EXCHANGE),
        ("subject_token", pat),
        ("subject_token_type", TOKEN_TYPE_PAT),
        ("resource", resource),
    ];
    post_form(ctx, &format!("{front}{TOKEN}"), &Auth::Public(client_id), &form).await
}

fn sorted_permissions(resources: &Value) -> Value {
    let mut resources = resources.clone();
    for grant in resources.as_array_mut().into_iter().flatten() {
        if let Some(permission) = grant.get_mut("permission").and_then(Value::as_array_mut) {
            permission.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
        }
    }
    resources
}

async fn dial_users(front: &str) -> Result<UserServiceClient<tonic::transport::Channel>> {
    let channel = Endpoint::from_shared(front.to_string())
        .context("front as gRPC endpoint")?
        .connect_timeout(RPC_DEADLINE)
        .timeout(RPC_DEADLINE)
        .connect()
        .await
        .with_context(|| format!("dial {front} over h2c"))?;
    Ok(UserServiceClient::new(channel))
}

fn bearing<T>(message: T, token: &str) -> Result<tonic::Request<T>> {
    let mut request = tonic::Request::new(message);
    request.metadata_mut().insert(
        "authorization",
        format!("Bearer {token}")
            .parse()
            .context("authorization metadata header")?,
    );
    Ok(request)
}

async fn until_grpc_unauthenticated(
    client: &mut UserServiceClient<tonic::transport::Channel>,
    repo: &[u8],
    user_id: &str,
    token: &str,
    since: Instant,
) -> Result<bool> {
    while since.elapsed() <= REFUSAL_BOUND {
        let res = client
            .user_get(bearing(
                UserGetRequest {
                    partition: repo.to_vec().into(),
                    id: vec![user_id.to_string()],
                },
                token,
            )?)
            .await;
        if matches!(res, Err(status) if status.code() == Code::Unauthenticated) {
            return Ok(true);
        }
        tokio::time::sleep(PROBE_GAP).await;
    }
    Ok(false)
}

async fn seed_repo(pool: &PgPool, repo: &[u8], name: &str, user_id: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)",
    )
    .bind(repo)
    .bind(name)
    .execute(pool)
    .await
    .with_context(|| format!("insert lorehub.repositories {name}"))?;
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ($1, $2, 'user', $3, $4)",
    )
    .bind(LOREHUB_KIND)
    .bind(hex(repo))
    .bind(user_id)
    .bind(authzapi::CREATOR_ROLE)
    .execute(pool)
    .await
    .with_context(|| format!("insert authz.grants for {name}"))?;
    Ok(())
}

async fn cleanup_repo(pool: &PgPool, repo: &[u8]) -> Result<()> {
    sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(LOREHUB_KIND)
        .bind(hex(repo))
        .execute(pool)
        .await
        .context("delete AP authz.grants")?;
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(repo)
        .execute(pool)
        .await
        .context("delete AP lorehub.repositories")?;
    Ok(())
}
