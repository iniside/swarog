//! `ClientDirectory::find_client` against the live store: a live client's summary, a miss
//! for an unknown and a deleted client, and the client id cap before the store.

use super::*;
use accountsapi::grant_types::{AUTHORIZATION_CODE, PASSWORD};
use accountsapi::ClientDirectory as _;

/// A public and a confidential client resolve to their summaries; once the public one is
/// deleted through `Service::delete_client`, its id is the same `None` an unknown id is.
#[tokio::test]
async fn find_client_answers_a_live_client_and_none_for_an_unknown_or_deleted_one() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let public = insert_client(&pool, &[PASSWORD]).await;
    let confidential = format!("t-{}", suffix());
    sqlx::query(
        "INSERT INTO accounts.oidc_clients (client_id, display_name, grant_types, audience, secret_digest) \
         VALUES ($1, 'confidential test client', $2, $3, 'digest')",
    )
    .bind(&confidential)
    .bind([AUTHORIZATION_CODE])
    .bind(accountsapi::SWAROG_AUDIENCE)
    .execute(&pool)
    .await
    .unwrap();

    let live_public = svc.find_client(public.clone()).await;
    let live_confidential = svc.find_client(confidential.clone()).await;
    let unknown = svc.find_client(format!("t-{}", suffix())).await;
    let deleted_rows = svc.delete_client(&public).await;
    let deleted = svc.find_client(public.clone()).await;
    delete_client(&pool, &confidential).await;

    assert_eq!(
        live_public.unwrap(),
        Some(accountsapi::ClientSummary {
            client_id: public.clone(),
            display_name: "accounts test client".into(),
            confidential: false,
        })
    );
    assert_eq!(
        live_confidential.unwrap(),
        Some(accountsapi::ClientSummary {
            client_id: confidential,
            display_name: "confidential test client".into(),
            confidential: true,
        })
    );
    assert_eq!(unknown.unwrap(), None, "an unknown id is a miss, not an error");
    assert!(deleted_rows.unwrap(), "the delete removed the client");
    assert_eq!(
        deleted.unwrap(),
        None,
        "a deleted client is the same miss as an unknown one"
    );
}

/// An id of exactly the cap reaches the store (a miss); one byte more is `Invalid`.
#[tokio::test]
async fn find_client_admits_an_id_at_the_cap_and_refuses_one_byte_more() {
    let Some(pool) = test_pool().await else { return };
    let (_ctx, svc) = wired(&pool).await;
    let cap = accountsapi::MAX_CLIENT_ID_BYTES;

    assert_eq!(svc.find_client("c".repeat(cap)).await.unwrap(), None);
    let err = svc.find_client("c".repeat(cap + 1)).await.unwrap_err();
    assert_eq!(err.status, opsapi::Status::Invalid);
}
