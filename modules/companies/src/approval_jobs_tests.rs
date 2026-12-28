use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::purge::{purge_person, purge_user, KEEP_APPROVAL_MAIL_DAYS, ROWS_PER_FIRE};
use crate::test_support::{
    add, change, companies, drop_database, forget, own_database, plant, remove, someone_waits, uuid,
};

const DECIDED: [CompanyApprovalState; 3] = [
    CompanyApprovalState::Approved,
    CompanyApprovalState::Rejected,
    CompanyApprovalState::ChangesWanted,
];

fn event(company: &str, buyer: &str, revision: i64, state: CompanyApprovalState) -> CompanyApprovalChanged {
    CompanyApprovalChanged {
        approval_id: format!("request-of-{company}"),
        company_id: company.into(),
        user_id: buyer.into(),
        revision,
        state,
    }
}

async fn keep(pool: &PgPool, changed: &CompanyApprovalChanged) {
    keep_mails(&mut pool.acquire().await.unwrap(), changed).await.unwrap();
}

async fn purge(pool: &PgPool, user: &str) {
    purge_mails(&mut pool.acquire().await.unwrap(), user).await.unwrap();
}

/// The revision, the state and the person of every mail of the company, in this order.
async fn kept(pool: &PgPool, company: &str) -> Vec<(i64, String, String)> {
    sqlx::query_as(
        "SELECT revision, state, user_id FROM companies.approval_mails \
          WHERE company_id = $1 ORDER BY revision, state, user_id",
    )
    .bind(company)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn clear(pool: &PgPool, companies: &[&str], users: &[&str]) {
    sqlx::query("DELETE FROM companies.approval_mails WHERE company_id = ANY ($1)")
        .bind(companies)
        .execute(pool)
        .await
        .unwrap();
    forget(pool, companies, users).await;
}

#[tokio::test]
async fn a_waiting_request_is_told_once_to_every_manager_but_the_one_who_asks() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let (alfa, beta) = (plant(&pool, &svc, "Alfa").await, plant(&pool, &svc, "Beta").await);
    let mut conn = pool.acquire().await.unwrap();
    let mut managers = [uuid(&pool).await, uuid(&pool).await];
    managers.sort();
    let (asker, other, books, elsewhere) = (
        uuid(&pool).await,
        uuid(&pool).await,
        uuid(&pool).await,
        uuid(&pool).await,
    );
    for (company, user, role) in [
        (&alfa, &managers[0], "manager"),
        (&alfa, &managers[1], "manager"),
        (&alfa, &asker, "manager"),
        (&alfa, &other, "buyer"),
        (&alfa, &books, "accountant"),
        (&beta, &elsewhere, "manager"),
    ] {
        assert_eq!(add(&mut conn, company, user, role, "").await, "added");
    }
    let waiting = |revision| event(&alfa, &asker, revision, CompanyApprovalState::Waiting);
    let told = |revision: i64| managers.iter().map(move |m| (revision, "waiting".into(), m.clone()));
    let first: Vec<_> = told(1).collect();
    for _ in 0..2 {
        keep(&pool, &waiting(1)).await;
        assert_eq!(kept(&pool, &alfa).await, first);
    }
    // A mail that is done is not made again.
    sqlx::query("UPDATE companies.approval_mails SET ended_at = now(), ended_as = 'mailed' WHERE company_id = $1")
        .bind(&alfa)
        .execute(&pool)
        .await
        .unwrap();
    keep(&pool, &waiting(1)).await;
    keep(&pool, &waiting(2)).await;
    assert_eq!(kept(&pool, &alfa).await, told(1).chain(told(2)).collect::<Vec<_>>());
    let open: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM companies.approval_mails \
          WHERE company_id = $1 AND ended_at IS NULL AND next_attempt_at <= now() AND attempts = 0",
    )
    .bind(&alfa)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(open, 2);
    assert!(kept(&pool, &beta).await.is_empty());
    clear(&pool, &[&alfa, &beta], &[]).await;
}

#[tokio::test]
async fn a_decision_is_told_to_the_buyer_while_they_are_in_the_company() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (boss, buyer) = (uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(add(&mut conn, &id, &boss, "manager", "").await, "added");
    assert_eq!(add(&mut conn, &id, &buyer, "buyer", "").await, "added");
    for state in DECIDED {
        keep(&pool, &event(&id, &buyer, 1, state)).await;
        keep(&pool, &event(&id, &buyer, 1, state)).await;
    }
    let told = ["approved", "changes_wanted", "rejected"].map(|state| (1, state.to_owned(), buyer.clone()));
    assert_eq!(kept(&pool, &id).await, told);
    let role = change(&mut conn, &id, &buyer, Some("accountant"), None, None).await;
    assert_eq!(role, "changed");
    keep(&pool, &event(&id, &buyer, 2, CompanyApprovalState::Approved)).await;
    assert_eq!(kept(&pool, &id).await.len(), 4);
    assert_eq!(remove(&mut conn, &id, &buyer, None).await, "removed");
    keep(&pool, &event(&id, &buyer, 3, CompanyApprovalState::Approved)).await;
    assert_eq!(kept(&pool, &id).await.len(), 4);
    clear(&pool, &[&id], &[]).await;
}

/// The three subscriptions of one deletion and the event run in any order.
#[tokio::test]
async fn a_deleted_account_has_no_mail_before_or_after_its_deletion() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (buyer, stays) = (uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(add(&mut conn, &id, &stays, "manager", "").await, "added");
    let mut gone = Vec::new();
    for others_first in [true, false] {
        let boss = uuid(&pool).await;
        assert_eq!(add(&mut conn, &id, &boss, "manager", "").await, "added");
        let revision = 1 + i64::from(others_first);
        keep(&pool, &event(&id, &buyer, revision, CompanyApprovalState::Waiting)).await;
        keep(&pool, &event(&id, &boss, revision, CompanyApprovalState::Approved)).await;
        let of_boss = async || {
            let all = kept(&pool, &id).await;
            all.iter().filter(|(_, _, user)| *user == boss).count()
        };
        assert_eq!(of_boss().await, 2);
        if others_first {
            purge_user(&mut conn, &boss).await.unwrap();
            purge_person(&mut conn, &boss).await.unwrap();
        }
        purge(&pool, &boss).await;
        assert_eq!(of_boss().await, 0);
        keep(&pool, &event(&id, &buyer, revision + 2, CompanyApprovalState::Waiting)).await;
        keep(&pool, &event(&id, &boss, revision + 2, CompanyApprovalState::Rejected)).await;
        assert_eq!(of_boss().await, 0, "others first: {others_first}");
        assert_eq!(add(&mut conn, &id, &boss, "manager", "").await, "purged");
        gone.push(boss);
    }
    let left = kept(&pool, &id).await;
    assert_eq!(left.len(), 4);
    assert!(left.iter().all(|(_, _, user)| *user == stays), "{left:?}");
    clear(&pool, &[&id], &[&gone[0], &gone[1]]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_deleted_while_its_mail_is_kept_has_none() {
    let Some(pool) = test_pool().await else { return };
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (buyer, ann, bob) = (uuid(&pool).await, uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();
    for user in [&ann, &bob] {
        assert_eq!(add(&mut conn, &id, user, "manager", "").await, "added");
    }
    let waiting = |revision| event(&id, &buyer, revision, CompanyApprovalState::Waiting);

    let mut deletion = pool.begin().await.unwrap();
    purge_mails(&mut deletion, &ann).await.unwrap();
    let first = waiting(1);
    let release = async {
        someone_waits(&mut deletion).await;
        deletion.commit().await.unwrap();
    };
    tokio::join!(keep(&pool, &first), release);
    assert_eq!(kept(&pool, &id).await, [(1, "waiting".to_owned(), bob.clone())]);

    let mut keeping = pool.begin().await.unwrap();
    keep_mails(&mut keeping, &waiting(2)).await.unwrap();
    let release = async {
        someone_waits(&mut keeping).await;
        keeping.commit().await.unwrap();
    };
    tokio::join!(purge(&pool, &bob), release);
    assert!(kept(&pool, &id).await.is_empty());
    clear(&pool, &[&id], &[&ann, &bob]).await;
}

#[tokio::test]
async fn the_sweep_deletes_old_mails_sent_or_not() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let (svc, _) = companies(&pool).await;
    let id = plant(&pool, &svc, "Alfa").await;
    let (boss, buyer) = (uuid(&pool).await, uuid(&pool).await);
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(add(&mut conn, &id, &boss, "manager", "").await, "added");
    for revision in 1..=4 {
        keep(&pool, &event(&id, &buyer, revision, CompanyApprovalState::Waiting)).await;
    }
    sqlx::raw_sql(
        "UPDATE companies.approval_mails SET kept_at = now() - interval '31 days' WHERE revision < 3; \
         UPDATE companies.approval_mails SET kept_at = now() - interval '29 days' WHERE revision = 3; \
         UPDATE companies.approval_mails SET ended_at = now(), ended_as = 'dropped' WHERE revision IN (2, 3)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("SELECT companies.sweep_approval_mails($1, $2)")
        .bind(KEEP_APPROVAL_MAIL_DAYS)
        .bind(ROWS_PER_FIRE)
        .execute(&pool)
        .await
        .unwrap();
    let left: Vec<i64> = kept(&pool, &id)
        .await
        .into_iter()
        .map(|(revision, ..)| revision)
        .collect();
    assert_eq!(left, [3, 4]);
    drop((conn, svc));
    drop_database(&shared, &database, pool).await;
}
