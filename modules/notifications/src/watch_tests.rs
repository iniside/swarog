//! The `lorehub.watch_notified` fan-in (`watch.rs`) on the live inbox.

use bus::AnyTx;
use lorehubevents::{WatchNotified, MAX_WATCH_RECIPIENTS, WATCH_MERGE_REQUEST_OPENED, WATCH_PUSHED};
use sqlx::PgPool;

use crate::tests::{cleanup, reset_subscription, unique_user, wired, wired_for_delivery, DB_LOCK};
use crate::watch::*;
use testdb::test_pool;

const HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn pushed(notice: &str, actor: &str, to: &[String]) -> WatchNotified {
    WatchNotified {
        notice_id: notice.into(),
        kind: WATCH_PUSHED.into(),
        repository: "0123456789abcdef0123456789abcdef".into(),
        repository_name: "games/ashfall".into(),
        actor_handle: actor.into(),
        subject: HEAD.into(),
        number: 0,
        title: String::new(),
        branch_name: "main".into(),
        recipient_ids: to.to_vec(),
    }
}

fn opened(id: &str, to: &[String]) -> WatchNotified {
    WatchNotified {
        kind: WATCH_MERGE_REQUEST_OPENED.into(),
        subject: id.into(),
        number: 12,
        title: "Fix the door".into(),
        branch_name: String::new(),
        ..pushed(id, "ann#0001", to)
    }
}

/// `(kind, title, actor_handle, repository, subject, number)` of each of `user`'s rows.
async fn rows(pool: &PgPool, user: &str) -> Vec<(String, String, String, String, String, i64)> {
    sqlx::query_as(
        "SELECT kind, title, actor_handle, repository, subject, number FROM notifications.messages \
          WHERE user_id = $1::uuid ORDER BY created_at",
    )
    .bind(user)
    .fetch_all(pool)
    .await
    .unwrap()
}

async fn deliver(svc: &std::sync::Arc<crate::service::Service>, pool: &PgPool, event_id: &str, e: WatchNotified) {
    let mut tx = pool.begin().await.unwrap();
    let delivery = bus::Delivery {
        event_id,
        tx: AnyTx::new(&mut *tx),
    };
    on_watch_notified(svc.clone(), delivery, e).await.unwrap();
    tx.commit().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_emitted_notice_reaches_the_inbox_through_its_subscription() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    reset_subscription(&pool, WATCH_NOTIFIED_SUB.id).await;
    let (ctx, _svc, transport) = wired_for_delivery(&pool).await;
    let user = unique_user(&pool).await;
    let to = [user.clone()];
    let (push, request) = (unique_user(&pool).await, unique_user(&pool).await);
    for e in [pushed(&push, "", &to), opened(&request, &to)] {
        let mut tx = pool.begin().await.unwrap();
        ctx.bus()
            .emit_tx(AnyTx::new(&mut *tx), &lorehubevents::WATCH_NOTIFIED, &e)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
    transport.deliver_all().await.unwrap();

    let repository = "0123456789abcdef0123456789abcdef".to_string();
    let want = vec![
        (
            "repository.pushed".to_string(),
            "main".to_string(),
            String::new(),
            repository.clone(),
            HEAD.to_string(),
            0,
        ),
        (
            "repository.merge_request_opened".to_string(),
            "Fix the door".to_string(),
            "ann#0001".to_string(),
            repository,
            request.clone(),
            12,
        ),
    ];
    assert_eq!(rows(&pool, &user).await, want);
    cleanup(&pool, &[&user]).await;
    for notice in [&push, &request] {
        let _ = asyncevents::testing::cleanup_events(&pool, "notice_id", notice).await;
    }
}

/// lorehub may announce one merge request twice, in two events with two ids.
#[tokio::test]
async fn a_notice_repeated_in_another_event_gives_no_second_row() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let user = unique_user(&pool).await;
    let to = [user.clone()];
    let (request, push) = (unique_user(&pool).await, unique_user(&pool).await);
    for event_id in ["e1", "e1", "e2"] {
        let (of_request, of_push) = (format!("{event_id}-{request}"), format!("{event_id}-{push}"));
        deliver(&svc, &pool, &of_request, opened(&request, &to)).await;
        deliver(&svc, &pool, &of_push, pushed(&push, "ann#0001", &to)).await;
    }
    assert_eq!(rows(&pool, &user).await.len(), 2, "one per notice");

    let next = unique_user(&pool).await;
    deliver(&svc, &pool, &next, pushed(&next, "ann#0001", &to)).await;
    assert_eq!(rows(&pool, &user).await.len(), 3, "another push is another notice");
    cleanup(&pool, &[&user]).await;
}

#[tokio::test]
async fn a_notice_in_two_events_gives_each_of_its_recipients_one_row() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let mut users = Vec::new();
    for _ in 0..=MAX_WATCH_RECIPIENTS {
        users.push(unique_user(&pool).await);
    }
    let notice = unique_user(&pool).await;
    for (n, to) in users.chunks(MAX_WATCH_RECIPIENTS).enumerate() {
        deliver(&svc, &pool, &format!("{n}-{notice}"), pushed(&notice, "", to)).await;
    }
    let (total, distinct): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(DISTINCT user_id) FROM notifications.messages WHERE source_event_id LIKE $1",
    )
    .bind(format!("repository.pushed:{notice}:%"))
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((total, distinct), (101, 101));
    let users: Vec<&str> = users.iter().map(String::as_str).collect();
    cleanup(&pool, &users).await;
}

#[tokio::test]
async fn an_unknown_kind_is_delivered_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let _serialized = DB_LOCK.lock().await;
    let (_ctx, svc) = wired(&pool).await;
    let user = unique_user(&pool).await;
    let e = WatchNotified {
        kind: "released".into(),
        ..pushed(&user, "", std::slice::from_ref(&user))
    };
    deliver(&svc, &pool, &user, e).await;
    assert!(rows(&pool, &user).await.is_empty());
}
