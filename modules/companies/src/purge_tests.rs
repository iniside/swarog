use std::time::Duration;

use opsapi::Status;
use sqlx::{PgConnection, PgPool};
use testdb::test_pool;

use super::purge_user;
use crate::test_support::{companies, forget, mine, plant, uuid};

async fn user_deleted(pool: &PgPool, user: &str) {
    let mut tx = pool.begin().await.unwrap();
    purge_user(&mut tx, user).await.unwrap();
    tx.commit().await.unwrap();
}

/// Returns once another session waits for a lock of `holder`.
async fn someone_waits(holder: &mut PgConnection) {
    let blocked = "SELECT EXISTS (SELECT 1 FROM pg_stat_activity \
                    WHERE datname = current_database() AND pg_backend_pid() = ANY (pg_blocking_pids(pid)))";
    let wait = async {
        while !sqlx::query_scalar::<_, bool>(blocked)
            .fetch_one(&mut *holder)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the other writer waits");
}

/// `accounts` here still knows the account, as one that answered before the deletion.
#[tokio::test]
async fn a_deleted_account_leaves_its_companies_and_is_not_added_again() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (gone, stays) = (uuid(&pool).await, uuid(&pool).await);
    let (one, two) = (plant(&pool, &svc, "Alfa").await, plant(&pool, &svc, "Beta").await);
    for user in [&gone, &stays] {
        svc.add_buyer(&one, user).await.unwrap();
    }
    user_deleted(&pool, &gone).await;
    assert!(mine(&svc, &gone).await.is_empty());
    assert_eq!(svc.find_for_buyer(&gone, &one).await.unwrap(), None);
    assert_eq!(mine(&svc, &stays).await, [one.as_str()]);
    for company in [&one, &two] {
        let refused = svc.add_buyer(company, &gone).await.unwrap_err();
        assert_eq!(refused.status, Status::NotFound);
    }
    user_deleted(&pool, &gone).await;
    assert_eq!(svc.company(&one).await.unwrap().unwrap().buyers, 1);
    forget(&pool, &[&one, &two], &[&gone]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_deleted_while_it_is_added_is_not_added() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let user = uuid(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let mut deletion = pool.begin().await.unwrap();
    purge_user(&mut deletion, &user).await.unwrap();
    let release = async {
        someone_waits(&mut deletion).await;
        deletion.commit().await.unwrap();
    };
    let (added, ()) = tokio::join!(svc.add_buyer(&id, &user), release);
    assert_eq!(added.unwrap_err().status, Status::NotFound);
    assert_eq!(svc.company(&id).await.unwrap().unwrap().buyers, 0);
    forget(&pool, &[&id], &[&user]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_waits_for_an_adding_under_way_and_takes_its_row() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let user = uuid(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let mut adding = pool.begin().await.unwrap();
    let outcome: String = sqlx::query_scalar("SELECT companies.add_buyer($1, $2, 50)")
        .bind(&id)
        .bind(&user)
        .fetch_one(&mut *adding)
        .await
        .unwrap();
    assert_eq!(outcome, "added");
    let release = async {
        someone_waits(&mut adding).await;
        adding.commit().await.unwrap();
    };
    tokio::join!(user_deleted(&pool, &user), release);
    assert_eq!(svc.company(&id).await.unwrap().unwrap().buyers, 0);
    forget(&pool, &[&id], &[&user]).await;
}
