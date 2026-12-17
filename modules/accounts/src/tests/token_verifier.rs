//! `TokenVerifier::verify_access_token` against the live store: a login token, an exchanged token
//! and a service token from the real `mint_service` verify for their resource server's audience;
//! every failed check is `Ok(None)`, a refused audience list is `Invalid` and an unreadable store
//! is `Unavailable`.

use accountsapi::grant_types::{CLIENT_CREDENTIALS, PASSWORD};
use accountsapi::{Session, SubjectKind, TokenVerifier as _, VerifiedSubject};
use authzapi::ResourceGrant;
use opsapi::Status;

use super::token::token_client;
use super::*;
use crate::jwt::{AccessClaims, ResourceAnswer, Tokens};

/// A resource server audience of its own, so no client row of a parallel test carries it.
fn resource_audience() -> String {
    format!("https://lore.example/{}", suffix())
}

fn answer(audience: &str) -> ResourceAnswer {
    let grant = ResourceGrant {
        resource_id: "urc-*".to_string(),
        permission: vec!["read".to_string()],
    };
    let root_domains = vec!["lore.example".to_string()];
    ResourceAnswer {
        audience: audience.to_string(),
        root_domains,
        grant: Some(grant),
    }
}

/// A new user registered through a public client of `audience`, so its login token carries
/// that audience; the client's id comes back too.
async fn login(pool: &PgPool, svc: &Service, audience: &str) -> (Session, String) {
    let client_id = insert_client_for(pool, &[PASSWORD], audience, &[]).await;
    let email = format!("verifier-{}@test.local", suffix().to_ascii_lowercase());
    let session = svc
        .register(email, "pw".into(), "Verifier".into(), client_id.clone())
        .await
        .unwrap();
    (session, client_id)
}

fn user(id: &str) -> Option<VerifiedSubject> {
    Some(VerifiedSubject {
        kind: SubjectKind::User,
        id: id.to_string(),
    })
}

async fn verify(svc: &Service, token: &str, audiences: &[&str]) -> Option<VerifiedSubject> {
    let audiences = audiences.iter().map(|a| a.to_string()).collect();
    svc.verify_access_token(token.to_string(), audiences).await.unwrap()
}

async fn revoke(pool: &PgPool, column: &str, id: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO accounts.token_revocations ({column}, revoked_at, expires_at) \
         VALUES ($1{}, now(), now() + interval '1 hour')",
        if column == "client_id" { "" } else { "::uuid" }
    )))
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

async fn unrevoke(pool: &PgPool, column: &str, id: &str) {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM accounts.token_revocations WHERE {column}::text = $1"
    )))
    .bind(id)
    .execute(pool)
    .await
    .unwrap();
}

/// A login token verifies for its client's audience, among others, as its user; an exchanged
/// token minted from it verifies for the resource server's audience as the same user.
#[tokio::test(flavor = "multi_thread")]
async fn a_login_and_an_exchanged_token_verify_as_their_user() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let (session, client_id) = login(&pool, &svc, &audience).await;

    let login_subject = verify(&svc, &session.token, &["https://other.example", &audience]).await;
    let subject: AccessClaims = serde_json::from_value(unverified_claims(&session.token)).unwrap();
    let exchange_audience = resource_audience();
    let mut conn = pool.acquire().await.unwrap();
    let (exchanged, _) = svc
        .tokens
        .mint_resource(&mut conn, &subject, answer(&exchange_audience), Tokens::unix_now())
        .await
        .unwrap();
    drop(conn);
    let exchanged_subject = verify(&svc, &exchanged, &[&exchange_audience]).await;
    let exchanged_elsewhere = verify(&svc, &exchanged, &[&audience]).await;

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &client_id).await;
    assert_eq!(login_subject, user(&session.user_id));
    assert_eq!(exchanged_subject, user(&session.user_id));
    assert_eq!(
        exchanged_elsewhere, None,
        "an exchanged token verifies only for its own audience"
    );
}

/// A service token from the real `mint_service` verifies as its client; its client's cut-off
/// refuses it.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_token_verifies_as_its_client_until_the_client_is_cut_off() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let client_id = token_client(&pool, &[CLIENT_CREDENTIALS], true).await;
    let audience = resource_audience();
    let mut conn = pool.acquire().await.unwrap();
    let (token, claims) = svc
        .tokens
        .mint_service(&mut conn, &client_id, answer(&audience), Tokens::unix_now())
        .await
        .unwrap();
    drop(conn);

    let verified = verify(&svc, &token, &[&audience]).await;
    revoke(&pool, "client_id", &client_id).await;
    let cut_off = verify(&svc, &token, &[&audience]).await;
    unrevoke(&pool, "client_id", &client_id).await;
    delete_client(&pool, &client_id).await;

    assert!(claims.is_service_account);
    assert_eq!(
        verified,
        Some(VerifiedSubject {
            kind: SubjectKind::Client,
            id: client_id
        })
    );
    assert_eq!(cut_off, None, "a client cut-off refuses its service token");
}

/// A still-valid token whose user or client row is gone is refused, with no revocation in
/// the way: only the existence check sees it.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_user_or_client_token_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let (session, login_client) = login(&pool, &svc, &audience).await;
    let service_client = token_client(&pool, &[CLIENT_CREDENTIALS], true).await;
    let mut conn = pool.acquire().await.unwrap();
    let (service, _) = svc
        .tokens
        .mint_service(&mut conn, &service_client, answer(&audience), Tokens::unix_now())
        .await
        .unwrap();
    drop(conn);
    assert!(verify(&svc, &session.token, &[&audience]).await.is_some());
    assert!(verify(&svc, &service, &[&audience]).await.is_some());

    cleanup_user(&pool, &session.user_id).await;
    delete_client(&pool, &service_client).await;
    let user_gone = verify(&svc, &session.token, &[&audience]).await;
    let client_gone = verify(&svc, &service, &[&audience]).await;
    delete_client(&pool, &login_client).await;

    assert_eq!(user_gone, None, "a deleted user's still-valid token is refused");
    assert_eq!(
        client_gone, None,
        "a deleted client's still-valid service token is refused"
    );
}

/// Each check refuses with `Ok(None)`: another audience, a forged signature, another `typ`,
/// another issuer, an `exp` past the leeway, an over-cap or malformed token, a revoked family
/// and a user cut-off.
#[tokio::test(flavor = "multi_thread")]
async fn each_failed_check_is_none() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let audience = resource_audience();
    let (session, client_id) = login(&pool, &svc, &audience).await;
    let (other, other_client) = login(&pool, &svc, &audience).await;
    let claims: AccessClaims = serde_json::from_value(unverified_claims(&session.token)).unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let typ = svc.tokens.sign_typed(&mut conn, "JWT", &claims).await.unwrap();
    let issuer = svc
        .tokens
        .sign(
            &mut conn,
            &AccessClaims {
                iss: "https://other.example".into(),
                ..claims.clone()
            },
        )
        .await
        .unwrap();
    let past = Tokens::unix_now() - accountsapi::ACCESS_EXP_LEEWAY.as_secs() as i64 - 5;
    let expired = svc
        .tokens
        .sign(
            &mut conn,
            &AccessClaims {
                exp: past,
                ..claims.clone()
            },
        )
        .await
        .unwrap();
    drop(conn);
    let mut parts: Vec<&str> = session.token.split('.').collect();
    parts[2] = other.token.split('.').nth(2).unwrap();
    let forged = parts.join(".");
    let over = "a".repeat(accountsapi::MAX_ACCESS_TOKEN_BYTES + 1);

    let mut refused = Vec::new();
    for (name, token, aud) in [
        ("another audience", session.token.as_str(), "https://other.example"),
        ("a forged signature", forged.as_str(), audience.as_str()),
        ("another typ", typ.as_str(), audience.as_str()),
        ("another issuer", issuer.as_str(), audience.as_str()),
        ("an exp past the leeway", expired.as_str(), audience.as_str()),
        ("an over-cap token", over.as_str(), audience.as_str()),
        ("a malformed token", "not.a.jwt", audience.as_str()),
    ] {
        refused.push((name, verify(&svc, token, &[aud]).await));
    }
    let live = verify(&svc, &session.token, &[&audience]).await;
    revoke(&pool, "family_id", &claims.sid).await;
    refused.push(("a revoked family", verify(&svc, &session.token, &[&audience]).await));
    unrevoke(&pool, "family_id", &claims.sid).await;
    revoke(&pool, "user_id", &session.user_id).await;
    refused.push(("a user cut-off", verify(&svc, &session.token, &[&audience]).await));
    unrevoke(&pool, "user_id", &session.user_id).await;

    cleanup_user(&pool, &session.user_id).await;
    cleanup_user(&pool, &other.user_id).await;
    delete_client(&pool, &client_id).await;
    delete_client(&pool, &other_client).await;
    assert_eq!(live, user(&session.user_id), "the unaltered token verifies");
    for (name, subject) in refused {
        assert_eq!(subject, None, "{name} must be refused");
    }
}

/// An audience list that is empty, over `MAX_VERIFY_AUDIENCES` or holds Swarog's is `Invalid`
/// before any read: a dead store answers it the same.
#[tokio::test]
async fn a_refused_audience_list_is_invalid_before_any_read() {
    let svc = dead_service_at(
        "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend",
        Arc::new(ArgonVerifier),
    );
    let many: Vec<String> = (0..=accountsapi::MAX_VERIFY_AUDIENCES)
        .map(|i| format!("https://rs{i}.example"))
        .collect();
    for (name, audiences) in [
        ("empty", Vec::new()),
        ("over the cap", many),
        (
            "holding swarog",
            vec![
                "https://lore.example".to_string(),
                accountsapi::SWAROG_AUDIENCE.to_string(),
            ],
        ),
    ] {
        let err = svc.verify_access_token("t".into(), audiences).await.unwrap_err();
        assert_eq!(err.status, Status::Invalid, "{name}");
    }
}

/// Keys and revocations that cannot be read are `Unavailable`, never a refusal.
#[tokio::test]
async fn an_unreadable_store_is_unavailable() {
    let svc = dead_service_at(
        "postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend",
        Arc::new(ArgonVerifier),
    );
    let err = svc
        .verify_access_token("t".into(), vec!["https://lore.example".into()])
        .await
        .unwrap_err();
    assert_eq!(err.status, Status::Unavailable);
}
