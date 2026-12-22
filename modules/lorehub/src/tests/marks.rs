//! Stars and watches: who may set them, that undoing needs no read, the counts in every listing, and
//! that they go with the user and with the repository.

use super::user::{as_user, assert_refused, insert_named, ops, Loreserver, Ops, ANONYMOUS};
use super::*;
use crate::pins::purge_user_tx;
use crate::service::READ;
use lorehubapi::{Marks, RepositoryPage, User};

const NONE: Marks = Marks {
    starred: false,
    watching: false,
};
const BOTH: Marks = Marks {
    starred: true,
    watching: true,
};

/// A user id no other test uses.
async fn someone(pool: &PgPool) -> String {
    format!("mark-{}", to_hex(&fresh_id(pool).await))
}

async fn repository(t: &Ops, name: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, name).await;
    id
}

fn publish(t: &Ops, id: &RepositoryId) {
    t.authz.holds_on(&format!("client {ANONYMOUS}"), id, &[READ]);
}

async fn set_both(t: &Ops, user: &str, id: &RepositoryId, on: bool) {
    t.user.set_star(as_user(user), to_hex(id), on).await.unwrap();
    t.user.set_watch(as_user(user), to_hex(id), on).await.unwrap();
}

async fn marks(t: &Ops, user: &str, id: &RepositoryId) -> Marks {
    t.user.marks(as_user(user), to_hex(id)).await.unwrap()
}

/// The `(stars, watches)` rows of `user`.
async fn kept(pool: &PgPool, user: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM lorehub.repository_stars WHERE user_id = $1), \
                (SELECT count(*) FROM lorehub.repository_watches WHERE user_id = $1)",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_reader_stars_and_watches_apart_and_a_repeat_or_an_undo_is_ok() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let id = repository(&t, "games/marked").await;
    t.authz.holds_on(&u, &id, &[READ]);
    assert_eq!(marks(&t, &u, &id).await, NONE);

    t.user.set_star(as_user(&u), to_hex(&id), true).await.unwrap();
    let starred = Marks { starred: true, ..NONE };
    assert_eq!(marks(&t, &u, &id).await, starred);
    t.user.set_star(as_user(&u), to_hex(&id), false).await.unwrap();
    t.user.set_watch(as_user(&u), to_hex(&id), true).await.unwrap();
    let watching = Marks { watching: true, ..NONE };
    assert_eq!(marks(&t, &u, &id).await, watching);

    for _ in 0..2 {
        set_both(&t, &u, &id, true).await;
        assert_eq!(marks(&t, &u, &id).await, BOTH);
        assert_eq!(kept(&t.pool, &u).await, (1, 1));
    }
    let other = someone(&t.pool).await;
    t.authz.holds_on(&other, &id, &[READ]);
    assert_eq!(marks(&t, &other, &id).await, NONE, "the marks are the caller's own");
    for _ in 0..2 {
        set_both(&t, &u, &id, false).await;
        assert_eq!(kept(&t.pool, &u).await, (0, 0));
    }
}

#[tokio::test]
async fn a_mark_needs_read_and_undoing_it_does_not() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let (member, stranger) = (someone(&t.pool).await, someone(&t.pool).await);
    let private = repository(&t, "games/private").await;
    t.authz.holds_on(&member, &private, &[READ]);
    let unregistered = fresh_id(&t.pool).await;
    t.authz.holds_on(&stranger, &unregistered, &[READ]);
    let pending = fresh_id(&t.pool).await;
    insert_pending(&t.rows, &pending, "p1").await;
    t.authz.holds_on(&stranger, &pending, &[READ]);
    for id in [&private, &unregistered, &pending] {
        let (star, watch) = (
            t.user.set_star(as_user(&stranger), to_hex(id), true).await,
            t.user.set_watch(as_user(&stranger), to_hex(id), true).await,
        );
        assert_refused(star, Status::NotFound, UNKNOWN_REPOSITORY);
        assert_refused(watch, Status::NotFound, UNKNOWN_REPOSITORY);
        assert_refused(
            t.user.marks(as_user(&stranger), to_hex(id)).await,
            Status::NotFound,
            UNKNOWN_REPOSITORY,
        );
    }
    assert_eq!(kept(&t.pool, &stranger).await, (0, 0), "a refusal writes nothing");
    for on in [true, false] {
        assert_refused(
            t.user.set_star(as_user(&member), "nothex".into(), on).await,
            Status::Invalid,
            MALFORMED_ID,
        );
    }

    set_both(&t, &member, &private, true).await;
    t.authz.holds_on(&member, &private, &[]);
    set_both(&t, &member, &private, false).await;
    assert_eq!(kept(&t.pool, &member).await, (0, 0), "undone after read was lost");
}

#[tokio::test]
async fn a_non_member_marks_a_public_repository() {
    let Some(mut t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let id = repository(&t, "games/public").await;
    publish(&t, &id);
    set_both(&t, &u, &id, true).await;
    assert_eq!(marks(&t, &u, &id).await, BOTH);

    t.user.public_client = None;
    assert_refused(
        t.user.set_star(as_user(&u), to_hex(&id), true).await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );
}

#[tokio::test]
async fn an_unreachable_authz_marks_nothing() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let id = repository(&t, "games/unasked").await;
    publish(&t, &id);
    *t.authz.actions_fail.lock().unwrap() = Some(Error::unavailable("authz unreachable"));
    assert_refused(
        t.user.set_star(as_user(&u), to_hex(&id), true).await,
        Status::Unavailable,
        "authz unreachable",
    );
    assert_eq!(kept(&t.pool, &u).await, (0, 0));
}

#[tokio::test]
async fn every_listing_carries_the_counts_and_no_user_id() {
    let Some(t) = ops(Loreserver::Absent, Some(ANONYMOUS)).await else {
        return;
    };
    let id = repository(&t, "games/counted").await;
    let other = repository(&t, "games/other").await;
    publish(&t, &id);
    publish(&t, &other);
    let users = [someone(&t.pool).await, someone(&t.pool).await, someone(&t.pool).await];
    let reader = &users[0];
    t.authz.holds_on(reader, &id, &[READ]);
    t.authz.holds_on(reader, &other, &[READ]);
    for u in &users {
        t.user.set_star(as_user(u), to_hex(&id), true).await.unwrap();
    }
    t.user.set_watch(as_user(&users[1]), to_hex(&id), true).await.unwrap();
    for repo in [&id, &other] {
        t.user.pin(as_user(reader), to_hex(repo)).await.unwrap();
    }

    let assert_counts = |page: RepositoryPage, op: &str, stars: u32| {
        let count = |id: &RepositoryId| {
            let row = page.repositories.iter().find(|r| r.id == to_hex(id)).expect(op);
            (row.stars, row.watchers)
        };
        assert_eq!((count(&id), count(&other)), ((stars, 1), (0, 0)), "{op}");
        let wire = serde_json::to_string(&page).unwrap();
        assert!(!users.iter().any(|u| wire.contains(u.as_str())), "{op}: {wire}");
    };
    for stars in [3, 2] {
        let page = t.user.list(as_user(reader), String::new(), 10).await.unwrap();
        assert_counts(page, "list", stars);
        let page = t.user.public_list(String::new(), 10).await.unwrap();
        assert_counts(page, "public_list", stars);
        let page = t
            .user
            .public_search(String::new(), String::new(), String::new(), 10)
            .await;
        assert_counts(page.unwrap(), "public_search", stars);
        let page = t.user.pinned(as_user(reader)).await.unwrap();
        assert_counts(page, "pinned", stars);
        t.user.set_star(as_user(&users[2]), to_hex(&id), false).await.unwrap();
    }
}

#[tokio::test]
async fn a_deleted_users_marks_go_and_a_late_one_leaves_none() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let (u, other) = (someone(&t.pool).await, someone(&t.pool).await);
    let id = repository(&t, "games/purged").await;
    for user in [&u, &other] {
        t.authz.holds_on(user, &id, &[READ]);
        set_both(&t, user, &id, true).await;
    }
    for _ in 0..2 {
        let mut tx = t.pool.begin().await.unwrap();
        purge_user_tx(&mut tx, &u).await.expect("a redelivery is a no-op");
        tx.commit().await.unwrap();
    }
    assert_eq!(kept(&t.pool, &u).await, (0, 0));
    assert_eq!(kept(&t.pool, &other).await, (1, 1), "another user's marks stay");
    let late = [
        t.user.set_star(as_user(&u), to_hex(&id), true).await,
        t.user.set_watch(as_user(&u), to_hex(&id), true).await,
    ];
    for answer in late {
        assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    }
    assert_eq!(kept(&t.pool, &u).await, (0, 0));
    sqlx::query("DELETE FROM lorehub.purged_users WHERE user_id = $1")
        .bind(&u)
        .execute(&t.pool)
        .await
        .unwrap();
}

/// The purge holds the user's lock with its tombstone uncommitted: the star waits for the commit,
/// then sees the tombstone.
#[tokio::test]
async fn a_star_racing_the_purge_waits_for_it_and_leaves_no_row() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let id = repository(&t, "games/raced").await;
    t.authz.holds_on(&u, &id, &[READ]);
    let mut tx = t.pool.begin().await.unwrap();
    purge_user_tx(&mut tx, &u).await.unwrap();
    let holder: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    let release = async {
        loop {
            let waits: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(holder)
            .fetch_one(&t.pool)
            .await
            .unwrap();
            if waits {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tx.commit().await.unwrap();
    };
    let star = t.user.set_star(as_user(&u), to_hex(&id), true);
    let raced = async { tokio::join!(star, release) };
    let (answer, ()) = tokio::time::timeout(Duration::from_secs(30), raced)
        .await
        .expect("the star waits on the purge, then answers");
    assert_refused(answer, Status::NotFound, UNKNOWN_REPOSITORY);
    assert_eq!(kept(&t.pool, &u).await, (0, 0));
    sqlx::query("DELETE FROM lorehub.purged_users WHERE user_id = $1")
        .bind(&u)
        .execute(&t.pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn an_unregister_takes_the_marks_with_it() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let id = repository(&t, "games/gone").await;
    t.authz.holds_on(&u, &id, &[READ, OWNER_ACTION]);
    set_both(&t, &u, &id, true).await;
    t.user.svc.unregister(user(&u), id.to_vec()).await.unwrap();
    assert_eq!(kept(&t.pool, &u).await, (0, 0));
}
