//! `[CC1]`-`[CC4]` (tag `m` in the monolith): the `client_credentials` grant
//! (service-client-credentials step 7), RFC 6749 §4.4 at accounts' `/token`: a confidential
//! client's service token of its own for the Lore resource server.
//!
//! The at-risk paths are the split's three crossings. The client's global role is set on the
//! authz admin page: admin-svc forwards the invoke to authz-svc over its `authz` peer, and
//! authz-svc checks the client through accounts' `ClientDirectory` on accounts-svc's edge
//! (`client_directory_rpc`). The grant crosses accounts-svc's authz stub to authz-svc
//! (`audience_access` and `resource_access` for a `Client` principal). The client delete crosses
//! the durable plane: accounts-svc emits `client.deleted`, authz-svc tombstones the client and the
//! shared `user-purge` fire sweeps its rows. The monolith runs the same pass on its own router,
//! every call in-process.
//!
//! - [CC1] a confidential client created through the portal with only `client_credentials` (its
//!   secret read off the one-shot reveal) is given lorehub's creator role as its global role from the
//!   authz page's Global tab, by its client id -> 303 `Global role set for <display name>` and the
//!   `authz.global_roles` row (`principal_kind` `client`). Its grant naming `audience`
//!   `PROOF_LORE_AUDIENCE` -> 200, a Bearer `at+jwt` living 15 minutes and no refresh token, whose
//!   claims are exactly `iss sub aud iat exp client_id is_service_account resources root_domains`:
//!   `sub` and `client_id` the client, `aud` the audience, `is_service_account` true, `root_domains`
//!   exactly `[PROOF_LORE_ROOT_DOMAINS]` (lore-user-service step 2b) and `resources` the one
//!   wildcard entry `urc-*` with the eight actions. The creator role holds the whole catalog, so
//!   `create-repo` absent is authz's intersection with the server's actions.
//! - [CC2] the same client's grant naming `resource`, the URL of a fresh repository it holds no
//!   grant on -> 200, the same token shape with the one entry `urc-<id>` and the eight actions:
//!   `resource_access` answers a client from its global role.
//! - [CC3] a second such client, holding no role -> 400 `access_denied` and no token.
//! - [CC4] deleting [CC1]'s client from its row menu on the clients page (the [TK4] path) -> 303
//!   `Client deleted`, its row gone and ONE `client.deleted` naming it; authz plants its
//!   `purged_clients` tombstone and a forced `user-purge` fire stamps it swept (the [DL15]
//!   polling shape); its global role row is gone while a survivor client's global role on the same
//!   kind and role, seeded by SQL, stays, so a sweep by kind or role fails; authz's tombstone and
//!   sweep cursors are at or past the event and the first purge fire after it; and its
//!   credentials are refused at `/token` (`invalid_client`).
//! - [CC0] / [CC0m] report only a fault no check records: a transport error, a failed database
//!   read or write, or a fixture (a client, its revealed secret, the row menu's delete) missing.
//!
//! Break runs (each a full splitproof run, then reverted; 2026-11-30, step 7; the green run had
//! every [CC] check green, 408 passed, 36 failed, all expected, no new or stale red):
//! - `client_directory_rpc::register_server` dropped from accounts' edge registration
//!   (`modules/accounts/src/lib.rs`): CC1 red (`set=(503, "client directory unavailable: edge:
//!   unknown method \"accounts.findClient\"") role=None token=400 access_denied`), and CC2 and CC4
//!   red behind it (no global role: `token=400 access_denied`, `rows_before=0`); CC3 and every
//!   CC*m green; 3 new reds, nothing else changed.
//! - the old refusal of a client principal (`if principal.kind == PrincipalKind::Client { return
//!   Ok(ResourceAccess::Denied); }`) restored after the `matching` match in authz
//!   `resource_access` (`modules/authz/src/service.rs`): CC2 and CC2m red (`token=400
//!   error="access_denied"`, no token); CC1, CC3, CC4 and their twins green; 406 passed, 38
//!   failed: 36 expected, 2 new, 0 stale.
//! - the `client.deleted` emit dropped from accounts' `delete_client`
//!   (`modules/accounts/src/lib.rs`): CC4 and CC4m red (`post=(303, "Client deleted")
//!   events=0 rows_before=1 planted=false swept=false rows_after=1 survivor_rows=1 tomb_cursor=0
//!   sweep_cursor=0`; the credentials still `401 invalid_client`, the client row being gone);
//!   CC1-CC3 and their twins green; 406 passed, 38 failed: 36 expected, 2 new, 0 stale.

use accountsapi::grant_types::CLIENT_CREDENTIALS;
use anyhow::{bail, Context as _, Result};
use authzapi::CREATOR_ROLE;
use processctl::{PROOF_LORE_AUDIENCE, PROOF_LORE_RESOURCE_TEMPLATE, PROOF_LORE_ROOT_DOMAINS};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::accounts_admin_checks::toast;
use crate::apikeys_admin_checks::{fetch, patient};
use crate::characters_admin_checks::{attr_values, cut, text};
use crate::lorehub_checks::ACTIONS;
use crate::oidc_code_checks::{count, create_client, jwt_parts, post_form, s, Auth, TOKEN};
use crate::{
    cursor_at_or_past, extract_form_fields, first_purge_fire_after, pass_nonce, poll_count, poll_swept, Ctx, Proof,
};

const KIND: &str = "lorehub";
/// How a Lore server names a repository and every repository in a token, restated (not imported
/// from `modules/lorehub`) so a declaration that drifts fails.
const RESOURCE_ID_TEMPLATE: &str = "urc-{id}";
const RESOURCE_WILDCARD: &str = "urc-*";
/// The one catalog action no Lore token carries.
const CREATE_REPO: &str = "create-repo";
/// The accounts clients page, the delete's `_return`.
const CLIENTS_PAGE: &str = "/admin/p/accounts/clients";
/// lorehub's Global tab as the entity page slots it, and the tab the set returns to.
const GLOBAL_PANEL: &str = "/admin/_panel/authz/authzkind.global?entity=authzkind%3Alorehub";
const GLOBAL_TAB: &str = "/admin/e/authzkind/lorehub?tab=global";
/// Every claim of a service token, sorted: no `sid`, no `preferred_username`.
const SERVICE_CLAIMS: [&str; 9] = [
    "aud",
    "client_id",
    "exp",
    "iat",
    "is_service_account",
    "iss",
    "resources",
    "root_domains",
    "sub",
];

/// A confidential client the pass created through the portal.
struct ServiceClient {
    id: String,
    display: String,
    secret: String,
}

/// `[CC1{tag}]`-`[CC4{tag}]` through `front` (gateway-svc in the split, the monolith in parity),
/// the portal through `admin`'s session. A transport or setup error is ONE named failing check,
/// `[CC0{tag}]`. The pass's client global roles on lorehub (the survivor's, and the service client's
/// when [CC4] never swept it) are deleted whether or not it completed.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) {
    let nonce = pass_nonce(tag);
    let mut principals = vec![format!("c_ccsurvivor{nonce}")];
    let outcome = checks(ctx, pool, p, front, admin, &nonce, &mut principals, tag).await;
    let cleanup = sqlx::query(
        "DELETE FROM authz.global_roles WHERE kind = $1 AND principal_kind = 'client' AND principal_id = ANY($2)",
    )
    .bind(KIND)
    .bind(&principals)
    .execute(pool)
    .await
    .map(|_| ())
    .context("delete the pass's client global roles");
    if let Err(e) = outcome.and(cleanup) {
        p.check(
            &format!("[CC0{tag}] the client credentials pass ran to completion"),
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
    principals: &mut Vec<String>,
    tag: &str,
) -> Result<()> {
    let survivor = principals[0].clone();
    let service = service_client(admin, front, pool, &format!("Cc service {nonce}")).await?;
    principals.push(service.id.clone());
    let roleless = service_client(admin, front, pool, &format!("Cc roleless {nonce}")).await?;

    // ---- [CC1] the global role set on the authz page, then the audience grant -----------------
    let set = set_global_creator(admin, front, &service.id)
        .await
        .unwrap_or_else(|e| (0, format!("{e:#}")));
    let role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM authz.global_roles WHERE kind = $1 AND principal_kind = 'client' AND principal_id = $2",
    )
    .bind(KIND)
    .bind(&service.id)
    .fetch_optional(pool)
    .await
    .context("read the service client's global role")?;
    let (code, body) = grant(ctx, front, &service, ("audience", PROOF_LORE_AUDIENCE)).await?;
    let want = json!([{ "resource_id": RESOURCE_WILDCARD, "permission": token_actions() }]);
    let (minted, detail) = service_token(code, &body, &service.id, &want);
    p.check(
        &format!("[CC1{tag}] a confidential client given lorehub's creator role on the authz Global tab by its client id -> 303 and the client's authz.global_roles row; its client_credentials grant for audience {PROOF_LORE_AUDIENCE} -> 200, a 15-minute Bearer at+jwt, no refresh token, claims exactly iss sub aud iat exp client_id is_service_account resources root_domains: sub and client_id the client, is_service_account true, root_domains [{PROOF_LORE_ROOT_DOMAINS}], resources [{RESOURCE_WILDCARD}: the eight actions, no {CREATE_REPO}]"),
        set == (303, format!("Global role set for {}", service.display)) && role.as_deref() == Some(CREATOR_ROLE) && minted,
        format!("set={set:?} role={role:?} {detail}"),
    );

    // ---- [CC2] the resource grant: resource_access reads the client's global role --------------
    let repository = repository(nonce);
    let resource = PROOF_LORE_RESOURCE_TEMPLATE.replace("{id}", &repository);
    let (code, body) = grant(ctx, front, &service, ("resource", &resource)).await?;
    let want =
        json!([{ "resource_id": RESOURCE_ID_TEMPLATE.replace("{id}", &repository), "permission": token_actions() }]);
    let (minted, detail) = service_token(code, &body, &service.id, &want);
    p.check(
        &format!("[CC2{tag}] the same client's client_credentials grant for a fresh repository's resource URL it holds no grant on -> 200, the service token with resources [urc-<id>: the eight actions, no {CREATE_REPO}]"),
        minted,
        format!("{detail} repository={repository}"),
    );

    // ---- [CC3] a client holding no role --------------------------------------------------------
    let (code, body) = grant(ctx, front, &roleless, ("audience", PROOF_LORE_AUDIENCE)).await?;
    p.check(
        &format!("[CC3{tag}] a confidential client with client_credentials holding no role on lorehub -> 400 access_denied and no token"),
        code == 400 && s(&body, "error") == "access_denied" && s(&body, "access_token").is_empty(),
        format!("token={code} error={:?} token_minted={} client={}", s(&body, "error"), !s(&body, "access_token").is_empty(), roleless.id),
    );

    // ---- [CC4] the portal delete, client.deleted, the tombstone and the forced sweep -----------
    sqlx::query(
        "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) VALUES ($1, 'client', $2, $3)",
    )
    .bind(KIND)
    .bind(&survivor)
    .bind(CREATOR_ROLE)
    .execute(pool)
    .await
    .context("seed the survivor client's global role")?;
    let before = client_rows(pool, &service.id).await?;
    let (menu_code, menu) = fetch(admin, &format!("{front}/admin/_menu/oidc_client/{}", service.id)).await?;
    let Some(opener) = attr_values(&menu, "hx-get")
        .into_iter()
        .find(|u| u.starts_with("/admin/_action/accounts/delete-client?") && u.contains(&service.id))
    else {
        bail!(
            "fixture: no accounts/delete-client in {}'s row menu: status {menu_code}: {}",
            service.id,
            cut(&menu)
        );
    };
    let deleted = invoke(
        admin,
        front,
        &opener,
        "accounts/delete-client",
        CLIENTS_PAGE,
        &[("_confirm", &service.id)],
    )
    .await?;
    let held = count(
        pool,
        "SELECT count(*) FROM accounts.oidc_clients WHERE client_id = $1",
        &service.id,
    )
    .await?;
    let events: Vec<String> = sqlx::query_scalar(
        "SELECT event_id FROM asyncevents.events WHERE topic = 'client.deleted' AND payload->>'client_id' = $1",
    )
    .bind(&service.id)
    .fetch_all(pool)
    .await
    .context("read the client.deleted events")?;
    let event = events.first().cloned().unwrap_or_default();
    // The plant is polled FIRST, before any fire is forced: the sweep reads `purged_clients`, so
    // a fire that arrives before the plant does nothing.
    let planted = poll_count(
        pool,
        "SELECT count(*) FROM authz.purged_clients WHERE client_id = $1",
        &service.id,
        1,
    )
    .await;
    let swept = poll_swept(
        pool,
        "SELECT count(*) FROM authz.purged_clients WHERE client_id = $1 AND swept_at IS NOT NULL",
        &service.id,
        1,
    )
    .await;
    let after = client_rows(pool, &service.id).await?;
    let survived = client_rows(pool, &survivor).await?;
    let fire = first_purge_fire_after(pool, &event).await.unwrap_or_default();
    let tomb = cursor_at_or_past(pool, "authz.client-deleted.v1", &event).await;
    let sweep = cursor_at_or_past(pool, "authz.purge-on-scheduler.v1", &fire).await;
    let (refused_code, refused) = grant(ctx, front, &service, ("audience", PROOF_LORE_AUDIENCE)).await?;
    p.check(
        &format!("[CC4{tag}] deleting the client through the portal -> 303, its row gone and ONE client.deleted; authz tombstones it, the forced user-purge fire sweeps its global role while a survivor client's stays, both cursors advanced; its credentials -> 401 invalid_client"),
        deleted == (303, "Client deleted".to_string())
            && held == 0
            && events.len() == 1
            && before == 1
            && planted
            && swept
            && after == 0
            && survived == 1
            && tomb == 1
            && sweep == 1
            && refused_code == 401
            && s(&refused, "error") == "invalid_client"
            && s(&refused, "access_token").is_empty(),
        format!(
            "post={deleted:?} held={held} events={} rows_before={before} planted={planted} swept={swept} rows_after={after} \
             survivor_rows={survived} tomb_cursor={tomb} sweep_cursor={sweep} token={refused_code} error={:?} client={}",
            events.len(),
            s(&refused, "error"),
            service.id,
        ),
    );
    Ok(())
}

/// Creates a confidential client holding only `client_credentials` through the portal and reads
/// its secret off the reveal.
async fn service_client(admin: &reqwest::Client, front: &str, pool: &PgPool, display: &str) -> Result<ServiceClient> {
    let fields = [("grant_types", CLIENT_CREDENTIALS), ("confidential", "true")];
    let created = create_client(admin, front, pool, display, &fields).await?;
    match (&created.row, &created.secret) {
        (Some(row), Some(secret)) if created.status == 303 => Ok(ServiceClient {
            id: row.client_id.clone(),
            display: display.to_string(),
            secret: secret.clone(),
        }),
        _ => bail!(
            "fixture: Create client {display:?} (confidential, client_credentials): {}",
            created.detail()
        ),
    }
}

/// Sets lorehub's creator role as `client_id`'s global role from the Global tab's tool, as the
/// browser does; answers (status, toast).
async fn set_global_creator(admin: &reqwest::Client, front: &str, client_id: &str) -> Result<(u16, String)> {
    let (code, global) = fetch(admin, &format!("{front}{GLOBAL_PANEL}")).await?;
    let Some(opener) = attr_values(&global, "hx-get")
        .into_iter()
        .find(|u| u.starts_with("/admin/_action/authz/global.set?") && u.contains("entity=authzkind%3Alorehub"))
    else {
        bail!(
            "no authz/global.set tool on lorehub's Global tab: status {code}: {}",
            cut(&text(&global))
        );
    };
    invoke(
        admin,
        front,
        &opener,
        "authz/global.set",
        GLOBAL_TAB,
        &[("client", client_id), ("role", CREATOR_ROLE)],
    )
    .await
}

/// Opens the modal at `opener` as the browser does, posts its instance to
/// `/admin/_action/{action}` with `fields` and `back` as its `_return`, then follows the PRG's
/// `Location` and reads the flash toast. Answers (status, toast text); without a `Location` the
/// text is the answer's own.
async fn invoke(
    admin: &reqwest::Client,
    front: &str,
    opener: &str,
    action: &str,
    back: &str,
    fields: &[(&str, &str)],
) -> Result<(u16, String)> {
    let (code, modal) = fetch(admin, &format!("{front}{opener}")).await?;
    let modal_fields = extract_form_fields(&modal);
    let pick = |name: &str| {
        modal_fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    };
    let (csrf, form_id) = (pick("_csrf"), pick("_form"));
    if code != 200 || csrf.is_empty() || form_id.is_empty() {
        bail!(
            "open {opener}: status {code} csrf={} form={}: {}",
            !csrf.is_empty(),
            !form_id.is_empty(),
            cut(&text(&modal))
        );
    }
    let mut form = vec![("_csrf", csrf.as_str()), ("_form", form_id.as_str()), ("_return", back)];
    form.extend_from_slice(fields);
    let r = patient(|| admin.post(format!("{front}/admin/_action/{action}")).form(&form)).await?;
    let status = r.status().as_u16();
    let location = r
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let posted = r.text().await.unwrap_or_default();
    let Some(location) = location else {
        return Ok((status, text(&posted)));
    };
    let (_, landed) = fetch(admin, &format!("{front}{location}")).await?;
    Ok((status, toast(&landed)))
}

/// POSTs the `client_credentials` grant naming `target` (`audience` or `resource`) as `client`
/// by `client_secret_basic`.
async fn grant(ctx: &Ctx, front: &str, client: &ServiceClient, target: (&str, &str)) -> Result<(u16, Value)> {
    let form = [("grant_type", CLIENT_CREDENTIALS), target];
    post_form(
        ctx,
        &format!("{front}{TOKEN}"),
        &Auth::Basic(&client.id, &client.secret),
        &form,
    )
    .await
}

/// Whether `(code, body)` answers a service token of `client_id` for the Lore audience whose
/// `resources` are exactly `want`, and the detail either way.
fn service_token(code: u16, body: &Value, client_id: &str, want: &Value) -> (bool, String) {
    let (header, claims) = jwt_parts(&s(body, "access_token"));
    let mut keys: Vec<&str> = claims
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    keys.sort_unstable();
    let resources = sorted_permissions(&claims["resources"]);
    let ttl = i64::try_from(accountsapi::ACCESS_TTL_MINUTES * 60).ok();
    let lifetime = claims["exp"]
        .as_i64()
        .zip(claims["iat"].as_i64())
        .map(|(exp, iat)| exp - iat);
    let ok = code == 200
        && s(body, "token_type") == "Bearer"
        && s(body, "refresh_token").is_empty()
        && body["expires_in"].as_i64() == ttl
        && s(&header, "typ") == "at+jwt"
        && keys == SERVICE_CLAIMS
        && claims["root_domains"] == json!([PROOF_LORE_ROOT_DOMAINS])
        && !s(&claims, "iss").is_empty()
        && s(&claims, "sub") == client_id
        && s(&claims, "client_id") == client_id
        && s(&claims, "aud") == PROOF_LORE_AUDIENCE
        && claims["is_service_account"] == Value::Bool(true)
        && lifetime == ttl
        && resources == *want;
    let detail = format!(
        "token={code} error={:?} token_type={:?} refresh={} expires_in={} typ={:?} claims={keys:?} sub_is_client={} \
         client_is_client={} aud={:?} is_service_account={} root_domains={} lifetime={lifetime:?} resources={resources} client={client_id}",
        s(body, "error"),
        s(body, "token_type"),
        !s(body, "refresh_token").is_empty(),
        body["expires_in"],
        s(&header, "typ"),
        s(&claims, "sub") == client_id,
        s(&claims, "client_id") == client_id,
        s(&claims, "aud"),
        claims["is_service_account"],
        claims["root_domains"],
    );
    (ok, detail)
}

/// A client's grants and global roles, the rows authz's sweep deletes.
async fn client_rows(pool: &PgPool, client_id: &str) -> Result<i64> {
    count(
        pool,
        "SELECT (SELECT count(*) FROM authz.grants WHERE principal_kind = 'client' AND principal_id = $1) \
              + (SELECT count(*) FROM authz.global_roles WHERE principal_kind = 'client' AND principal_id = $1)",
        client_id,
    )
    .await
}

/// The eight actions a Lore token may carry, sorted: lorehub's catalog without `create-repo`.
fn token_actions() -> Vec<String> {
    let mut actions: Vec<String> = ACTIONS
        .iter()
        .filter(|a| **a != CREATE_REPO)
        .map(|a| a.to_string())
        .collect();
    actions.sort();
    actions
}

/// A 32-hex repository id (Lore's 16-byte id) fresh to this pass.
fn repository(nonce: &str) -> String {
    Sha256::digest(format!("cc-{nonce}").as_bytes())[..16]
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
