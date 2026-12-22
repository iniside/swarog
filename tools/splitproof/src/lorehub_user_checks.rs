//! `[LU1]`-`[LU8]` (tag `m` in the monolith): Lore's `user_url`, the `lore.user.v1` gRPC services lorehub
//! serves (lore-user-service step 7), called with the vendored `lore-wire` client over h2c through
//! the front: gateway-svc in the split, the monolith's own router in parity.
//!
//! The at-risk path is the split's: the gateway's gRPC passthrough (`LOREHUB_HTTP_ADDR`, HTTP/2 with
//! trailers) to lorehub-svc, lorehub-svc's `TokenVerifier` call over accounts-svc's edge for every RPC, and
//! the registry's authz calls over lorehub-svc's authz stub. A Lore server sends the caller's token as
//! it got it, so each check names the token it carries: the Lore CLI login token (a public client
//! whose audience is `PROOF_LORE_LOGIN_AUDIENCE`), the token exchanged from it for one repository
//! (audience `PROOF_LORE_AUDIENCE`) or a service token.
//!
//! - [LU1] Register with the login token while the user holds no global `create-repo` ->
//!   PERMISSION_DENIED and no `lorehub.repositories` row. The same user is granted the creator role
//!   only after this, so the refusal is the missing action, not another fault.
//! - [LU2] with lorehub's creator role as the user's global role: Register -> OK, the row granted and
//!   registered by the user, authz holding the user's creator grant on the repository; the
//!   repeat under the same name -> OK; another name -> ALREADY_EXISTS, the stored name unchanged.
//! - [LU3] List with the login token streams the repository exactly once, with `read` and `owner`.
//! - [LU4] the login token exchanged at `/token` for the repository's resource URL -> 200, `aud`
//!   `PROOF_LORE_AUDIENCE`, `root_domains` exactly `[PROOF_LORE_ROOT_DOMAINS]`, and that list covers the
//!   host this pass dials the front at under the Lore client's send rule, restated from Lore v0.14.0:
//!   the URL's domain, else its host (an IP literal), matched equal or on a label boundary
//!   (`lore-credential/src/util.rs` `domain_from_url_or_url`, `lore-credential/src/jwt.rs:238-246`
//!   `domain_in_root_domains`). That half is a copy of Lore's matcher, not the Lore client: it pins
//!   the claim, it does not prove a real Lore client sends the token to an IP-literal host
//!   (`docs/todo/splitproof.md`).
//! - [LU5] the row LU2 registered present, then Unregister with the exchanged token -> OK, the row and
//!   the repository's grants gone. The
//!   exchanged token's audience is lorehub's resource server's, so this is the check that fails when
//!   lorehub stops accepting `LORE_AUDIENCE`.
//! - [LU6] run before LU5's unregister, with the exchanged token and LU2's repository as the partition
//!   (lorehub answers a lookup in a repository the caller reads): UserGet for the user and a uuid naming nobody -> exactly the
//!   user (`id` its uuid, `username` its handle, `display_name` the handle too: lorehub names a user
//!   by its handle, decision D1 of the lore-portal-review plan); UserFind by that handle -> the same
//!   user; UserFind by the plain display name -> nobody.
//! - [LU7] Register of a fresh id with an empty `authorization` (what a Lore server forwards for a
//!   caller without one) and with the user's `swarog`-audience login token -> UNAUTHENTICATED both,
//!   no row, and the two refusals' messages differ, so the swarog-audience token was refused after
//!   it was read, not as a missing one. The user holds the global creator role here, so an
//!   accepted token would register.
//! - [LU8] a confidential client created through the portal with `client_credentials` and the default
//!   audience `PROOF_LORE_AUDIENCE`, holding the global creator role: its grant naming no target -> 200,
//!   a service token for that audience with `root_domains` `[PROOF_LORE_ROOT_DOMAINS]`; Register with it
//!   -> OK, the row registered by `client:<id>` and granted; Unregister with it -> OK, the row gone.
//! - [LU0] / [LU0m] report only a fault no check records: a transport error, a failed database
//!   read or write, or a fixture (a client, the user, a login token) missing.
//!
//! At its end the pass deletes every global role, repository grant and `lorehub.repositories` row it
//! made, whatever failed, running every delete and reporting all their errors. It leaves behind its
//! two OIDC clients (the Lore CLI login client and the service client), its user, and the two
//! `authz.dropped_resources` tombstones LU5's and LU8's Unregister write.
//!
//! Break runs (each a full splitproof run, then reverted; 2026-12-01, step 7; the green run had
//! every [LU] check green in both topologies, its only new reds [CC1]/[CC2] and their twins, whose
//! exact claim list predated the service token's `root_domains` and is fixed in the same commit):
//! - the gateway's `LOREHUB_HTTP_ADDR` insert dropped from processctl's fleet
//!   (`tools/processctl/src/fleet.rs`): LU1-LU3 and LU5-LU8 red (`Internal "protocol error: received
//!   message with invalid compression flag ... status: 404 Not Found"`), LU4 green (no gRPC), every
//!   [LU*m] green; 7 new reds, nothing else changed.
//! - the gateway's gRPC relay ending the stream at the trailers frame instead of passing it
//!   (`GrpcRelayBody::poll_frame`, `modules/gateway/src/proxy.rs`): LU2, LU3, LU5, LU6 and LU8 red
//!   (`Unknown "protocol error: missing grpc-status trailer"`); LU1 and LU7 stay green, their
//!   refusals being trailers-only answers whose status rides the one HEADERS frame; every [LU*m]
//!   green; 5 new reds.
//! - lorehub's accepted audiences cut to `LORE_LOGIN_AUDIENCE` (`modules/lorehub/src/lib.rs`, the resource
//!   server's audience filtered out): LU5, LU6, LU8 and their twins red (`Unauthenticated "lorehub: token
//!   refused"`, the row still there); LU1-LU4 and LU7 green in both; 6 new reds.

use std::time::Duration;

use accountsapi::grant_types::{AUTHORIZATION_CODE, CLIENT_CREDENTIALS, TOKEN_EXCHANGE};
use accountsapi::TOKEN_TYPE_ACCESS;
use anyhow::{bail, Context as _, Result};
use authzapi::CREATOR_ROLE;
use lore_wire::lore::user::v1::{
    repository_registry_service_client::RepositoryRegistryServiceClient, user_find_request::Query,
    user_service_client::UserServiceClient, RepositoryListRequest, RepositoryRegisterRequest,
    RepositoryUnregisterRequest, User, UserFindRequest, UserGetRequest,
};
use processctl::{
    PROOF_LORE_AUDIENCE, PROOF_LORE_LOGIN_AUDIENCE, PROOF_LORE_RESOURCE_TEMPLATE, PROOF_LORE_ROOT_DOMAINS,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tonic::transport::{Channel, Endpoint};
use tonic::Code;

use crate::oidc_code_checks::{create_client, jwt_parts, login_access_token, post_form, s, Auth, REDIRECT_URI, TOKEN};
use crate::{friends_user, pass_nonce, Ctx, Proof, USER_PASSWORD};

const KIND: &str = "lorehub";
/// The `X-Forwarded-For` client of the pass's hosted sign-in, from TEST-NET-3 and used by no
/// other check, so no sign-in bucket another check drained can refuse it.
const SIGN_IN_CLIENT: &str = "203.0.113.83";
/// How long one RPC may take, connect included; a stall is a failed check, never a hung run.
const RPC_DEADLINE: Duration = Duration::from_secs(20);

/// `[LU1{tag}]`-`[LU8{tag}]` through `front`. A transport or setup error is ONE named failing check,
/// `[LU0{tag}]`.
pub(super) async fn assertions(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    tag: &str,
) {
    let nonce = pass_nonce(tag);
    let mut made = Made::default();
    let outcome = checks(ctx, pool, p, front, admin, &nonce, &mut made, tag).await;
    let cleanup = made.delete(pool).await;
    if let Err(e) = outcome.and(cleanup) {
        p.check(
            &format!("[LU0{tag}] the lorehub user service pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

/// What the pass wrote, deleted at its end: global roles by principal, repositories by id.
#[derive(Default)]
struct Made {
    principals: Vec<(&'static str, String)>,
    repositories: Vec<Vec<u8>>,
}

impl Made {
    /// Runs every delete, one failing not skipping the rest, and reports all failures as one error.
    async fn delete(&self, pool: &PgPool) -> Result<()> {
        let mut failed = Vec::new();
        for (kind, id) in &self.principals {
            let deleted = sqlx::query(
                "DELETE FROM authz.global_roles WHERE kind = $1 AND principal_kind = $2 AND principal_id = $3",
            )
            .bind(KIND)
            .bind(kind)
            .bind(id)
            .execute(pool)
            .await;
            if let Err(e) = deleted {
                failed.push(format!("delete the global role of {kind}:{id}: {e}"));
            }
        }
        for id in &self.repositories {
            let deleted = sqlx::query("DELETE FROM authz.grants WHERE kind = $1 AND resource = $2")
                .bind(KIND)
                .bind(hex(id))
                .execute(pool)
                .await;
            if let Err(e) = deleted {
                failed.push(format!("delete the grants of repository {}: {e}", hex(id)));
            }
            let deleted = sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
                .bind(id)
                .execute(pool)
                .await;
            if let Err(e) = deleted {
                failed.push(format!("delete the lorehub.repositories row {}: {e}", hex(id)));
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            bail!("the pass's cleanup: {}", failed.join("; "))
        }
    }
}

/// Both services on one h2c channel to `front`.
struct Lore {
    users: UserServiceClient<Channel>,
    registry: RepositoryRegistryServiceClient<Channel>,
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    front: &str,
    admin: &reqwest::Client,
    nonce: &str,
    made: &mut Made,
    tag: &str,
) -> Result<()> {
    // The Lore CLI login client, the user and its login token: fixtures of every check.
    let fields = [
        ("grant_types", AUTHORIZATION_CODE),
        ("grant_types", TOKEN_EXCHANGE),
        ("redirect_uris", REDIRECT_URI),
        ("scopes", "openid"),
        ("audience", PROOF_LORE_LOGIN_AUDIENCE),
    ];
    let created = create_client(admin, front, pool, &format!("Lu cli {nonce}"), &fields).await?;
    let cli = match &created.row {
        Some(row) if created.status == 303 => row.client_id.clone(),
        _ => bail!("fixture: Create client for the Lore CLI login: {}", created.detail()),
    };
    let email = format!("lu-{nonce}@test.local");
    let display = format!("LuA{nonce}");
    let user = friends_user(ctx, front, &email, &display).await?;
    let login = login_access_token(ctx, front, &cli, &email, USER_PASSWORD, nonce, SIGN_IN_CLIENT).await?;
    let login_aud = s(&jwt_parts(&login).1, "aud");
    if login_aud != PROOF_LORE_LOGIN_AUDIENCE {
        bail!("fixture: the Lore CLI login token's aud is {login_aud:?}, not {PROOF_LORE_LOGIN_AUDIENCE}");
    }
    let mut lore = dial(front).await?;
    let repo = repository(nonce, "user");
    made.repositories.push(repo.clone());

    // ---- [LU1] no create-repo -----------------------------------------------------------------
    let name = format!("lu-{nonce}");
    let answer = lore
        .registry
        .repository_register(bearing(register(&repo, &name), &login)?)
        .await;
    let row = registration(pool, &repo).await?;
    p.check(
        &format!("[LU1{tag}] RepositoryRegister through {front} with the Lore CLI login token of a user holding no global create-repo -> PERMISSION_DENIED and no lorehub.repositories row"),
        code(&answer) == Code::PermissionDenied && row.is_none(),
        format!("answer={} row={row:?}", status(&answer)),
    );

    // ---- [LU2] register, the repeat, another name ------------------------------------------------
    made.principals.push(("user", user.user_id.clone()));
    global_creator(pool, "user", &user.user_id).await?;
    let first = lore
        .registry
        .repository_register(bearing(register(&repo, &name), &login)?)
        .await;
    let repeat = lore
        .registry
        .repository_register(bearing(register(&repo, &name), &login)?)
        .await;
    let other = lore
        .registry
        .repository_register(bearing(register(&repo, &format!("{name}-other")), &login)?)
        .await;
    let row = registration(pool, &repo).await?;
    let grant = creator_grant(pool, &repo, "user", &user.user_id).await?;
    p.check(
        &format!("[LU2{tag}] with lorehub's creator role as the user's global role: RepositoryRegister -> OK, the row granted and registered by the user, authz holding its creator grant on the repository; the repeat under the same name -> OK; another name -> ALREADY_EXISTS, the stored name unchanged"),
        code(&first) == Code::Ok
            && code(&repeat) == Code::Ok
            && code(&other) == Code::AlreadyExists
            && row == Some((name.clone(), user.user_id.clone(), true))
            && grant,
        format!(
            "first={} repeat={} other={} row={row:?} creator_grant={grant} repository={}",
            status(&first),
            status(&repeat),
            status(&other),
            hex(&repo),
        ),
    );

    // ---- [LU3] the list stream ----------------------------------------------------------------------
    let listed = list(&mut lore, &login).await;
    let (ok, detail) = match &listed {
        Ok(listed) => {
            let ours: Vec<&Vec<String>> = listed
                .iter()
                .filter(|(id, _)| *id == repo)
                .map(|(_, perms)| perms)
                .collect();
            let ok = ours.len() == 1 && ["read", "owner"].iter().all(|a| ours[0].iter().any(|p| p == a));
            (ok, format!("listed={} ours={ours:?}", listed.len()))
        }
        Err(e) => (false, format!("stream={e}")),
    };
    p.check(
        &format!("[LU3{tag}] RepositoryList with the login token streams the registered repository exactly once, with read and owner"),
        ok,
        format!("{detail} repository={}", hex(&repo)),
    );

    // ---- [LU4] the exchanged token: its audience and root domains ------------------------------------
    let resource = PROOF_LORE_RESOURCE_TEMPLATE.replace("{id}", &hex(&repo));
    let form = [
        ("grant_type", TOKEN_EXCHANGE),
        ("subject_token", login.as_str()),
        ("subject_token_type", TOKEN_TYPE_ACCESS),
        ("resource", resource.as_str()),
    ];
    let (code_x, body) = post_form(ctx, &format!("{front}{TOKEN}"), &Auth::Public(&cli), &form).await?;
    let exchanged = s(&body, "access_token");
    let claims = jwt_parts(&exchanged).1;
    let domains = root_domains(&claims);
    let host = lore_host(front);
    p.check(
        &format!("[LU4{tag}] the login token exchanged for the repository's resource URL -> 200, aud {PROOF_LORE_AUDIENCE}, root_domains exactly [{PROOF_LORE_ROOT_DOMAINS}], which covers the front's host under the Lore client's send rule"),
        code_x == 200
            && s(&claims, "aud") == PROOF_LORE_AUDIENCE
            && domains == [PROOF_LORE_ROOT_DOMAINS]
            && covers(&domains, &host),
        format!("token={code_x} error={:?} aud={:?} root_domains={domains:?} front_host={host:?}", s(&body, "error"), s(&claims, "aud")),
    );

    // ---- [LU6] the user lookups -------------------------------------------------------------------------
    let nobody = "00000000-0000-4000-8000-000000000000".to_string();
    let got = lore
        .users
        .user_get(bearing(
            UserGetRequest {
                partition: repo.clone().into(),
                id: vec![user.user_id.clone(), nobody],
            },
            &exchanged,
        )?)
        .await;
    let by_name = lore
        .users
        .user_find(bearing(
            UserFindRequest {
                partition: repo.clone().into(),
                query: Some(Query::Username(user.handle.clone())),
            },
            &exchanged,
        )?)
        .await;
    let by_display = lore
        .users
        .user_find(bearing(
            UserFindRequest {
                partition: repo.clone().into(),
                query: Some(Query::DisplayName(display.clone())),
            },
            &exchanged,
        )?)
        .await;
    let want = vec![User {
        id: user.user_id.clone(),
        display_name: user.handle.clone(),
        username: user.handle.clone(),
        email: None,
    }];
    let got_users = got.as_ref().map(|r| r.get_ref().user.clone()).ok();
    let found = by_name.as_ref().map(|r| r.get_ref().user.clone()).ok();
    let by_display_users = by_display.as_ref().map(|r| r.get_ref().user.clone()).ok();
    p.check(
        &format!("[LU6{tag}] with the exchanged token: UserGet for the user and a uuid naming nobody -> exactly the user (id, the handle as username and as display name); UserFind by the handle -> the user; UserFind by the plain display name -> nobody"),
        got_users.as_ref() == Some(&want) && found.as_ref() == Some(&want) && by_display_users == Some(Vec::new()),
        format!(
            "user_get={} {got_users:?} find_username={} {found:?} find_display={} {by_display_users:?} want={want:?}",
            status(&got),
            status(&by_name),
            status(&by_display),
        ),
    );

    // ---- [LU5] unregister with the exchanged token -----------------------------------------------------
    let before = registration(pool, &repo).await?;
    let gone = lore
        .registry
        .repository_unregister(bearing(
            RepositoryUnregisterRequest {
                id: repo.clone().into(),
            },
            &exchanged,
        )?)
        .await;
    let row = registration(pool, &repo).await?;
    let grants = grants(pool, &repo).await?;
    p.check(
        &format!("[LU5{tag}] the registered row present, then RepositoryUnregister with the exchanged token (aud {PROOF_LORE_AUDIENCE}) -> OK, the row and the repository's grants gone"),
        before.is_some() && code(&gone) == Code::Ok && row.is_none() && grants == 0,
        format!("row_before={before:?} answer={} row={row:?} grants={grants} repository={}", status(&gone), hex(&repo)),
    );

    // ---- [LU7] the tokens lorehub refuses ---------------------------------------------------------------
    let refused = repository(nonce, "refused");
    made.repositories.push(refused.clone());
    let empty = lore
        .registry
        .repository_register(bearing(register(&refused, &format!("{name}-empty")), "")?)
        .await;
    let web = lore
        .registry
        .repository_register(bearing(
            register(&refused, &format!("{name}-swarog")),
            &format!("Bearer {}", user.token),
        )?)
        .await;
    let web_aud = s(&jwt_parts(&user.token).1, "aud");
    let row = registration(pool, &refused).await?;
    p.check(
        &format!("[LU7{tag}] RepositoryRegister by the global creator with an empty authorization and with its {} login token -> UNAUTHENTICATED both with different messages (no token vs a token refused), no row", accountsapi::SWAROG_AUDIENCE),
        code(&empty) == Code::Unauthenticated
            && code(&web) == Code::Unauthenticated
            && message(&empty) != message(&web)
            && web_aud == accountsapi::SWAROG_AUDIENCE
            && row.is_none(),
        format!("empty={} web={} web_aud={web_aud:?} row={row:?}", status(&empty), status(&web)),
    );

    // ---- [LU8] a service token minted with no target -----------------------------------------------------
    let fields = [
        ("grant_types", CLIENT_CREDENTIALS),
        ("confidential", "true"),
        ("default_audience", PROOF_LORE_AUDIENCE),
    ];
    let created = create_client(admin, front, pool, &format!("Lu service {nonce}"), &fields).await?;
    let (service, secret) = match (&created.row, &created.secret) {
        (Some(row), Some(secret)) if created.status == 303 => (row.client_id.clone(), secret.clone()),
        _ => bail!(
            "fixture: Create client (confidential, client_credentials, default audience): {}",
            created.detail()
        ),
    };
    made.principals.push(("client", service.clone()));
    global_creator(pool, "client", &service).await?;
    let (code_s, body) = post_form(
        ctx,
        &format!("{front}{TOKEN}"),
        &Auth::Basic(&service, &secret),
        &[("grant_type", CLIENT_CREDENTIALS)],
    )
    .await?;
    let token = s(&body, "access_token");
    let claims = jwt_parts(&token).1;
    let domains = root_domains(&claims);
    let served = repository(nonce, "service");
    made.repositories.push(served.clone());
    let registered = lore
        .registry
        .repository_register(bearing(register(&served, &format!("{name}-service")), &token)?)
        .await;
    let row = registration(pool, &served).await?;
    let removed = lore
        .registry
        .repository_unregister(bearing(
            RepositoryUnregisterRequest {
                id: served.clone().into(),
            },
            &token,
        )?)
        .await;
    let after = registration(pool, &served).await?;
    p.check(
        &format!("[LU8{tag}] a confidential client with the default audience {PROOF_LORE_AUDIENCE} and the global creator role: client_credentials naming no target -> 200, a service token for that audience with root_domains [{PROOF_LORE_ROOT_DOMAINS}]; RepositoryRegister with it -> OK, the row registered by client:<id> and granted; RepositoryUnregister with it -> OK, the row gone"),
        code_s == 200
            && s(&claims, "aud") == PROOF_LORE_AUDIENCE
            && claims["is_service_account"] == Value::Bool(true)
            && domains == [PROOF_LORE_ROOT_DOMAINS]
            && code(&registered) == Code::Ok
            && row == Some((format!("{name}-service"), format!("client:{service}"), true))
            && code(&removed) == Code::Ok
            && after.is_none(),
        format!(
            "token={code_s} error={:?} aud={:?} is_service_account={} root_domains={domains:?} register={} row={row:?} unregister={} row_after={after:?} client={service}",
            s(&body, "error"),
            s(&claims, "aud"),
            claims["is_service_account"],
            status(&registered),
            status(&removed),
        ),
    );
    Ok(())
}

/// One h2c (prior knowledge) channel to `front`, both service clients on it.
async fn dial(front: &str) -> Result<Lore> {
    let channel = Endpoint::from_shared(front.to_string())
        .context("the front as a gRPC endpoint")?
        .connect_timeout(RPC_DEADLINE)
        .timeout(RPC_DEADLINE)
        .connect()
        .await
        .with_context(|| format!("dial {front} over h2c"))?;
    Ok(Lore {
        users: UserServiceClient::new(channel.clone()),
        registry: RepositoryRegistryServiceClient::new(channel),
    })
}

/// `message` with `authorization` set to `value`: `Bearer <token>` for a token, the raw value when it
/// already names a scheme, empty as given.
fn bearing<T>(message: T, value: &str) -> Result<tonic::Request<T>> {
    let value = if value.is_empty() || value.starts_with("Bearer ") {
        value.to_string()
    } else {
        format!("Bearer {value}")
    };
    let mut request = tonic::Request::new(message);
    request.metadata_mut().insert(
        "authorization",
        value.parse().context("an authorization metadata value")?,
    );
    Ok(request)
}

fn register(id: &[u8], name: &str) -> RepositoryRegisterRequest {
    RepositoryRegisterRequest {
        id: id.to_vec().into(),
        name: name.to_string(),
    }
}

/// Every message of a `RepositoryList` stream as (id, permissions), or the status that ended it.
async fn list(lore: &mut Lore, token: &str) -> std::result::Result<Vec<(Vec<u8>, Vec<String>)>, String> {
    let request = bearing(RepositoryListRequest {}, token).map_err(|e| format!("{e:#}"))?;
    let mut stream = lore
        .registry
        .repository_list(request)
        .await
        .map_err(|e| format!("{:?} {:?}", e.code(), e.message()))?
        .into_inner();
    let mut listed = Vec::new();
    loop {
        match stream.message().await {
            Ok(Some(message)) => listed.push((message.id.to_vec(), message.permission)),
            Ok(None) => return Ok(listed),
            Err(e) => return Err(format!("{:?} {:?} after {}", e.code(), e.message(), listed.len())),
        }
    }
}

fn code<T>(answer: &std::result::Result<tonic::Response<T>, tonic::Status>) -> Code {
    match answer {
        Ok(_) => Code::Ok,
        Err(e) => e.code(),
    }
}

fn status<T>(answer: &std::result::Result<tonic::Response<T>, tonic::Status>) -> String {
    match answer {
        Ok(_) => "Ok".to_string(),
        Err(e) => format!("{:?} {:?}", e.code(), e.message()),
    }
}

/// The refusal's message; empty for an answer that is not a refusal.
fn message<T>(answer: &std::result::Result<tonic::Response<T>, tonic::Status>) -> &str {
    match answer {
        Ok(_) => "",
        Err(e) => e.message(),
    }
}

/// The repository's `lorehub.repositories` row as (name, registered_by, granted).
async fn registration(pool: &PgPool, id: &[u8]) -> Result<Option<(String, String, bool)>> {
    sqlx::query_as("SELECT name, registered_by, granted FROM lorehub.repositories WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .context("read a lorehub.repositories row")
}

/// Whether `principal` holds lorehub's creator role on the repository.
async fn creator_grant(pool: &PgPool, id: &[u8], kind: &str, principal: &str) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM authz.grants WHERE kind = $1 AND resource = $2 \
                         AND principal_kind = $3 AND principal_id = $4 AND role = $5)",
    )
    .bind(KIND)
    .bind(hex(id))
    .bind(kind)
    .bind(principal)
    .bind(CREATOR_ROLE)
    .fetch_one(pool)
    .await
    .context("read a creator grant")
}

async fn grants(pool: &PgPool, id: &[u8]) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM authz.grants WHERE kind = $1 AND resource = $2")
        .bind(KIND)
        .bind(hex(id))
        .fetch_one(pool)
        .await
        .context("count a repository's grants")
}

/// Gives `principal` lorehub's creator role, the whole catalog `create-repo` included, as its global role.
async fn global_creator(pool: &PgPool, kind: &str, principal: &str) -> Result<()> {
    sqlx::query("INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) VALUES ($1, $2, $3, $4)")
        .bind(KIND)
        .bind(kind)
        .bind(principal)
        .bind(CREATOR_ROLE)
        .execute(pool)
        .await
        .context("seed a global creator role")?;
    Ok(())
}

/// The token's `root_domains` claim; empty when absent or not a string list.
fn root_domains(claims: &Value) -> Vec<String> {
    claims["root_domains"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// The host a Lore client checks a token's root domains against when it sends the token to `url`:
/// the URL's domain, else its host (an IP literal), never the port. Restated from Lore v0.14.0
/// `lore-credential/src/util.rs` `domain_from_url_or_url` via `get_domain_or_empty`.
fn lore_host(url: &str) -> String {
    reqwest::Url::parse(url)
        .map(|u| u.domain().or_else(|| u.host_str()).unwrap_or(u.as_str()).to_string())
        .unwrap_or_default()
}

/// Whether a Lore client sends a token whose root domains are `domains` to `host`: equal to one, or
/// under it on a label boundary, a leading `.` ignored. Restated from Lore v0.14.0
/// `lore-credential/src/jwt.rs:238-246` `domain_in_root_domains`; a copy, so it pins the claim, not
/// the real client's behaviour.
fn covers(domains: &[String], host: &str) -> bool {
    domains.iter().any(|domain| {
        let apex = domain.strip_prefix('.').unwrap_or(domain);
        host == apex || host.ends_with(&format!(".{apex}"))
    })
}

/// A 16-byte repository id (Lore's) fresh to this pass.
fn repository(nonce: &str, label: &str) -> Vec<u8> {
    Sha256::digest(format!("lu-{nonce}-{label}").as_bytes())[..16].to_vec()
}

/// The id as authz names the resource: 32 lowercase hex.
fn hex(id: &[u8]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}
