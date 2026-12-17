//! `crate::create_client`, the path `accountsctl create-client` takes, against the live database. A
//! child of `tests` so it reuses that module's live-DB harness.

use accountsapi::grant_types::{AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE};

use super::hosted_login::{registered, serve_default};
use super::token::{assert_error, exchange, issue, post, set, CALLBACK};
use super::*;
use crate::{client_audience, create_client, ClientField, ClientRefusal, CreatedClient, NewClientSpec};

/// A code client returning to [`CALLBACK`] with scope `openid`, of the Lore CLI's audience.
fn code_spec(confidential: bool) -> NewClientSpec {
    let grants = [AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE];
    NewClientSpec {
        audience: "lore-cli".to_string(),
        redirect_uris: vec![CALLBACK.to_string()],
        scopes: vec!["openid".to_string()],
        ..client_spec(&format!("created-{}", suffix()), confidential, &grants)
    }
}

async fn created(pool: &PgPool, spec: &NewClientSpec) -> CreatedClient {
    match create_client(pool, &test_signer(pool), spec).await {
        Ok(created) => created,
        Err(e) => panic!("the spec is valid: {e}"),
    }
}

/// A confidential client redeems a code at `/token` with the secret the create returned, and
/// only with it; the stored digest is that secret's.
#[tokio::test(flavor = "multi_thread")]
async fn a_created_confidential_client_authenticates_with_the_returned_secret() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_default(svc.clone()).await;
    let client = created(&pool, &code_spec(true)).await;
    let secret = client
        .client_secret
        .clone()
        .expect("a confidential client gets a secret");
    let id = client.client_id.as_str();
    let (_, pid) = registered(&svc, "created-conf").await;
    let code = issue(&svc, id, &pid, "openid", None).await;

    let wrong = set(exchange(id, &code), "client_id", None);
    assert_error(
        post(&base, &wrong, Some((id, "cs_wrong"))).await,
        401,
        "invalid_client",
        "wrong secret",
    )
    .await;
    let resp = post(&base, &set(exchange(id, &code), "client_id", None), Some((id, &secret))).await;
    let status = resp.status();
    let row = svc
        .store
        .client(id)
        .await
        .unwrap()
        .expect("the created client is stored");
    delete_client(&pool, id).await;

    assert_eq!(status, 200, "the returned secret authenticates the client");
    assert!(secret.starts_with(crate::secret::CLIENT_SECRET_PREFIX), "a cs_ secret");
    assert!(id.starts_with("c_") && id.len() == 24, "a generated id: {id}");
    assert!(row.confidential);
    assert_eq!(row.grant_types, [AUTHORIZATION_CODE, REFRESH_TOKEN, TOKEN_EXCHANGE]);
    assert_eq!(
        (row.audience.as_str(), row.scopes.as_slice()),
        ("lore-cli", &["openid".to_string()][..])
    );
}

/// A public client gets no secret and redeems a code at `/token` by its id alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_created_public_client_redeems_a_code_without_a_secret() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let base = serve_default(svc.clone()).await;
    let client = created(&pool, &code_spec(false)).await;
    let id = client.client_id.as_str();
    let (_, pid) = registered(&svc, "created-public").await;
    let code = issue(&svc, id, &pid, "openid", None).await;

    let status = post(&base, &exchange(id, &code), None).await.status();
    let confidential = svc
        .store
        .client(id)
        .await
        .unwrap()
        .expect("the created client is stored")
        .confidential;
    delete_client(&pool, id).await;

    assert!(client.client_secret.is_none(), "a public client has no secret");
    assert!(!confidential);
    assert_eq!(status, 200, "the public client redeems its code");
}

/// A spec whose longest token would be over the cap is refused on the root domains and stores nothing.
#[tokio::test]
async fn a_spec_over_the_token_size_cap_is_refused() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let name = format!("over-cap-{}", suffix());
    let domain = |lead: char| {
        format!(
            "{lead}{}.{}.{}.{}",
            "a".repeat(62),
            "b".repeat(63),
            "c".repeat(63),
            "d".repeat(61)
        )
    };
    let spec = NewClientSpec {
        root_domains: "abcdefgh".chars().map(domain).collect(),
        ..client_spec(&name, false, &["password"])
    };
    let refusal = create_client(&pool, &test_signer(&pool), &spec)
        .await
        .err()
        .expect("an over-cap spec is refused");
    let stored: i64 = sqlx::query_scalar("SELECT count(*) FROM accounts.oidc_clients WHERE display_name = $1")
        .bind(&name)
        .fetch_one(&pool)
        .await
        .unwrap();

    let ClientRefusal::Invalid { field, reason } = refusal else {
        panic!("a refusal on the spec: {refusal}")
    };
    assert_eq!(field, ClientField::RootDomains);
    assert!(reason.contains("a verifier accepts"), "{reason}");
    assert_eq!(stored, 0, "a refused create stores no client");
}

/// An unknown grant or scope, which only an operator tool can send, is refused on its field.
#[tokio::test]
async fn an_unknown_grant_or_scope_is_refused() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let unknown_grant = client_spec(&format!("unknown-{}", suffix()), false, &["password", "implicit"]);
    let unknown_scope = NewClientSpec {
        scopes: vec!["openid".to_string(), "not-a-scope".to_string()],
        ..client_spec(&format!("unknown-{}", suffix()), false, &["password"])
    };
    for (spec, want) in [
        (unknown_grant, ClientField::Grants),
        (unknown_scope, ClientField::Scopes),
    ] {
        match create_client(&pool, &test_signer(&pool), &spec).await {
            Err(ClientRefusal::Invalid { field, reason }) => assert_eq!(field, want, "{reason}"),
            Err(e) => panic!("a refusal on {want:?}: {e}"),
            Ok(created) => {
                delete_client(&pool, &created.client_id).await;
                panic!("{want:?}: an unknown value was stored");
            }
        }
    }
}

/// `client_audience` answers a stored client's audience and `None` once it is gone.
#[tokio::test]
async fn client_audience_answers_both_ways() {
    let Some(pool) = test_pool().await else { return };
    ensure_schema(&pool).await;
    let spec = NewClientSpec {
        audience: "lore-cli".to_string(),
        ..client_spec(&format!("exists-{}", suffix()), false, &["password"])
    };
    let id = created(&pool, &spec).await.client_id;
    let before = client_audience(&pool, &id).await.unwrap();
    delete_client(&pool, &id).await;
    let after = client_audience(&pool, &id).await.unwrap();

    assert_eq!(
        before.as_deref(),
        Some("lore-cli"),
        "a stored client answers its audience"
    );
    assert_eq!(after, None, "a deleted client answers none");
}

/// The signer refuses to build without the issuer or the KEK.
#[tokio::test]
async fn the_signer_needs_the_issuer_and_the_kek() {
    let Some(pool) = test_pool().await else { return };
    let issuer = || Some(accountsapi::DEFAULT_OIDC_ISSUER.into());
    let kek = || Some(testdb::DEV_ACCOUNTS_SIGNING_KEK.into());
    let no_issuer = crate::TokenSigner::new(pool.clone(), None, kek())
        .err()
        .expect("no issuer is refused");
    let no_kek = crate::TokenSigner::new(pool.clone(), issuer(), None)
        .err()
        .expect("no KEK is refused");

    assert!(no_issuer.to_string().contains(crate::ISSUER_ENV), "{no_issuer}");
    assert!(no_kek.to_string().contains(crate::KEK_ENV), "{no_kek}");
}
