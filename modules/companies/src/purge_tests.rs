use opsapi::Status;
use sqlx::PgPool;
use testdb::test_pool;

use super::{purge_person, purge_user};
use crate::test_support::{
    add, change, companies, forget, mine, older_add, older_process, plant, rows, someone_waits, uuid,
};

async fn user_deleted(pool: &PgPool, user: &str) {
    let mut tx = pool.begin().await.unwrap();
    purge_user(&mut tx, user).await.unwrap();
    tx.commit().await.unwrap();
}

async fn person_deleted(pool: &PgPool, user: &str) {
    let mut tx = pool.begin().await.unwrap();
    purge_person(&mut tx, user).await.unwrap();
    tx.commit().await.unwrap();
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
    assert_eq!(svc.company(&one).await.unwrap().unwrap().people, 1);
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
    assert_eq!(svc.company(&id).await.unwrap().unwrap().people, 0);
    forget(&pool, &[&id], &[&user]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_waits_for_an_adding_under_way_and_takes_its_row() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    older_process(&pool).await;
    let user = uuid(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let mut adding = pool.begin().await.unwrap();
    assert_eq!(older_add(&mut adding, &id, &user).await, "added");
    let release = async {
        someone_waits(&mut adding).await;
        adding.commit().await.unwrap();
    };
    tokio::join!(user_deleted(&pool, &user), release);
    assert_eq!(svc.company(&id).await.unwrap().unwrap().people, 0);
    forget(&pool, &[&id], &[&user]).await;
}

/// The two subscriptions of one deletion run in any order; an older and this process add between them.
#[tokio::test]
async fn both_subscriptions_leave_no_row_in_either_order() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    older_process(&pool).await;
    let mut conn = pool.acquire().await.unwrap();
    let (one, two) = (plant(&pool, &svc, "Alfa").await, plant(&pool, &svc, "Beta").await);
    let three = plant(&pool, &svc, "Gamma").await;
    let mut gone = Vec::new();
    for older_first in [true, false] {
        let user = uuid(&pool).await;
        assert_eq!(add(&mut conn, &one, &user, "manager", "Ann").await, "added");
        assert_eq!(add(&mut conn, &two, &user, "accountant", "Ann").await, "added");
        assert_eq!(rows(&pool, &user).await, [1, 1, 1, 1]);
        if older_first {
            user_deleted(&pool, &user).await;
        } else {
            person_deleted(&pool, &user).await;
            assert_eq!(rows(&pool, &user).await, [0; 4]);
        }
        assert_eq!(older_add(&mut conn, &three, &user).await, "purged");
        assert_eq!(add(&mut conn, &three, &user, "accountant", "").await, "purged");
        assert_eq!(
            change(&mut conn, &two, &user, Some("buyer"), None, None).await,
            "no person"
        );
        if older_first {
            person_deleted(&pool, &user).await;
        } else {
            user_deleted(&pool, &user).await;
        }
        assert_eq!(rows(&pool, &user).await, [0; 4], "older first: {older_first}");
        person_deleted(&pool, &user).await;
        assert_eq!(add(&mut conn, &one, &user, "buyer", "").await, "purged");
        gone.push(user);
    }
    forget(&pool, &[&one, &two, &three], &[&gone[0], &gone[1]]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_role_changed_while_the_account_is_deleted_leaves_no_row() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (ann, bob) = (uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();
    for user in [&ann, &bob] {
        assert_eq!(add(&mut conn, &id, user, "accountant", "Ann").await, "added");
    }

    let mut deletion = pool.begin().await.unwrap();
    purge_person(&mut deletion, &ann).await.unwrap();
    let release = async {
        someone_waits(&mut deletion).await;
        deletion.commit().await.unwrap();
    };
    let (changed, ()) = tokio::join!(change(&mut conn, &id, &ann, Some("manager"), None, None), release);
    assert_eq!(changed, "no person");
    assert_eq!(rows(&pool, &ann).await, [0; 4]);

    let mut changing = pool.begin().await.unwrap();
    let changed = change(&mut changing, &id, &bob, Some("manager"), None, None).await;
    assert_eq!(changed, "changed");
    let release = async {
        someone_waits(&mut changing).await;
        changing.commit().await.unwrap();
    };
    tokio::join!(person_deleted(&pool, &bob), release);
    assert_eq!(rows(&pool, &bob).await, [0; 4]);
    forget(&pool, &[&id], &[&ann, &bob]).await;
}
