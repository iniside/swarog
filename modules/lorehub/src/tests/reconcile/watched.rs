//! The watch notice a reconcile queues in its own transaction: for a push to the default branch of a
//! watched repository, and for nothing else.

use super::super::watch_notices::{queued, watch, NOTICES};
use super::*;

#[tokio::test]
async fn only_a_default_branch_push_of_a_watched_repository_queues_a_notice() {
    let _notices = NOTICES.lock().await;
    let _serial = SERIAL.lock().await;
    let Some((pool, bus, _, _)) = bridge().await else {
        return;
    };
    let inserted = Inserted::new(&pool);
    let (watched, unwatched) = (inserted.fresh().await, inserted.fresh().await);
    let reads = FakeReads::default();
    for id in [&watched, &unwatched] {
        insert_row(&inserted, id).await;
    }
    watch(&pool, &watched, "w1").await;
    let states = [
        (Some(MAIN), 0xa0, 0xb0),
        (Some(MAIN), 0xa1, 0xb0),
        (Some(MAIN), 0xa1, 0xb1),
        (None, 0xa2, 0xb1),
        (Some(MAIN), 0xa3, 0xb1),
        (Some(MAIN), 0xa3, 0xb1),
    ];
    let hint = Hint {
        branch: MAIN.to_vec(),
        revision: vec![0xa1; 32],
        pushed_by: "P1".into(),
        revision_number: 2,
    };
    for (default, main, dev) in states {
        *reads.default_branch.lock().unwrap() = default.map(|id| id.to_vec());
        reads.set_branches(vec![branch(MAIN, "main", main), branch(DEV, "dev", dev)]);
        for id in [&watched, &unwatched] {
            reconcile(&BOUND, &pool, &bus, &reads, id, std::slice::from_ref(&hint))
                .await
                .unwrap();
        }
    }
    let notices = queued(&pool, &watched).await;
    let want = [
        (Some("P1".to_string()), vec!["p1".to_string()], 0xa1),
        (None, vec![], 0xa3),
    ];
    assert_eq!(
        notices.len(),
        want.len(),
        "a creation, dev and an unread default give none"
    );
    for (notice, (actor, excluded, head)) in notices.iter().zip(want) {
        assert_eq!(notice.kind, lorehubevents::WATCH_PUSHED);
        assert_eq!((notice.actor.clone(), notice.excluded.clone()), (actor, excluded));
        assert_eq!(
            (notice.subject.clone(), notice.branch_name.as_str()),
            (to_hex(&[head; 32]), "main")
        );
    }
    assert!(queued(&pool, &unwatched).await.is_empty(), "nobody watches it");
}
