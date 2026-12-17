//! The purge sweep over the item tables.

use sqlx::PgPool;
use trackerapi::{Items, CONTRIBUTOR_ROLE};

use crate::members::UNKNOWN_USER_NAME;
use crate::purge::sweep_tx;
use crate::test_support::{fixture, new_item, who, Fixture, ALICE, BOB, CAROL};

async fn pool() -> PgPool {
    testdb::test_pool().await.expect("live Postgres required")
}

async fn plant_tombstone(pool: &PgPool, user: &str) {
    sqlx::query("INSERT INTO tracker.purged_users (user_id) VALUES ($1::uuid)")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

async fn sweep(pool: &PgPool, per_fire: i64) -> i64 {
    let mut tx = pool.begin().await.unwrap();
    let changed = sweep_tx(&mut tx, per_fire).await.unwrap();
    tx.commit().await.unwrap();
    changed
}

async fn swept(pool: &PgPool, user: &str) -> bool {
    sqlx::query_scalar("SELECT swept_at IS NOT NULL FROM tracker.purged_users WHERE user_id = $1::uuid")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// `(version, reason, actor is NULL, changes)` of every history row of the item, oldest first.
async fn history(pool: &PgPool, item_id: &str) -> Vec<(i64, String, bool, String)> {
    sqlx::query_as(
        "SELECT version, reason, actor IS NULL, changes::text FROM tracker.item_history \
         WHERE item_id = $1::uuid ORDER BY version",
    )
    .bind(item_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

/// The history rows of the item still naming `user` anywhere.
async fn naming(pool: &PgPool, item_id: &str, user: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM tracker.item_history WHERE item_id = $1::uuid \
         AND (actor = $2::uuid OR on_behalf_of = $2::uuid OR position($2 in changes::text) > 0)",
    )
    .bind(item_id)
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// `on_behalf_of_deleted` of every history row of the item, oldest first.
async fn history_marks(pool: &PgPool, item_id: &str) -> Vec<bool> {
    sqlx::query_scalar(
        "SELECT on_behalf_of_deleted FROM tracker.item_history WHERE item_id = $1::uuid ORDER BY version",
    )
    .bind(item_id)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn get(f: &Fixture, user: &str, key: &str) -> trackerapi::Item {
    let items: &dyn Items = &f.projects;
    items.get_item(who(user), key.into()).await.unwrap().item
}

#[tokio::test]
async fn the_sweep_clears_the_owner_and_anonymises_the_creator_with_a_purge_row_each() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    f.authz.grants(CAROL, &swg, CONTRIBUTOR_ROLE);
    let mut new = new_item(&swg, "bob's");
    new.on_behalf_of = "Bob#0002".into();
    new.delegate = "Carol#0003".into();
    let item = f.create_item(BOB, new).await.unwrap();
    let kept = f.create_item(CAROL, new_item(&swg, "carol's")).await.unwrap();
    let mut new = new_item(&swg, "delegated to bob");
    new.delegate = "Bob#0002".into();
    let delegated = f.create_item(CAROL, new).await.unwrap();
    assert_eq!(
        (item.owner.as_str(), item.created_by.as_str()),
        ("Bob#0002", "Bob#0002")
    );
    assert_eq!(naming(&pool, &item.id, BOB).await, 1);
    assert_eq!(naming(&pool, &delegated.id, BOB).await, 1);

    plant_tombstone(&pool, BOB).await;
    assert_eq!(sweep(&pool, 64).await, 8);
    assert!(swept(&pool, BOB).await);

    let after = get(&f, ALICE, &item.key).await;
    assert_eq!(
        (after.owner.as_str(), after.on_behalf_of.as_str()),
        ("", UNKNOWN_USER_NAME)
    );
    assert_eq!(
        (after.created_by.as_str(), after.delegate.as_str()),
        (UNKNOWN_USER_NAME, "Carol#0003")
    );
    assert_eq!(after.version, 4);
    assert_ne!(after.updated_at, item.updated_at);
    let rows = history(&pool, &item.id).await;
    let purges: Vec<(i64, &str, bool)> = rows[1..]
        .iter()
        .map(|(v, reason, null, _)| (*v, reason.as_str(), *null))
        .collect();
    assert_eq!(purges, [(2, "purge", true), (3, "purge", true), (4, "purge", true)]);
    let cleared: Vec<&str> = rows[1..].iter().map(|(_, _, _, changes)| changes.as_str()).collect();
    assert_eq!(
        cleared,
        [
            r#"{"owner": [null, null]}"#,
            r#"{"created_by": [null, null]}"#,
            r#"{"on_behalf_of": [null, null]}"#
        ]
    );
    assert!(rows[0].2, "the creator's history row loses its actor");
    assert_eq!(naming(&pool, &item.id, BOB).await, 0);
    assert_eq!(history_marks(&pool, &item.id).await, [true, false, false, false]);
    assert_eq!(history_marks(&pool, &kept.id).await, [false]);
    assert!(rows[0].3.contains(CAROL), "another user's id stays: {}", rows[0].3);
    assert_eq!(get(&f, ALICE, &kept.key).await, kept);

    let undelegated = get(&f, ALICE, &delegated.key).await;
    assert_eq!(
        (
            undelegated.delegate.as_str(),
            undelegated.owner.as_str(),
            undelegated.version
        ),
        ("", "Carol#0003", 2)
    );
    let rows = history(&pool, &delegated.id).await;
    let purge: Vec<(i64, &str, bool, &str)> = rows[1..]
        .iter()
        .map(|(v, r, null, c)| (*v, r.as_str(), *null, c.as_str()))
        .collect();
    assert_eq!(purge, [(2, "purge", true, r#"{"delegate": [null, null]}"#)]);
    assert_eq!(naming(&pool, &delegated.id, BOB).await, 0);
}

#[tokio::test]
async fn a_user_with_more_rows_than_per_fire_is_finished_by_a_later_fire_and_only_then_marked() {
    let f = fixture().await;
    let pool = pool().await;
    let swg = f.create(ALICE, "SWG", false).await.unwrap().id;
    f.authz.grants(BOB, &swg, CONTRIBUTOR_ROLE);
    let mut items = Vec::new();
    for title in ["one", "two", "three", "four", "five"] {
        let mut new = new_item(&swg, title);
        new.owner = "Bob#0002".into();
        items.push(f.create_item(ALICE, new).await.unwrap());
    }
    plant_tombstone(&pool, BOB).await;
    assert_eq!(sweep(&pool, 4).await, 4);
    assert!(!swept(&pool, BOB).await);
    let mut owned = 0;
    for item in &items {
        owned += usize::from(get(&f, ALICE, &item.key).await.owner == "Bob#0002");
    }
    assert_eq!(owned, 1, "the owner entry stops at per_fire");
    assert_eq!(sweep(&pool, 4).await, 4);
    assert!(!swept(&pool, BOB).await);
    for item in &items {
        assert_eq!(get(&f, ALICE, &item.key).await.owner, "");
    }
    assert_eq!(sweep(&pool, 4).await, 2);
    assert!(swept(&pool, BOB).await);
    for item in &items {
        assert_eq!(naming(&pool, &item.id, BOB).await, 0);
        assert_eq!(get(&f, ALICE, &item.key).await.version, 2);
    }
    assert_eq!(sweep(&pool, 4).await, 0);
}
