use opsapi::Error;
use testdb::test_pool;

use super::*;
use crate::order_tests::{fed_product, line, user, wired};
use crate::tests::{unique, DB_LOCK};

#[test]
fn a_drawn_number_is_eight_characters_without_look_alikes() {
    for _ in 0..500 {
        let number = random_number().unwrap();
        assert_eq!(number.len(), LENGTH, "{number}");
        assert!(number.bytes().all(|b| ALPHABET.contains(&b)), "{number}");
    }
    assert!(!ALPHABET.iter().any(|b| b"01ILO".contains(b)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_taken_number_is_drawn_again_in_the_same_transaction() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let (p, _) = fed_product(&w.svc, &pool, &unique("f"), 5).await;
    let mut ids = Vec::new();
    for _ in 0..2 {
        let o = w
            .svc
            .start_checkout(user(), vec![line(&p, 1)], unique("k-"))
            .await
            .unwrap();
        ids.push((o.id, o.number.expect("a new order has a number")));
    }
    let [(_, taken), (second, freed)] = <[_; 2]>::try_from(ids).unwrap();
    sqlx::query("DELETE FROM store.order_numbers WHERE order_id = $1")
        .bind(&second)
        .execute(&pool)
        .await
        .unwrap();

    let mut tx = pool.begin().await.unwrap();
    let mut draws = 0;
    let none_free = assign_on(&mut tx, &second, || {
        draws += 1;
        Ok(taken.clone())
    })
    .await;
    assert!(none_free.is_err());
    assert_eq!(draws, ATTEMPTS);

    let mut next = vec![freed.clone(), taken.clone()];
    assign_on(&mut tx, &second, || {
        next.pop().ok_or_else(|| Error::invalid("drawn out"))
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let written: String = sqlx::query_scalar("SELECT number FROM store.order_numbers WHERE order_id = $1")
        .bind(&second)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(written, freed);
}
