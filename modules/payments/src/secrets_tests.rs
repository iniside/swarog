use std::collections::BTreeMap;

use sealing::Kek;
use testdb::test_pool;

use super::{load_secrets, save_secrets};
use crate::test_support::{migrated, unique};
use crate::SECRETS_KEK_ENV;

const KEK_A: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const KEK_B: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";

fn kek(raw: &str) -> Kek {
    Kek::parse(SECRETS_KEK_ENV, raw).unwrap()
}

/// The two secrets of one account.
fn account(name: &str) -> BTreeMap<String, String> {
    ["key", "webhook"]
        .map(|kind| (kind.to_owned(), format!("{kind}-of-{name}")))
        .into()
}

#[tokio::test]
async fn the_secrets_of_a_provider_change_together_and_only_by_a_writer_that_saw_them() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let (kek, provider) = (kek(KEK_A), unique(&pool).await);
    let save = |name, seen, by| {
        let (pool, kek, provider) = (&pool, &kek, &provider);
        async move {
            save_secrets(pool, kek, provider, &account(name), seen, by)
                .await
                .unwrap()
        }
    };
    let stored = async || {
        let stored = load_secrets(&pool, &kek, &provider).await.unwrap();
        stored.map(|s| (s.values, s.version))
    };
    assert_eq!(stored().await, None);
    assert!(!save("first", Some(1), "ann").await);
    assert!(save("first", None, "ann").await);
    assert!(!save("second", None, "bob").await);
    assert_eq!(stored().await, Some((Some(account("first")), 1)));
    assert!(save("second", Some(1), "bob").await);
    assert!(!save("third", Some(1), "ann").await);
    assert_eq!(stored().await, Some((Some(account("second")), 2)));

    let row = "SELECT sealed, updated_by FROM payments.secrets WHERE provider = $1";
    let (sealed, by): (Vec<u8>, String) = sqlx::query_as(row).bind(&provider).fetch_one(&pool).await.unwrap();
    assert!(!sealed.windows(6).any(|part| part == b"second"));
    assert_eq!(by, "bob");
}

#[tokio::test]
async fn secrets_open_only_under_their_key_and_for_their_provider_and_can_be_entered_again() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let (provider, other) = (unique(&pool).await, unique(&pool).await);
    let first = account("first");
    assert!(save_secrets(&pool, &kek(KEK_A), &provider, &first, None, "ann")
        .await
        .unwrap());
    sqlx::query(
        "INSERT INTO payments.secrets (provider, nonce, sealed, updated_by) \
         SELECT $2, nonce, sealed, updated_by FROM payments.secrets WHERE provider = $1",
    )
    .bind(&provider)
    .bind(&other)
    .execute(&pool)
    .await
    .unwrap();
    let moved = load_secrets(&pool, &kek(KEK_A), &other).await.unwrap().unwrap();
    assert_eq!(moved.values, None);

    let stranded = load_secrets(&pool, &kek(KEK_B), &provider).await.unwrap().unwrap();
    assert_eq!((stranded.values, stranded.version), (None, 1));
    let again = account("again");
    assert!(save_secrets(&pool, &kek(KEK_B), &provider, &again, Some(1), "ann")
        .await
        .unwrap());
    let opened = load_secrets(&pool, &kek(KEK_B), &provider).await.unwrap().unwrap();
    assert_eq!(opened.values, Some(again));
}
