use bus::{AnyTx, Delivery, TxHandler};
use sqlx::PgPool;
use testdb::test_pool;

use super::{plant_purged_user, PurgeSweepHandler, USERS_PER_FIRE};
use crate::test_support::{drop_database, own_database, plant, products_of, wishlist};

async fn user_deleted(pool: &PgPool, user: &str) {
    let mut tx = pool.begin().await.unwrap();
    plant_purged_user(&mut tx, user).await.unwrap();
    tx.commit().await.unwrap();
}

async fn fired(pool: &PgPool, name: &str) {
    let mut tx = pool.begin().await.unwrap();
    let delivery = Delivery {
        event_id: "wishes-test",
        tx: AnyTx::new(&mut *tx),
    };
    let payload = serde_json::to_vec(&schedulerevents::Fired { name: name.into() }).unwrap();
    PurgeSweepHandler.call(delivery, payload).await.unwrap();
    tx.commit().await.unwrap();
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

const ITEMS: &str = "SELECT count(*) FROM wishes.items";
const UNSWEPT: &str = "SELECT count(*) FROM wishes.purged_users WHERE swept_at IS NULL";

#[tokio::test]
async fn a_deleted_users_list_is_gone_at_once_and_its_rows_with_the_next_purge_fire() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let wishlist = wishlist(&pool).await;
    for (user, product) in [("gone", "a"), ("gone", "b"), ("stays", "a")] {
        plant(&pool, user, product, 0).await;
    }

    user_deleted(&pool, "gone").await;
    assert!(products_of(&wishlist, "gone").await.is_empty());
    assert_eq!(products_of(&wishlist, "stays").await, ["a"]);
    assert_eq!(count(&pool, ITEMS).await, 3);

    fired(&pool, "some-other-schedule").await;
    assert_eq!((count(&pool, ITEMS).await, count(&pool, UNSWEPT).await), (3, 1));

    fired(&pool, schedulerevents::schedule_names::USER_PURGE).await;
    assert_eq!((count(&pool, ITEMS).await, count(&pool, UNSWEPT).await), (1, 0));
    assert_eq!(products_of(&wishlist, "stays").await, ["a"]);

    user_deleted(&pool, "gone").await;
    assert_eq!(count(&pool, UNSWEPT).await, 0, "a repeated event changes nothing");
    drop_database(&shared, &database, pool).await;
}

/// A token that is not old enough stays, and so do the alerts of its user.
#[tokio::test]
async fn a_purge_fire_takes_the_alerts_and_tokens_of_a_deleted_user_and_the_old_tokens_of_everyone() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    wishlist(&pool).await;
    for user in ["gone", "stays"] {
        sqlx::query(
            "INSERT INTO wishes.alerts (user_id, product_id, kind, ended_at, ended_as) \
             VALUES ($1, 'a', 'stock', NULL, NULL), ($1, 'a', 'stock', now(), 'mailed')",
        )
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO wishes.alert_mails (alert_id) SELECT id FROM wishes.alerts WHERE user_id = $1")
            .bind(user)
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO wishes.stop_tokens (token_digest, user_id, expires_at) \
             VALUES (sha256(convert_to($1 || 'old', 'UTF8')), $1, now() - interval '1 second'), \
                    (sha256(convert_to($1 || 'new', 'UTF8')), $1, now() + interval '1 hour')",
        )
        .bind(user)
        .execute(&pool)
        .await
        .unwrap();
    }
    user_deleted(&pool, "gone").await;
    fired(&pool, schedulerevents::schedule_names::USER_PURGE).await;
    let left = "SELECT count(*) FROM wishes.alerts WHERE user_id = 'stays'";
    assert_eq!(
        (
            count(&pool, "SELECT count(*) FROM wishes.alerts").await,
            count(&pool, left).await
        ),
        (2, 2)
    );
    let of_gone = "SELECT count(*) FROM wishes.alert_mails WHERE alert_id NOT IN \
                   (SELECT id FROM wishes.alerts WHERE user_id = 'stays')";
    assert_eq!(
        (
            count(&pool, "SELECT count(*) FROM wishes.alert_mails").await,
            count(&pool, of_gone).await
        ),
        (2, 0)
    );
    let live = "SELECT count(*) FROM wishes.stop_tokens WHERE user_id = 'stays' AND expires_at > now()";
    assert_eq!(
        (
            count(&pool, "SELECT count(*) FROM wishes.stop_tokens").await,
            count(&pool, live).await
        ),
        (1, 1)
    );
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_backlog_of_deleted_users_drains_over_several_fires() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    wishlist(&pool).await;
    for user in 0..=USERS_PER_FIRE {
        let user = format!("u{user}");
        plant(&pool, &user, "a", 0).await;
        user_deleted(&pool, &user).await;
    }
    fired(&pool, schedulerevents::schedule_names::USER_PURGE).await;
    assert_eq!((count(&pool, ITEMS).await, count(&pool, UNSWEPT).await), (1, 1));
    fired(&pool, schedulerevents::schedule_names::USER_PURGE).await;
    assert_eq!((count(&pool, ITEMS).await, count(&pool, UNSWEPT).await), (0, 0));
    drop_database(&shared, &database, pool).await;
}

/// The writer holds the user's lock and has not committed: a sweep that did not wait would leave its row.
#[tokio::test(flavor = "multi_thread")]
async fn a_sweep_waits_for_a_writer_of_the_users_list_and_takes_its_row_too() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    wishlist(&pool).await;
    user_deleted(&pool, "gone").await;

    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT wishes.lock_user('gone')")
        .execute(&mut *writer)
        .await
        .unwrap();
    sqlx::query("INSERT INTO wishes.items (user_id, product_id) VALUES ('gone', 'a')")
        .execute(&mut *writer)
        .await
        .unwrap();
    let release = async {
        let blocked = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                        WHERE datname = current_database() AND pg_backend_pid() = ANY (pg_blocking_pids(pid)))";
        let wait = async {
            while !sqlx::query_scalar::<_, bool>(blocked)
                .fetch_one(&mut *writer)
                .await
                .unwrap()
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(30), wait)
            .await
            .expect("the sweep waits for the writer");
        writer.commit().await.unwrap();
    };
    tokio::join!(fired(&pool, schedulerevents::schedule_names::USER_PURGE), release);
    assert_eq!((count(&pool, ITEMS).await, count(&pool, UNSWEPT).await), (0, 0));
    drop_database(&shared, &database, pool).await;
}
