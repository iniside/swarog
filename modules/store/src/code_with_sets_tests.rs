use opsapi::Status;
use testdb::test_pool;

use super::CodeWithSets::{self, Both, CheapestPiece, DearestPiece, OneOfThem};
use super::SettingSaved::{Saved, Stale};
use crate::product_sets::tests::sets_in_force;
use crate::tests::{drop_database, own_database, service};

pub(crate) const WORDS: [(CodeWithSets, &str); 4] = [
    (Both, "both"),
    (OneOfThem, "one_of_them"),
    (DearestPiece, "dearest_piece"),
    (CheapestPiece, "cheapest_piece"),
];

#[tokio::test]
async fn the_setting_is_read_without_a_set_and_starts_as_both() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let read = || async {
        sets_in_force(&pool, &[])
            .await
            .map(|read| (read.sets.len(), read.with_code))
    };
    assert_eq!(read().await.unwrap(), (0, Both), "no row");
    for (revision, (setting, word)) in (0..).zip(WORDS) {
        let saved = svc.save_code_with_sets(revision, word, "tester").await.unwrap();
        assert_eq!(saved, Saved(revision + 1));
        assert_eq!(read().await.unwrap(), (0, setting));
    }
    for bad in ["", "Both", "largest_piece"] {
        let e = svc.save_code_with_sets(4, bad, "tester").await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{bad:?}");
    }
    assert_eq!(
        read().await.unwrap(),
        (0, CheapestPiece),
        "a refused word changes nothing"
    );

    sqlx::query("UPDATE store.code_with_sets SET word = 'a_newer_word'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(read().await.unwrap_err().status, Status::Internal);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_saves_of_one_state_the_second_is_refused() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    assert_eq!(
        svc.save_code_with_sets(3, "both", "tester").await.unwrap(),
        Stale(0),
        "nothing was saved yet"
    );
    for revision in [0, 1] {
        let (a, b) = tokio::join!(
            svc.save_code_with_sets(revision, "one_of_them", "anna"),
            svc.save_code_with_sets(revision, "dearest_piece", "bob")
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        let (saved, stale) = (Saved(revision + 1), Stale(revision + 1));
        let kept = if a == saved { "anna" } else { "bob" };
        assert!([(saved, stale), (stale, saved)].contains(&(a, b)), "{a:?} {b:?}");
        let by: String = sqlx::query_scalar("SELECT updated_by FROM store.code_with_sets")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(by, kept);
    }
    drop_database(&shared, &database, pool).await;
}
