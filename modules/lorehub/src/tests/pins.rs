//! Pins: `pin` needs read and stops at `MAX_PINS`, `pinned` shows only what the caller still reads,
//! an unregister cascades, and `user.deleted` purges and tombstones.

use super::user::{as_user, assert_refused, insert_named, ops, Loreserver, Ops};
use super::*;
use crate::pins::{purge_user_tx, PIN_LIMIT, USER_DELETED_SUB};
use crate::service::READ;
use lorehubapi::{User, MAX_PINS};

/// A user id no other test uses.
async fn someone(pool: &PgPool) -> String {
    format!("pin-{}", to_hex(&fresh_id(pool).await))
}

/// A granted repository named `name` that `reader` reads.
async fn readable_by(t: &Ops, reader: &str, name: &str) -> RepositoryId {
    let id = fresh_id(&t.pool).await;
    insert_named(&t.rows, &id, name).await;
    t.authz.holds_on(reader, &id, &[READ]);
    id
}

fn names(page: &lorehubapi::RepositoryPage) -> Vec<&str> {
    page.repositories.iter().map(|r| r.name.as_str()).collect()
}

async fn pin_count(pool: &PgPool, user: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM lorehub.pinned_repositories WHERE user_id = $1")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

async fn forget_tombstone(pool: &PgPool, user: &str) {
    sqlx::query("DELETE FROM lorehub.purged_users WHERE user_id = $1")
        .bind(user)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test]
async fn pin_needs_read_and_pinned_lists_the_newest_pin_first() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let first = readable_by(&t, &u, "games/first").await;
    let second = readable_by(&t, &u, "games/second").await;
    let hidden = fresh_id(&t.pool).await;
    insert_named(&t.rows, &hidden, "games/hidden").await;
    let unknown = fresh_id(&t.pool).await;

    for id in [&hidden, &unknown] {
        assert_refused(
            t.user.pin(as_user(&u), to_hex(id)).await,
            Status::NotFound,
            UNKNOWN_REPOSITORY,
        );
    }
    assert_refused(
        t.user.pin(as_user(&u), "nothex".into()).await,
        Status::Invalid,
        MALFORMED_ID,
    );
    assert_eq!(pin_count(&t.pool, &u).await, 0, "a refused pin writes nothing");

    t.user.pin(as_user(&u), to_hex(&first)).await.unwrap();
    t.user.pin(as_user(&u), to_hex(&second)).await.unwrap();
    t.user
        .pin(as_user(&u), to_hex(&first))
        .await
        .expect("a repeated pin is Ok");
    let page = t.user.pinned(as_user(&u)).await.unwrap();
    assert_eq!(names(&page), ["games/second", "games/first"]);
    assert!(page.repositories.iter().all(|r| r.actions.is_empty()) && page.next.is_empty());

    t.user.unpin(as_user(&u), to_hex(&second)).await.unwrap();
    t.user
        .unpin(as_user(&u), to_hex(&second))
        .await
        .expect("unpinning an absent pin is Ok");
    assert_eq!(names(&t.user.pinned(as_user(&u)).await.unwrap()), ["games/first"]);
    let other = someone(&t.pool).await;
    assert!(
        t.user.pinned(as_user(&other)).await.unwrap().repositories.is_empty(),
        "pins are per user"
    );
}

#[tokio::test]
async fn the_pin_past_the_limit_is_refused_until_a_pin_turns_unreadable() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let mut pinned = Vec::new();
    for n in 0..MAX_PINS {
        let id = readable_by(&t, &u, &format!("games/pinned-{n}")).await;
        t.user.pin(as_user(&u), to_hex(&id)).await.unwrap();
        pinned.push(id);
    }
    let extra = readable_by(&t, &u, "games/extra").await;
    assert_refused(
        t.user.pin(as_user(&u), to_hex(&extra)).await,
        Status::Invalid,
        PIN_LIMIT,
    );
    t.user
        .pin(as_user(&u), to_hex(&pinned[0]))
        .await
        .expect("a pinned repository repins at the limit");
    assert_eq!(pin_count(&t.pool, &u).await, MAX_PINS as i64);

    t.authz.holds_on(&u, &pinned[1], &[]);
    t.user
        .pin(as_user(&u), to_hex(&extra))
        .await
        .expect("an unreadable pin does not count");
    assert_eq!(pin_count(&t.pool, &u).await, MAX_PINS as i64);
    let shown = t.user.pinned(as_user(&u)).await.unwrap();
    assert_eq!(shown.repositories.len(), MAX_PINS);
    assert_eq!(shown.repositories[0].name, "games/extra");
}

#[tokio::test]
async fn pinned_drops_a_repository_the_caller_lost_read_on() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let kept = readable_by(&t, &u, "games/kept").await;
    let lost = readable_by(&t, &u, "games/lost").await;
    t.user.pin(as_user(&u), to_hex(&kept)).await.unwrap();
    t.user.pin(as_user(&u), to_hex(&lost)).await.unwrap();

    t.authz.holds_on(&u, &lost, &[]);
    assert_eq!(names(&t.user.pinned(as_user(&u)).await.unwrap()), ["games/kept"]);
    t.authz.holds_globally(&u, &[READ]);
    assert_eq!(
        names(&t.user.pinned(as_user(&u)).await.unwrap()),
        ["games/lost", "games/kept"]
    );
}

#[tokio::test]
async fn an_unregister_cascades_the_pin() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let id = readable_by(&t, &u, "games/gone").await;
    t.authz.holds_on(&u, &id, &[READ, OWNER_ACTION]);
    t.user.pin(as_user(&u), to_hex(&id)).await.unwrap();

    t.user.svc.unregister(user(&u), id.to_vec()).await.unwrap();
    assert_eq!(pin_count(&t.pool, &u).await, 0);
    assert!(t.user.pinned(as_user(&u)).await.unwrap().repositories.is_empty());
}

#[tokio::test]
async fn user_deleted_removes_the_pins_and_a_later_pin_is_not_found() {
    let Some(t) = ops(Loreserver::Absent, None).await else {
        return;
    };
    let u = someone(&t.pool).await;
    let other = someone(&t.pool).await;
    let id = readable_by(&t, &u, "games/purged").await;
    t.authz.holds_on(&other, &id, &[READ]);
    t.user.pin(as_user(&u), to_hex(&id)).await.unwrap();
    t.user.pin(as_user(&other), to_hex(&id)).await.unwrap();

    for _ in 0..2 {
        let mut tx = t.pool.begin().await.unwrap();
        purge_user_tx(&mut tx, &u).await.expect("a redelivery is a no-op");
        tx.commit().await.unwrap();
    }
    assert_eq!(pin_count(&t.pool, &u).await, 0);
    assert_eq!(pin_count(&t.pool, &other).await, 1, "another user's pins stay");
    assert_refused(
        t.user.pin(as_user(&u), to_hex(&id)).await,
        Status::NotFound,
        UNKNOWN_REPOSITORY,
    );
    assert_eq!(pin_count(&t.pool, &u).await, 0);
    forget_tombstone(&t.pool, &u).await;
}

#[tokio::test]
async fn init_subscribes_the_purge_to_user_deleted() {
    let (ctx, _module) = try_wired(FakeCatalog::new([]), env(&[])).unwrap();
    let subs = ctx.bus().subscriptions();
    let want = (USER_DELETED_SUB.id.to_string(), "user.deleted".to_string());
    assert!(subs.contains(&want), "{subs:?}");
    assert!(matches!(USER_DELETED_SUB.start, bus::StartPosition::Genesis));
}
