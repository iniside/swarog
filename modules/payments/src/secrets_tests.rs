use testdb::test_pool;

use super::*;
use crate::border::Mode;
use crate::registry::tests::{account, kek, set, KEK_A, KEK_B};
use crate::test_support::{migrated, unique};

const NAMES: [&str; 2] = ["key", "webhook"];

/// A charge is open under the test account `first`.
const A_CHARGE_OF_FIRST: &str = "SELECT 'a charge' WHERE $1 <> '' AND ($2, $3) <> ('first', 'test')";

fn of(id: &str) -> SealedSet {
    set(account(id, Mode::Test), &NAMES)
}

#[tokio::test]
async fn the_secrets_of_a_provider_change_together_and_only_by_a_writer_that_saw_them() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let (kek, provider) = (kek(KEK_A), unique(&pool).await);
    let save = async |name, seen, by| {
        save_secrets(&pool, &kek, &provider, &of(name), seen, by, OPEN_ELSEWHERE_SQL)
            .await
            .unwrap()
    };
    let stored = async || {
        let stored = load_secrets(&pool, &kek, &provider).await.unwrap();
        stored.map(|s| (s.set, s.version, s.updated_by))
    };
    assert_eq!(stored().await, None);
    assert_eq!(save("first", Some(1), "ann").await, Saved::Changed);
    assert_eq!(save("first", None, "ann").await, Saved::Done);
    assert_eq!(save("second", None, "bob").await, Saved::Changed);
    assert_eq!(stored().await, Some((Ok(of("first")), 1, "ann".into())));
    assert_eq!(save("second", Some(1), "bob").await, Saved::Done);
    assert_eq!(save("third", Some(1), "ann").await, Saved::Changed);
    assert_eq!(stored().await, Some((Ok(of("second")), 2, "bob".into())));

    let row = "SELECT sealed FROM payments.secrets WHERE provider = $1";
    let sealed: Vec<u8> = sqlx::query_scalar(row).bind(&provider).fetch_one(&pool).await.unwrap();
    assert!(!sealed.windows(6).any(|part| part == b"second"));
}

#[tokio::test]
async fn secrets_open_only_under_their_key_and_for_their_provider_and_can_be_entered_again() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let (provider, other) = (unique(&pool).await, unique(&pool).await);
    let save = async |raw, set: &SealedSet, seen| {
        save_secrets(&pool, &kek(raw), &provider, set, seen, "ann", OPEN_ELSEWHERE_SQL)
            .await
            .unwrap()
    };
    let load = async |raw, provider: &str| {
        let stored = load_secrets(&pool, &kek(raw), provider).await.unwrap().unwrap();
        (stored.set, stored.version)
    };
    assert_eq!(save(KEK_A, &of("first"), None).await, Saved::Done);
    let copy = "INSERT INTO payments.secrets (provider, nonce, sealed, updated_by) \
                SELECT $2, nonce, sealed, updated_by FROM payments.secrets WHERE provider = $1";
    sqlx::query(copy)
        .bind(&provider)
        .bind(&other)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(load(KEK_A, &other).await, (Err(Unopened::OtherKey), 1));

    assert_eq!(load(KEK_B, &provider).await, (Err(Unopened::OtherKey), 1));
    assert_eq!(save(KEK_B, &of("again"), Some(1)).await, Saved::Done);
    assert_eq!(load(KEK_B, &provider).await, (Ok(of("again")), 2));

    let (nonce, sealed) = sealing::seal(&kek(KEK_A), &aad(&provider), b"{}").unwrap();
    sqlx::query("UPDATE payments.secrets SET nonce = $2, sealed = $3 WHERE provider = $1")
        .bind(&provider)
        .bind(nonce)
        .bind(sealed)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(load(KEK_A, &provider).await, (Err(Unopened::Unreadable), 2));
}

/// Rotating a secret of the same account goes through; another account or mode does not, and nothing is written.
#[tokio::test]
async fn a_key_of_another_account_or_mode_waits_while_something_is_open_under_the_old_one() {
    let Some(pool) = test_pool().await else { return };
    migrated(&pool).await;
    let (kek, provider) = (kek(KEK_A), unique(&pool).await);
    let save = async |set: &SealedSet, seen, open| {
        save_secrets(&pool, &kek, &provider, set, seen, "ann", open)
            .await
            .unwrap()
    };
    let open = Saved::StillOpen("a charge".into());
    assert_eq!(save(&of("first"), None, OPEN_ELSEWHERE_SQL).await, Saved::Done);
    let live = set(account("first", Mode::Live), &NAMES);
    for changed in [&of("second"), &live] {
        assert_eq!(save(changed, Some(1), A_CHARGE_OF_FIRST).await, open);
    }
    assert_eq!(save(&of("first"), Some(1), A_CHARGE_OF_FIRST).await, Saved::Done);
    let stored = load_secrets(&pool, &kek, &provider).await.unwrap().unwrap();
    assert_eq!((stored.set, stored.version), (Ok(of("first")), 2));
    assert_eq!(
        save(&live, Some(2), OPEN_ELSEWHERE_SQL).await,
        Saved::Done,
        "nothing is open"
    );
}
