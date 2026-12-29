use giftcardsapi::{GUEST_ACCOUNT, NO_SUCH_CODE};
use sqlx::PgPool;
use testdb::test_pool;

use super::{close_cards, purge_user};
use crate::test_support::{add, balance, coded, mine, on_own_database, owned, run, word, ANN, BOB};

/// The mark waits for a writer that holds the account's lock and is there once, however often the event comes.
#[tokio::test]
async fn a_deleted_account_is_marked_once_and_under_its_lock() {
    let Some(pool) = test_pool().await else { return };
    for _ in 0..2 {
        crate::schema::ddl(&pool).run().await.unwrap();
    }
    let user: String = sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(&pool)
        .await
        .unwrap();

    let mut writer = pool.begin().await.unwrap();
    sqlx::query("SELECT giftcards.lock_user($1)")
        .bind(&user)
        .execute(&mut *writer)
        .await
        .unwrap();
    let mut deletion = pool.begin().await.unwrap();
    sqlx::query("SET LOCAL lock_timeout = '200ms'")
        .execute(&mut *deletion)
        .await
        .unwrap();
    assert!(purge_user(&mut deletion, &user).await.is_err(), "the lock is held");
    deletion.rollback().await.unwrap();
    writer.commit().await.unwrap();

    for _ in 0..2 {
        let mut deletion = pool.begin().await.unwrap();
        purge_user(&mut deletion, &user).await.unwrap();
        deletion.commit().await.unwrap();
    }
    let marks: i64 = sqlx::query_scalar("SELECT count(*) FROM giftcards.purged_users WHERE user_id = $1")
        .bind(&user)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(marks, 1);
}

async fn delete(pool: &PgPool, user: &str) {
    let mut deletion = pool.begin().await.unwrap();
    close_cards(&mut deletion, user).await.unwrap();
    deletion.commit().await.unwrap();
}

/// Whether the card is closed, and whose it is.
async fn end_of(pool: &PgPool, card: &str) -> (bool, Option<String>) {
    sqlx::query_as("SELECT closed_at IS NOT NULL, user_id FROM giftcards.cards WHERE id = $1")
        .bind(card)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// With the mark planted by the older subscription first, and without it.
#[tokio::test]
async fn a_deletion_closes_the_cards_of_the_account_alone_and_nothing_is_added_after_it() {
    on_own_database(async |pool| {
        let bobs = owned(&pool, "bob", BOB, 300).await;
        let (waiting, unused) = coded(&pool, "nobody's", 300).await;
        for (user, marked_before) in [(ANN, true), ("another", false)] {
            let (added, code) = coded(&pool, &format!("{user}/1"), 5_000).await;
            add(&pool, user, &code).await.unwrap();
            let blocked = owned(&pool, &format!("{user}/2"), user, 700).await;
            run(
                &pool,
                "UPDATE giftcards.cards SET blocked_at = now() WHERE id = $1",
                &blocked,
            )
            .await;
            assert_eq!(word(add(&pool, user, "wrong").await), NO_SUCH_CODE);
            if marked_before {
                purge_user(&mut pool.acquire().await.unwrap(), user).await.unwrap();
            }
            for _ in 0..2 {
                delete(&pool, user).await;
            }
            for card in [&added, &blocked] {
                assert_eq!(end_of(&pool, card).await, (true, None));
                assert_eq!(balance(&pool, card).await, 0);
            }
            assert_eq!(mine(&pool, user).await, []);
            assert_eq!(word(add(&pool, user, &unused).await), GUEST_ACCOUNT);
            assert_eq!(word(add(&pool, BOB, &code).await), NO_SUCH_CODE);
            let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM giftcards.wrong_codes WHERE user_id = $1")
                .bind(user)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert_eq!(kept, 0);
        }
        assert_eq!(end_of(&pool, &bobs).await, (false, Some(BOB.into())));
        assert_eq!(end_of(&pool, &waiting).await, (false, None));
        assert_eq!(balance(&pool, &bobs).await + balance(&pool, &waiting).await, 600);
    })
    .await;
}

/// Whichever comes first, the deleted account has no card that is open.
#[tokio::test]
async fn a_code_added_beside_the_deletion_leaves_no_open_card_behind() {
    on_own_database(async |pool| {
        for turn in 0..10 {
            let user = format!("person {turn}");
            let (id, code) = coded(&pool, &user, 5_000).await;
            let (added, ()) = tokio::join!(add(&pool, &user, &code), delete(&pool, &user));
            let want = match added {
                Ok(_) => (true, None, 0),
                Err(refused) => {
                    assert_eq!(word::<()>(Err(refused)), GUEST_ACCOUNT);
                    (false, None, 5_000)
                }
            };
            let (closed, owner) = end_of(&pool, &id).await;
            assert_eq!((closed, owner, balance(&pool, &id).await), want);
        }
    })
    .await;
}
