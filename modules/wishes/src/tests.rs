use opsapi::{Identity, Status};
use testdb::test_pool;
use wishesapi::{MyList, Wish, Wishlist};

use crate::test_support::{plant, uuid, wishlist};

#[tokio::test]
async fn a_user_reads_their_own_list_the_newest_first() {
    let Some(pool) = test_pool().await else { return };
    let wishlist = wishlist(&pool).await;
    let (user, other) = (uuid(&pool).await, uuid(&pool).await);
    let mine = |user: &str| wishlist.my_list(Identity::user(user.to_string()));
    assert_eq!(mine(&user).await.unwrap(), MyList::default());

    for (who, product, micros) in [
        (&user, "b", 1),
        (&user, "d", 2),
        (&user, "c", 2),
        (&user, "a", 0),
        (&other, "x", 3),
    ] {
        plant(&pool, who, product, micros).await;
    }
    let wish = |product: &str, micros: i64| Wish {
        product_id: product.into(),
        added_at: format!("2026-01-01T00:00:00.00000{micros}Z"),
    };
    assert_eq!(
        mine(&user).await.unwrap().items,
        [wish("c", 2), wish("d", 2), wish("b", 1), wish("a", 0)]
    );
    assert_eq!(mine(&other).await.unwrap().items, [wish("x", 3)]);

    sqlx::query("DELETE FROM wishes.items WHERE user_id = ANY ($1)")
        .bind([user, other])
        .execute(&pool)
        .await
        .unwrap();
}

/// The pool cannot connect, so a caller without an identity is refused before any statement.
#[tokio::test]
async fn no_identity_is_refused_and_a_dead_database_is_an_error_and_not_an_empty_list() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap();
    let svc = crate::Service::new(pool, None);
    let nobody = svc.my_list(Identity::default()).await.unwrap_err();
    assert_eq!(nobody.status, Status::Invalid);
    let dead = svc.my_list(Identity::user("u".to_string())).await.unwrap_err();
    assert_eq!(dead.status, Status::Internal);
}
