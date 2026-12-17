//! `ServiceTokens::mint_service_token`, the wire face of the client credentials grant, against the
//! live database with the token exchange's fake authz query: the token `/token` would mint for the
//! client and audience, and each refusal as its wire status.

use accountsapi::grant_types::{AUTHORIZATION_CODE, CLIENT_CREDENTIALS};
use accountsapi::{ServiceTokens as _, SubjectKind, TokenVerifier as _, VerifiedSubject};
use authzapi::{AuthzQuery, ResourceAccess, ResourceGrant};
use opsapi::Status;

use super::exchange::{Answer, FakeAuthz};
use super::token::{token_client, SECRET};
use super::*;
use crate::jwt::ACCESS_TTL_SECS;

fn resource_audience() -> String {
    format!("https://lore.example/{}", suffix())
}

fn granted(audience: &str) -> Answer {
    let grant = ResourceGrant {
        resource_id: "urc-*".to_string(),
        permission: vec!["read".to_string()],
    };
    Answer::Access(ResourceAccess::Granted {
        audience: audience.to_string(),
        root_domains: Vec::new(),
        grant,
    })
}

/// A wired service asking `fake` and a confidential client listing only the grant.
async fn setup(pool: &PgPool, answer: Answer) -> (Context, Arc<Service>, Arc<FakeAuthz>, String) {
    let (ctx, svc) = wired(pool).await;
    let fake = FakeAuthz::answering(answer);
    let query: Arc<dyn AuthzQuery> = fake.clone();
    assert!(svc.authz.set(query).is_ok(), "a fresh service holds no authz query");
    let client_id = token_client(pool, &[CLIENT_CREDENTIALS], true).await;
    (ctx, svc, fake, client_id)
}

async fn mint(
    svc: &Service,
    client_id: &str,
    secret: &str,
    audience: &str,
) -> Result<accountsapi::ServiceToken, Error> {
    svc.mint_service_token(client_id.to_string(), secret.to_string(), audience.to_string())
        .await
}

/// A client holding a global lorehub role gets the service token `/token` mints: of the client
/// itself, for the requested audience, carrying `urc-*`, living the access TTL, and the
/// TokenVerifier takes it for that audience as the client.
#[tokio::test(flavor = "multi_thread")]
async fn a_granted_client_gets_a_verifiable_service_token_for_the_audience() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let (_ctx, svc, fake, client_id) = setup(&pool, granted(&audience)).await;

    let minted = mint(&svc, &client_id, SECRET, &audience).await.unwrap();
    let claims = unverified_claims(&minted.token);
    let verified = svc
        .verify_access_token(minted.token.clone(), vec![audience.clone()])
        .await
        .unwrap();
    delete_client(&pool, &client_id).await;

    assert_eq!(minted.expires_in_secs, ACCESS_TTL_SECS);
    assert_eq!(claims["aud"], audience.as_str());
    assert_eq!(claims["sub"], client_id.as_str());
    assert_eq!(claims["is_service_account"], true);
    assert_eq!(
        claims["resources"],
        serde_json::json!([{ "resource_id": "urc-*", "permission": ["read"] }])
    );
    assert_eq!(
        verified,
        Some(VerifiedSubject {
            kind: SubjectKind::Client,
            id: client_id.clone()
        })
    );
    let principal = authzapi::Principal {
        kind: authzapi::PrincipalKind::Client,
        id: client_id,
    };
    assert_eq!(fake.asked_audience(), [(principal, audience)]);
}

/// A wrong secret, an unknown client and a confidential client not listing the grant are the one
/// `Unauthorized` with one message, and authz is never asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_refusal_is_one_unauthorized_before_authz() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let (_ctx, svc, fake, client_id) = setup(&pool, granted(&audience)).await;
    let unlisted = token_client(&pool, &[AUTHORIZATION_CODE], true).await;
    let public = token_client(&pool, &[CLIENT_CREDENTIALS], false).await;

    let refusals = [
        mint(&svc, &client_id, "cs_wrong", &audience).await.unwrap_err(),
        mint(&svc, &format!("t-unknown-{}", suffix()), SECRET, &audience)
            .await
            .unwrap_err(),
        mint(&svc, &unlisted, SECRET, &audience).await.unwrap_err(),
        mint(&svc, &public, SECRET, &audience).await.unwrap_err(),
    ];
    for id in [&client_id, &unlisted, &public] {
        delete_client(&pool, id).await;
    }

    for refusal in &refusals {
        assert_eq!(
            (refusal.status, refusal.msg.as_str()),
            (Status::Unauthorized, "client refused")
        );
    }
    assert!(
        fake.asked_audience().is_empty() && fake.asked().is_empty(),
        "authz asked: {:?}",
        fake.asked_audience()
    );
}

/// A client deleted through the service is refused like an unknown one.
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_client_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let (_ctx, svc, _fake, client_id) = setup(&pool, granted(&audience)).await;
    assert!(svc.delete_client(&client_id).await.unwrap(), "the client is deleted");

    let refusal = mint(&svc, &client_id, SECRET, &audience).await.unwrap_err();
    assert_eq!(
        (refusal.status, refusal.msg.as_str()),
        (Status::Unauthorized, "client refused")
    );
}

/// A client holding no lorehub role authz admits, or one authz lets only list, gets no token, so no
/// `urc-*`: `Forbidden`. An
/// audience no resource server has is `Invalid`, as is a padded one, refused before authz.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_without_access_or_an_unknown_audience_gets_no_token() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let (_ctx, svc, fake, client_id) = setup(&pool, Answer::Access(ResourceAccess::Denied)).await;

    let denied = mint(&svc, &client_id, SECRET, &audience).await.unwrap_err();
    fake.answer(Answer::Access(ResourceAccess::Listing {
        audience: audience.clone(),
        root_domains: Vec::new(),
    }));
    let listed = mint(&svc, &client_id, SECRET, &audience).await.unwrap_err();
    fake.answer(Answer::Access(ResourceAccess::NotAResource));
    let unknown = mint(&svc, &client_id, SECRET, &audience).await.unwrap_err();
    let asked = fake.asked_audience().len();
    let padded = mint(&svc, &client_id, SECRET, &format!(" {audience}"))
        .await
        .unwrap_err();
    let belled = mint(&svc, &client_id, SECRET, &format!("{audience}\u{7}"))
        .await
        .unwrap_err();
    let asked_after = fake.asked_audience().len();
    delete_client(&pool, &client_id).await;

    assert_eq!(denied.status, Status::Forbidden);
    assert_eq!(
        listed.status,
        Status::Forbidden,
        "a list-only answer is no token for the bridge"
    );
    assert_eq!(unknown.status, Status::Invalid);
    assert_eq!(padded.status, Status::Invalid);
    assert_eq!(belled.status, Status::Invalid);
    assert_eq!(
        (asked, asked_after),
        (3, 3),
        "a padded or control-character audience never reaches authz"
    );
}

/// authz is asked outside the mint's transaction, which re-checks the client: a client deleted
/// while authz answers is the client refusal, not a token.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_deleted_while_authz_answers_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let (_ctx, svc, fake, client_id) = setup(&pool, granted(&audience)).await;
    let (hook_svc, hook_client) = (svc.clone(), client_id.clone());
    fake.during(Arc::new(move || {
        let (svc, client_id) = (hook_svc.clone(), hook_client.clone());
        Box::pin(async move {
            assert!(
                svc.delete_client(&client_id).await.unwrap(),
                "the client is deleted while authz answers"
            );
        })
    }));

    let refusal = mint(&svc, &client_id, SECRET, &audience).await.unwrap_err();

    assert_eq!(
        fake.asked_audience().len(),
        1,
        "authz answered before the mint's re-check"
    );
    assert_eq!(
        (refusal.status, refusal.msg.as_str()),
        (Status::Unauthorized, "client refused")
    );
}

/// An authz that cannot answer, or a process that resolved no authz query, is `Unavailable`,
/// never a token or a refusal of the client.
#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_or_missing_authz_is_unavailable() {
    let Some(pool) = test_pool().await else { return };
    let audience = resource_audience();
    let (_ctx, svc, fake, client_id) = setup(&pool, Answer::Fail(|| Error::unavailable("authz down"))).await;
    let (_bare_ctx, bare) = wired(&pool).await;

    let down = mint(&svc, &client_id, SECRET, &audience).await.unwrap_err();
    let missing = mint(&bare, &client_id, SECRET, &audience).await.unwrap_err();
    delete_client(&pool, &client_id).await;

    assert_eq!(fake.asked_audience().len(), 1, "only the wired service asks authz");
    assert_eq!(down.status, Status::Unavailable);
    assert_eq!(missing.status, Status::Unavailable);
}
