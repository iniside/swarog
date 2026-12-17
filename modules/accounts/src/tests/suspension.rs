//! Suspension (`Service::suspend_user` / `enable_user`) against the live database: every mint
//! path refuses a suspended account with `ACCOUNT_SUSPENDED` and mints no family, the refusals
//! before a redemption consume nothing, and the suspension's user revocations reach
//! `token_state`. A child of `tests` so it reuses that module's live-DB harness.

use accountsapi::grant_types::{AUTHORIZATION_CODE, DEVICE_CODE, PASSWORD, REFRESH_TOKEN, TOKEN_EXCHANGE};
use accountsapi::{TokenState as _, ACCOUNT_SUSPENDED, TOKEN_TYPE_ACCESS};
use authzapi::{AuthzQuery, ResourceAccess, ResourceGrant};
use opsapi::Status;

use super::exchange::{Answer, FakeAuthz};
use super::hosted_login::{client, registered, serve_default};
use super::token::{code_family, exchange as code_form, families, issue, json, post, refresh_used, token_client};
use super::*;
use crate::store::{AgentInsert, SUSPENDED_BY_PARENT};
use crate::web;
use crate::web::device::DEVICE_AUTHORIZATION;
use crate::web::token::TOKEN;

const OPERATOR: &str = "operator:ops";

/// Asserts the `/token` answer to a suspended account.
async fn assert_suspended(resp: reqwest::Response, case: &str) {
    assert_eq!(resp.status(), 400, "{case}");
    let body = json(resp).await;
    assert_eq!(body["error"], "invalid_grant", "{case}");
    assert_eq!(body["error_description"], ACCOUNT_SUSPENDED, "{case}");
}

fn assert_suspended_err<T: std::fmt::Debug>(result: Result<T, Error>, case: &str) {
    let err = result.expect_err(case);
    assert_eq!(
        (err.status, err.msg.as_str()),
        (Status::Unauthorized, ACCOUNT_SUSPENDED),
        "{case}"
    );
}

async fn user_families(pool: &PgPool, user_id: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM accounts.token_families WHERE user_id = $1::uuid")
        .bind(user_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn revoked_in_token_state(svc: &Service, user_id: &str) -> bool {
    svc.token_state()
        .await
        .unwrap()
        .revoked_users
        .iter()
        .any(|r| r.id == user_id)
}

fn refresh_form<'a>(token: &'a str, client_id: &'a str) -> [(&'a str, &'a str); 3] {
    [
        ("grant_type", REFRESH_TOKEN),
        ("refresh_token", token),
        ("client_id", client_id),
    ]
}

/// A password login of a suspended account is refused with no family minted; the suspension
/// cuts the live tokens through a user revocation, keeps the existing family, and both ops are
/// idempotent. Enable lets the login through again.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_password_login_is_refused_until_enabled() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (email, pid) = registered(&svc, "susp-login").await;
    assert!(!revoked_in_token_state(&svc, &pid).await);

    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    let refused = svc.login(email.clone(), "pw".into(), test_client()).await;
    let families_after = user_families(&pool, &pid).await;
    let revoked = revoked_in_token_state(&svc, &pid).await;
    svc.enable_user(&pid).await.unwrap();
    svc.enable_user(&pid).await.unwrap();
    let after_enable = svc.login(email, "pw".into(), test_client()).await;
    let unknown = svc.suspend_user("00000000-0000-4000-8000-000000000000", OPERATOR).await;
    let garbage = svc.enable_user("not-a-uuid").await;
    cleanup_user(&pool, &pid).await;

    assert_suspended_err(refused, "a suspended password login");
    assert_eq!(
        families_after, 1,
        "the registration's family is kept and none is minted"
    );
    assert!(revoked, "the suspension wrote no user revocation");
    assert!(
        after_enable.is_ok(),
        "enable did not restore the login: {after_enable:?}"
    );
    assert_eq!(unknown.unwrap_err().status, Status::NotFound);
    assert_eq!(garbage.unwrap_err().status, Status::NotFound);
}

/// An op-path refresh of a suspended account is refused and rolled back: the token is not
/// consumed, so it rotates once the account is enabled.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_refresh_keeps_its_token_for_enable() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let email = format!("susp-refresh-{}@test.local", suffix().to_ascii_lowercase());
    let session = svc
        .register(email, "pw".into(), "Susp".into(), test_client())
        .await
        .unwrap();

    svc.suspend_user(&session.user_id, OPERATOR).await.unwrap();
    let refused = svc.refresh(session.refresh_token.clone()).await;
    let used = refresh_used(&pool, &session.refresh_token).await;
    svc.enable_user(&session.user_id).await.unwrap();
    let rotated = svc.refresh(session.refresh_token.clone()).await;
    cleanup_user(&pool, &session.user_id).await;

    assert_suspended_err(refused, "a suspended refresh");
    assert!(!used, "a refused refresh consumed its token");
    assert!(rotated.is_ok(), "enable did not restore the refresh: {rotated:?}");
}

/// At `/token`: an authorization code of a suspended account is consumed and refused with no
/// family; a refresh is refused with its token kept.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_code_exchange_and_refresh_are_refused_at_token() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_default(svc.clone()).await;
    let client_id = token_client(&pool, &[AUTHORIZATION_CODE, REFRESH_TOKEN], false).await;
    let (_, pid) = registered(&svc, "susp-code").await;
    let live = json(
        post(
            &base,
            &code_form(&client_id, &issue(&svc, &client_id, &pid, "openid", None).await),
            None,
        )
        .await,
    )
    .await;
    let refresh_token = live["refresh_token"].as_str().unwrap().to_string();
    let code = issue(&svc, &client_id, &pid, "openid", None).await;

    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    let exchanged = post(&base, &code_form(&client_id, &code), None).await;
    assert_suspended(exchanged, "a suspended code exchange").await;
    let family = code_family(&pool, &code).await;
    assert_eq!(
        families(&pool, &family).await,
        0,
        "a suspended code exchange minted a family"
    );
    let replay = post(&base, &code_form(&client_id, &code), None).await;
    assert_eq!(
        json(replay).await["error"],
        "invalid_grant",
        "the refused code was not consumed"
    );
    let refreshed = post(&base, &refresh_form(&refresh_token, &client_id), None).await;
    assert_suspended(refreshed, "a suspended refresh at /token").await;
    assert!(
        !refresh_used(&pool, &refresh_token).await,
        "a refused refresh consumed its token"
    );

    svc.enable_user(&pid).await.unwrap();
    let resp = post(&base, &refresh_form(&refresh_token, &client_id), None).await;
    assert_eq!(resp.status(), 200, "enable did not restore the refresh");

    cleanup_user(&pool, &pid).await;
    delete_client(&pool, &client_id).await;
}

/// An approved device code of a suspended account is consumed by its poll and refused with no
/// family.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_device_poll_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_default(svc.clone()).await;
    let client_id = token_client(&pool, &[DEVICE_CODE, REFRESH_TOKEN], false).await;
    let (_, pid) = registered(&svc, "susp-device").await;
    let form = [("client_id", client_id.as_str()), ("scope", "openid")];
    let resp = client()
        .post(format!("{base}{DEVICE_AUTHORIZATION}"))
        .form(&form)
        .send()
        .await
        .unwrap();
    let pair = json(resp).await;
    let (device_code, user_code) = (
        pair["device_code"].as_str().unwrap(),
        pair["user_code"].as_str().unwrap(),
    );
    let session = svc.store.create_browser_session(&pid).await.unwrap().unwrap();
    assert!(svc
        .store
        .approve_device_code(user_code, &web::session::digest(&session.token))
        .await
        .unwrap());
    sqlx::query(
        "UPDATE accounts.device_codes SET last_polled_at = now() - make_interval(secs => interval_secs + 1)           WHERE device_code_digest = sha256(convert_to($1, 'UTF8'))",
    )
    .bind(device_code)
    .execute(&pool)
    .await
    .unwrap();

    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    let poll = [
        ("grant_type", DEVICE_CODE),
        ("device_code", device_code),
        ("client_id", client_id.as_str()),
    ];
    let resp = client()
        .post(format!("{base}{TOKEN}"))
        .form(&poll)
        .send()
        .await
        .unwrap();
    assert_suspended(resp, "a suspended device poll").await;
    let family: Option<String> = sqlx::query_scalar(
        "SELECT family_id::text FROM accounts.device_codes WHERE device_code_digest = sha256(convert_to($1, 'UTF8'))",
    )
    .bind(device_code)
    .fetch_one(&pool)
    .await
    .unwrap();
    let family = family.expect("the poll redeemed the code");
    assert_eq!(
        families(&pool, &family).await,
        0,
        "a suspended device poll minted a family"
    );

    cleanup_user(&pool, &pid).await;
    delete_client(&pool, &client_id).await;
}

fn granted() -> Answer {
    let grant = ResourceGrant {
        resource_id: "urc-0123abcd".to_string(),
        permission: vec!["read".to_string()],
    };
    let audience = format!("https://lore.example/{}", suffix());
    Answer::Access(ResourceAccess::Granted {
        audience,
        root_domains: Vec::new(),
        grant,
    })
}

/// A token exchange of a token minted before the suspension is refused by the user revocation,
/// and one whose suspension commits while authz answers (after the subject verified, before the
/// mint's locks) is refused by the check after the subject lock; neither mints.
#[tokio::test(flavor = "multi_thread")]
async fn a_suspended_subject_is_never_exchanged() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let fake = FakeAuthz::answering(granted());
    let query: Arc<dyn AuthzQuery> = fake.clone();
    assert!(svc.authz.set(query).is_ok());
    let base = serve_default(svc.clone()).await;
    let client_id = insert_client(&pool, &[PASSWORD, REFRESH_TOKEN, TOKEN_EXCHANGE]).await;
    let subject = |tag: &str| {
        let email = format!("susp-exchange-{tag}-{}@test.local", suffix().to_ascii_lowercase());
        svc.register(email, "pw".into(), "SuspX".into(), client_id.clone())
    };
    let form = |token: &str| {
        vec![
            ("grant_type", TOKEN_EXCHANGE.to_string()),
            ("client_id", client_id.clone()),
            ("subject_token", token.to_string()),
            ("subject_token_type", TOKEN_TYPE_ACCESS.to_string()),
            ("resource", "https://lore.example/repos/0123abcd".to_string()),
        ]
    };

    let before = subject("before").await.unwrap();
    svc.suspend_user(&before.user_id, OPERATOR).await.unwrap();
    let resp = client()
        .post(format!("{base}{TOKEN}"))
        .form(&form(&before.token))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400, "a pre-suspension token was exchanged");
    assert_eq!(json(resp).await["error"], "invalid_grant");

    let during = subject("during").await.unwrap();
    let (hook_svc, uid) = (svc.clone(), during.user_id.clone());
    fake.during(Arc::new(move || {
        let (svc, uid) = (hook_svc.clone(), uid.clone());
        Box::pin(async move { svc.suspend_user(&uid, OPERATOR).await.unwrap() })
    }));
    let resp = client()
        .post(format!("{base}{TOKEN}"))
        .form(&form(&during.token))
        .send()
        .await
        .unwrap();
    assert_suspended(resp, "a suspension committed between verify and lock").await;
    assert_eq!(fake.asked().len(), 1, "authz was asked for the pre-suspension token");

    cleanup_user(&pool, &before.user_id).await;
    cleanup_user(&pool, &during.user_id).await;
    delete_client(&pool, &client_id).await;
}

/// A parent's suspension refuses its agent's mint and revokes the agent's tokens; enabling the
/// parent lets the agent mint again.
#[tokio::test(flavor = "multi_thread")]
async fn a_parents_suspension_refuses_its_agent() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_default(svc.clone()).await;
    let client_id = token_client(&pool, &[AUTHORIZATION_CODE], false).await;
    let (_, pid) = registered(&svc, "susp-parent").await;
    let mut tx = pool.begin().await.unwrap();
    let aid = match svc.store.insert_agent_user_tx(&mut tx, &pid, "SuspBot").await.unwrap() {
        AgentInsert::Created(user) => user.id,
        other => panic!("agent not created: {other:?}"),
    };
    tx.commit().await.unwrap();

    svc.suspend_user(&pid, OPERATOR).await.unwrap();
    let code = issue(&svc, &client_id, &aid, "", None).await;
    let refused = post(&base, &code_form(&client_id, &code), None).await;
    let agent_revoked = revoked_in_token_state(&svc, &aid).await;
    let agent_families = user_families(&pool, &aid).await;
    svc.enable_user(&pid).await.unwrap();
    let code = issue(&svc, &client_id, &aid, "", None).await;
    let minted = post(&base, &code_form(&client_id, &code), None).await.status();
    let mut tx = pool.begin().await.unwrap();
    assert!(svc.store.suspend_tx(&mut tx, &aid, SUSPENDED_BY_PARENT).await.unwrap());
    tx.commit().await.unwrap();
    let code = issue(&svc, &client_id, &aid, "", None).await;
    let own = post(&base, &code_form(&client_id, &code), None).await;

    assert_suspended(refused, "an agent of a suspended parent").await;
    assert!(
        agent_revoked,
        "the parent's suspension did not revoke the agent's tokens"
    );
    assert_eq!(agent_families, 0, "an agent of a suspended parent minted a family");
    assert_eq!(minted, 200, "enabling the parent did not restore the agent");
    assert_suspended(own, "an agent's own suspension").await;

    sqlx::query("DELETE FROM accounts.users WHERE id = $1::uuid")
        .bind(&aid)
        .execute(&pool)
        .await
        .unwrap();
    cleanup_user(&pool, &pid).await;
    delete_client(&pool, &client_id).await;
}

/// A suspender that is neither `operator:<login>` nor the parent is Invalid and writes no
/// suspension and no revocation.
#[tokio::test(flavor = "multi_thread")]
async fn an_unknown_suspender_is_refused_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let (_, pid) = registered(&svc, "susp-bogus").await;
    let bogus = svc.suspend_user(&pid, "bogus").await;
    let blank_login = svc.suspend_user(&pid, "operator:").await;
    let written: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM accounts.suspensions WHERE user_id = $1::uuid), \
                (SELECT count(*) FROM accounts.token_revocations WHERE user_id = $1::uuid)",
    )
    .bind(&pid)
    .fetch_one(&pool)
    .await
    .unwrap();
    cleanup_user(&pool, &pid).await;

    for (result, case) in [(bogus, "bogus"), (blank_login, "operator:")] {
        assert_eq!(result.unwrap_err().status, Status::Invalid, "{case}");
    }
    assert_eq!(
        written,
        (0, 0),
        "a refused suspender wrote a suspension or a revocation"
    );
}
