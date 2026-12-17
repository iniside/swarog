//! Concurrency tests on the live database. Each one STAGES its interleaving: a test-owned
//! transaction holds a lock (a party's advisory lock, or `party.parties`), the racers run on
//! their own tagged pools, and `wait_blocked` observes in `pg_stat_activity` that each racer
//! is parked before the lock is released — explicit happens-before, never a sleep.
//!
//! The tests that hold `ACCESS EXCLUSIVE` on a party table take `DB_LOCK`: while that
//! request is queued, any transaction that holds a `parties` lock and then reads `parties`
//! over ANOTHER connection waits behind it while the holder waits for that transaction — a
//! cycle the database cannot see. No production path spans two connections that way; the
//! only test that does (`no_party_get_before_…`) takes `DB_LOCK` as well.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use opsapi::Status;
use partyapi::{User as _, NOT_READY, READY};

use crate::service::{ALREADY_IN_PARTY, INVITE_NOT_FOUND};
use crate::tests::*;

async fn leader_count(pool: &sqlx::PgPool, user: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM party.parties WHERE leader_id = $1::uuid")
        .bind(user)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Once-wrong branch: the `23505` mapping in `create`. `create` parks on the user lock while
/// another transaction's accept of the same user is uncommitted, and when that commits the
/// loser must answer `Conflict` ("already in a party"), not `Internal`, and leave no party of
/// its own. The winner is the production `party.accept`, held uncommitted in a test-owned tx.
#[tokio::test(flavor = "multi_thread")]
async fn create_losing_to_an_uncommitted_join_is_conflict_not_internal() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, user] = fx.users();
            let party = create_party(&fx, &leader).await;
            let invite = invite_id(&fx, &leader, &user).await;
            let mut tx = hold_party_lock(&fx, &party).await;
            accept_in(&fx, &mut tx, &party, &user, &invite).await;

            let racer = fx.racer(2);
            let svc = racer.svc.clone();
            let p = user.clone();
            let create = tokio::spawn(async move { svc.create(who(&p)).await });
            wait_blocked(&fx.pool, &racer.app).await;
            tx.commit().await.unwrap();

            let err = finish("create", create).await.expect_err("the PK loser must fail");
            assert_eq!(err.status, Status::Conflict, "23505 must map to Conflict, got {err:?}");
            assert_eq!(err.msg, ALREADY_IN_PARTY);
            assert_eq!(party_of(&fx.pool, &user).await.as_deref(), Some(party.as_str()));
            assert_eq!(leader_count(&fx.pool, &user).await, 0, "the loser created no party");
        })
        .await;
}

/// Once-wrong branch: the `23505` mapping in `accept` (the other direction). `accept` is held
/// at its party lock, a writer that does NOT take the user lock (a bare member insert:
/// `create` itself would park behind the accept's user lock) commits the same user's
/// party first, and the released accept's member insert hits the PK: `Conflict`, with the
/// accept's invite delete rolled back and nothing pushed by the loser.
#[tokio::test(flavor = "multi_thread")]
async fn accept_losing_to_a_create_is_conflict_and_keeps_its_invite() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, user] = fx.users();
            let party = create_party(&fx, &leader).await;
            let invite = invite_id(&fx, &leader, &user).await;
            let tx = hold_party_lock(&fx, &party).await;

            let racer = fx.racer(2);
            let svc = racer.svc.clone();
            let (p, i) = (user.clone(), invite.clone());
            let accept = tokio::spawn(async move { svc.accept(who(&p), i).await });
            wait_blocked(&fx.pool, &racer.app).await;

            let created: String = sqlx::query_scalar(
                "INSERT INTO party.members (user_id, party_id, ready, joined_at, lease_until) \
             VALUES ($1::uuid, gen_random_uuid(), 'not_ready', now(), \
                     now() + interval '60 seconds') \
             RETURNING party_id::text",
            )
            .bind(&user)
            .fetch_one(&fx.pool)
            .await
            .unwrap();
            tx.rollback().await.unwrap();

            let err = finish("accept", accept).await.expect_err("the PK loser must fail");
            assert_eq!(err.status, Status::Conflict, "23505 must map to Conflict, got {err:?}");
            assert_eq!(err.msg, ALREADY_IN_PARTY);
            assert!(
                invite_exists(&fx.pool, &invite).await,
                "the failed accept rolled its consume back"
            );
            assert_eq!(party_of(&fx.pool, &user).await.as_deref(), Some(created.as_str()));
            assert_eq!(
                fx.sink.states_to(&leader).len(),
                1,
                "the loser pushed nothing to the party it failed to join"
            );
        })
        .await;
}

/// Once-wrong branch: the invite row lock in `party.accept`. A decline deletes the invite
/// without the party lock; an accept that read the invite before the decline committed parks on
/// its row, and once released must answer NotFound, not join on the vanished invite.
#[tokio::test(flavor = "multi_thread")]
async fn accept_parked_on_a_declining_invite_is_not_found_and_does_not_join() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, user] = fx.users();
            create_party(&fx, &leader).await;
            let invite = invite_id(&fx, &leader, &user).await;

            let mut decline = fx.pool.begin().await.unwrap();
            let deleted = sqlx::query("DELETE FROM party.invites WHERE id = $1::uuid AND invitee_id = $2::uuid")
                .bind(&invite)
                .bind(&user)
                .execute(&mut *decline)
                .await
                .unwrap();
            assert_eq!(deleted.rows_affected(), 1);

            let racer = fx.racer(2);
            let svc = racer.svc.clone();
            let (p, i) = (user.clone(), invite.clone());
            let accept = tokio::spawn(async move { svc.accept(who(&p), i).await });
            wait_blocked(&fx.pool, &racer.app).await;
            decline.commit().await.unwrap();

            let err = finish("accept", accept)
                .await
                .expect_err("the declined invite must not admit");
            assert_eq!(err.status, Status::NotFound, "got {err:?}");
            assert_eq!(err.msg, INVITE_NOT_FOUND);
            assert!(
                party_of(&fx.pool, &user).await.is_none(),
                "the accept joined on a declined invite"
            );
        })
        .await;
}

/// Once-wrong branch: the advisory-lock capacity gate. Two accepts, each past its invite
/// check, are both parked on a 7-member party's lock; released, exactly ONE is admitted
/// (the count is taken under the lock) and the other is `Conflict` ("party is full"). Without
/// the lock both would count 7 and the party would reach 9.
#[tokio::test(flavor = "multi_thread")]
async fn two_concurrent_accepts_into_a_seven_member_party_admit_exactly_one() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let leader = fx.user();
            let party = create_party(&fx, &leader).await;
            for _ in 0..6 {
                let p = fx.user();
                join(&fx, &leader, &p).await;
            }
            assert_eq!(members_of(&fx.pool, &party).await.len(), 7);
            let [x, y] = fx.users();
            let invite_x = invite_id(&fx, &leader, &x).await;
            let invite_y = invite_id(&fx, &leader, &y).await;
            let tx = hold_party_lock(&fx, &party).await;

            let (rx, ry) = (fx.racer(2), fx.racer(2));
            let (svc_x, svc_y) = (rx.svc.clone(), ry.svc.clone());
            let (px, ix) = (x.clone(), invite_x.clone());
            let (py, iy) = (y.clone(), invite_y.clone());
            let hx = tokio::spawn(async move { svc_x.accept(who(&px), ix).await });
            let hy = tokio::spawn(async move { svc_y.accept(who(&py), iy).await });
            wait_blocked(&fx.pool, &rx.app).await;
            wait_blocked(&fx.pool, &ry.app).await;
            fx.sink.clear();
            tx.rollback().await.unwrap();

            let results = [finish("accept x", hx).await, finish("accept y", hy).await];
            let admitted: Vec<_> = results.iter().filter(|r| r.is_ok()).collect();
            assert_eq!(admitted.len(), 1, "exactly one accept is admitted: {results:?}");
            let refused = results.iter().find_map(|r| r.as_ref().err()).unwrap();
            assert_eq!(refused.status, Status::Conflict);
            assert!(refused.msg.contains("full"), "got {}", refused.msg);
            assert_eq!(
                members_of(&fx.pool, &party).await.len(),
                8,
                "the cap held under concurrency"
            );
            let kept = [
                invite_exists(&fx.pool, &invite_x).await,
                invite_exists(&fx.pool, &invite_y).await,
            ];
            assert_eq!(
                kept.iter().filter(|k| **k).count(),
                1,
                "only the loser's invite survives"
            );
            assert_eq!(fx.sink.total(), 8, "one state push per member, from the winner only");
        })
        .await;
}

/// Once-wrong branch: join stamped BELOW a concurrent leave (the nextval-ordering branch).
/// The leave has DELETEd the user's row and is parked at its leader-pick SELECT — BEFORE it
/// draws its revision — while the same user's `create` is parked on the PK behind that
/// uncommitted DELETE. A `create` that drew `nextval` before its INSERT would have drawn
/// first and finished below the leave; drawn after the INSERT, it waits out the leave and
/// stamps strictly above it. The client rule then ends on the new party in either arrival order.
#[tokio::test(flavor = "multi_thread")]
async fn leave_x_racing_create_stamps_the_create_above_the_leave() {
    let Some(pool) = test_pool().await else { return };
    let _db = DB_LOCK.lock().await;
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, user] = fx.users();
            let party_x = create_party(&fx, &leader).await;
            join(&fx, &leader, &user).await;
            fx.sink.clear();

            let gate = hold_parties_table(&fx.pool).await;
            let (rl, rc) = (fx.racer(2), fx.racer(2));
            let (svc_l, p) = (rl.svc.clone(), user.clone());
            let leave = tokio::spawn(async move { svc_l.leave(who(&p)).await });
            wait_blocked(&fx.pool, &rl.app).await;
            let (svc_c, p) = (rc.svc.clone(), user.clone());
            let create = tokio::spawn(async move { svc_c.create(who(&p)).await });
            wait_blocked(&fx.pool, &rc.app).await;
            gate.commit().await.unwrap();

            let left = finish("leave", leave).await.unwrap();
            let created = finish("create", create).await.unwrap();
            assert!(is_no_party(&left));
            assert!(
                created.revision > left.revision,
                "the join ({}) must be stamped above the concurrent leave ({})",
                created.revision,
                left.revision
            );
            assert_eq!(
                user_rev(&fx.pool, &user).await,
                Some(created.revision),
                "the join is the user's latest stamp"
            );
            assert_eq!(
                party_row(&fx.pool, &party_x).await.unwrap(),
                (left.revision, leader.clone())
            );

            let seen = fx.sink.states_to(&user);
            assert_eq!(seen.len(), 2);
            for order in [seen.clone(), seen.into_iter().rev().collect()] {
                assert_eq!(apply_client_rule(order).unwrap().party_id, created.party_id);
            }
        })
        .await;
}

/// Once-wrong branch: the same ordering for `accept` into Y while the user leaves X: the
/// accept's member INSERT parks behind the leave's uncommitted DELETE of the user's row,
/// so its revision is drawn after the leave's and lands strictly above it.
#[tokio::test(flavor = "multi_thread")]
async fn leave_x_racing_accept_into_y_stamps_the_join_above_the_leave() {
    let Some(pool) = test_pool().await else { return };
    let _db = DB_LOCK.lock().await;
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader_x, leader_y, user] = fx.users();
            let party_x = create_party(&fx, &leader_x).await;
            let party_y = create_party(&fx, &leader_y).await;
            join(&fx, &leader_x, &user).await;
            let invite = invite_id(&fx, &leader_y, &user).await;
            fx.sink.clear();

            let gate = hold_parties_table(&fx.pool).await;
            let (rl, ra) = (fx.racer(2), fx.racer(2));
            let (svc_l, p) = (rl.svc.clone(), user.clone());
            let leave = tokio::spawn(async move { svc_l.leave(who(&p)).await });
            wait_blocked(&fx.pool, &rl.app).await;
            let (svc_a, p) = (ra.svc.clone(), user.clone());
            let accept = tokio::spawn(async move { svc_a.accept(who(&p), invite).await });
            wait_blocked(&fx.pool, &ra.app).await;
            gate.commit().await.unwrap();

            let left = finish("leave", leave).await.unwrap();
            let joined = finish("accept", accept).await.unwrap();
            assert!(
                joined.revision > left.revision,
                "the join ({}) must be stamped above the concurrent leave ({})",
                joined.revision,
                left.revision
            );
            assert_eq!(joined.party_id, party_y);
            assert_eq!(members_of(&fx.pool, &party_x).await, vec![leader_x.clone()]);
            assert_eq!(user_rev(&fx.pool, &user).await, Some(joined.revision));
            let seen = fx.sink.states_to(&user);
            for order in [seen.clone(), seen.into_iter().rev().collect()] {
                assert_eq!(apply_client_rule(order).unwrap().party_id, party_y);
            }
        })
        .await;
}

/// Once-wrong branch: `leave`'s retry. A caller whose first read shows no party but who joins
/// before the second read must be REMOVED from the party just joined and answered the
/// "no party" view stamped with that removal's revision — never a party view, never a stale
/// no-party answer while still a member. The racer's pool has one connection and its second
/// checkout (the `user_view` read) is paused until the accept commits.
#[tokio::test(flavor = "multi_thread")]
async fn leave_in_no_party_racing_an_accept_retries_and_removes_the_user() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool).await.run(|fx| async move {
        let [leader, user] = fx.users();
        let party = create_party(&fx, &leader).await;
        let invite = invite_id(&fx, &leader, &user).await;

        let gate = Gate::new();
        let racer = fx.racer_with(1, Some(gate.clone()));
        let (svc, p) = (racer.svc.clone(), user.clone());
        let leave = tokio::spawn(async move { svc.leave(who(&p)).await });
        tokio::time::timeout(std::time::Duration::from_secs(30), gate.reached.notified())
            .await
            .expect("leave never reached its second read");
        let last: String = sqlx::query_scalar(
            "SELECT query FROM pg_stat_activity WHERE application_name = $1",
        )
        .bind(&racer.app)
        .fetch_one(&fx.pool)
        .await
        .unwrap();
        assert!(
            last.contains("SELECT party_id::text FROM party.members"),
            "the gate must have paused the checkout AFTER leave's no-party party_of read, but the racer's last statement was {last:?}"
        );

        let joined = fx.svc.accept(who(&user), invite).await.unwrap();
        assert_eq!(joined.party_id, party);
        gate.go.notify_one();

        let left = finish("leave", leave).await.unwrap();
        assert!(is_no_party(&left), "leave never answers a party view: {left:?}");
        assert!(left.revision > joined.revision, "the answer carries the removal's own revision");
        assert!(party_of(&fx.pool, &user).await.is_none(), "the user was removed from the party just joined");
        assert_eq!(members_of(&fx.pool, &party).await, vec![leader.clone()]);
        assert_eq!(party_row(&fx.pool, &party).await.unwrap(), (left.revision, leader.clone()));
        assert!(
            fx.sink.states_to(&user).iter().any(|s| is_no_party(s) && s.revision == left.revision),
            "the removal pushed the no-party view at its revision"
        );
        assert_eq!(apply_client_rule(fx.sink.states_to(&user)).unwrap().revision, left.revision);
    }).await;
}

/// Once-wrong branch: `begin_locked`'s re-read under the lock. `set_ready` reads its party
/// (X), parks on X's lock, and by the time it gets the lock the user has left X and joined
/// Y. It must notice, roll back and retry against Y; applying X's write would be an
/// `Internal` "membership vanished".
#[tokio::test(flavor = "multi_thread")]
async fn a_member_who_changes_party_while_waiting_for_the_lock_is_retried_against_the_new_party() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader_x, leader_y, user] = fx.users();
            let party_x = create_party(&fx, &leader_x).await;
            let party_y = create_party(&fx, &leader_y).await;
            join(&fx, &leader_x, &user).await;
            let invite_y = invite_id(&fx, &leader_y, &user).await;

            let mut tx = hold_party_lock(&fx, &party_x).await;
            let racer = fx.racer(2);
            let (svc, p) = (racer.svc.clone(), user.clone());
            let set_ready = tokio::spawn(async move { svc.set_ready(who(&p), READY.into()).await });
            wait_blocked(&fx.pool, &racer.app).await;

            fx.svc
                .store
                .remove_member_tx(&mut tx, &party_x, &user)
                .await
                .unwrap()
                .unwrap();
            accept_in(&fx, &mut tx, &party_y, &user, &invite_y).await;
            tx.commit().await.unwrap();

            let view = finish("set_ready", set_ready)
                .await
                .expect("the retry must apply to the new party");
            assert_eq!(view.party_id, party_y);
            assert_eq!(view.members.iter().find(|m| m.user_id == user).unwrap().ready, READY);
            assert_eq!(members_of(&fx.pool, &party_x).await, vec![leader_x.clone()]);
        })
        .await;
}

/// Once-wrong branch: `party.leave`'s 'moved' outcome. `leave` reads its party (X) and parks on
/// X's lock inside the function; by the time it gets the lock the user has left X and joined
/// Y. The function must answer 'moved' without touching X, and the retry must leave Y.
#[tokio::test(flavor = "multi_thread")]
async fn a_leave_whose_party_changes_before_the_lock_retries_against_the_new_party() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader_x, leader_y, user] = fx.users();
            let party_x = create_party(&fx, &leader_x).await;
            let party_y = create_party(&fx, &leader_y).await;
            join(&fx, &leader_x, &user).await;
            let invite_y = invite_id(&fx, &leader_y, &user).await;

            let mut tx = hold_party_lock(&fx, &party_x).await;
            let racer = fx.racer(2);
            let (svc, p) = (racer.svc.clone(), user.clone());
            let leave = tokio::spawn(async move { svc.leave(who(&p)).await });
            wait_blocked(&fx.pool, &racer.app).await;

            let moved = fx
                .svc
                .store
                .remove_member_tx(&mut tx, &party_x, &user)
                .await
                .unwrap()
                .unwrap();
            let joined = accept_in(&fx, &mut tx, &party_y, &user, &invite_y).await;
            tx.commit().await.unwrap();

            let left = finish("leave", leave)
                .await
                .expect("the retry must leave the new party");
            assert!(is_no_party(&left), "leave answers the no-party view: {left:?}");
            assert!(
                left.revision > joined,
                "the answer carries the second removal's revision"
            );
            assert!(party_of(&fx.pool, &user).await.is_none());
            assert_eq!(members_of(&fx.pool, &party_y).await, vec![leader_y.clone()]);
            assert_eq!(
                party_row(&fx.pool, &party_y).await.unwrap(),
                (left.revision, leader_y.clone())
            );
            assert_eq!(members_of(&fx.pool, &party_x).await, vec![leader_x.clone()]);
            assert_eq!(
                party_row(&fx.pool, &party_x).await.unwrap(),
                (moved.revision, leader_x.clone())
            );
            assert_eq!(user_rev(&fx.pool, &user).await, Some(left.revision));
        })
        .await;
}

/// Once-wrong branch: snapshot atomicity of the view statement, under load. While one member's
/// `set_ready` toggles continuously, concurrent readers load the party; every view must pair
/// its `revision` with the ready state THAT revision committed — a torn read (new revision,
/// old state) would map one revision to two states. Reader revisions are also monotone.
///
/// Probabilistic by nature: it can only observe a regression to a multi-statement view when a
/// writer happens to commit between the statements. The deterministic proof is the pair of
/// `a_view_blocked_on_*` tests below, which stage that commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_view_never_pairs_a_revision_with_another_revisions_ready_state() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, subject] = fx.users();
            create_party(&fx, &leader).await;
            let joined = join(&fx, &leader, &subject).await;
            let mut truth: HashMap<i64, String> = HashMap::new();
            truth.insert(joined.revision, NOT_READY.to_string());

            let writer = fx.racer(2);
            let readers = fx.racer(4);
            let done = std::sync::Arc::new(AtomicBool::new(false));
            let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(i64, String)>::new()));
            let mut handles = Vec::new();
            for _ in 0..4 {
                let (svc, done, observed) = (readers.svc.clone(), done.clone(), observed.clone());
                let (leader, subject) = (leader.clone(), subject.clone());
                handles.push(tokio::spawn(async move {
                    let mut last = 0;
                    while !done.load(Ordering::SeqCst) {
                        let view = svc.get(who(&leader)).await.unwrap();
                        assert!(view.revision >= last, "a reader's revision went backwards");
                        last = view.revision;
                        let ready = view
                            .members
                            .iter()
                            .find(|m| m.user_id == subject)
                            .unwrap()
                            .ready
                            .clone();
                        observed.lock().unwrap().push((view.revision, ready));
                    }
                }));
            }
            for i in 0..200 {
                let state = if i % 2 == 0 { READY } else { NOT_READY };
                let view = writer.svc.set_ready(who(&subject), state.into()).await.unwrap();
                let seen = &view.members.iter().find(|m| m.user_id == subject).unwrap().ready;
                assert_eq!(seen, state, "the writer reads its own committed state");
                truth.insert(view.revision, state.to_string());
            }
            done.store(true, Ordering::SeqCst);
            for h in handles {
                finish("snapshot reader", h).await;
            }
            let observed = observed.lock().unwrap();
            assert!(!observed.is_empty(), "the readers observed nothing");
            for (revision, ready) in observed.iter() {
                assert_eq!(
                    truth.get(revision),
                    Some(ready),
                    "revision {revision} was observed with ready={ready}, but it committed {:?}",
                    truth.get(revision)
                );
            }
        })
        .await;
}

/// Control for the stress above and for the leave/join ordering tests: the same racers
/// staged WITHOUT any held lock would interleave arbitrarily, so the staging helpers
/// themselves are proven to hold — a racer parked on a held party lock really is blocked
/// (Lock wait) and really proceeds only on release.
#[tokio::test(flavor = "multi_thread")]
async fn a_held_party_lock_parks_a_racer_until_it_is_released() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, member] = fx.users();
            let party = create_party(&fx, &leader).await;
            join(&fx, &leader, &member).await;
            let tx = hold_party_lock(&fx, &party).await;
            let racer = fx.racer(2);
            let (svc, p) = (racer.svc.clone(), member.clone());
            let ready = tokio::spawn(async move { svc.set_ready(who(&p), READY.into()).await });
            wait_blocked(&fx.pool, &racer.app).await;
            assert!(
                !ready.is_finished(),
                "set_ready must not finish while the party lock is held"
            );
            tx.rollback().await.unwrap();
            finish("set_ready", ready).await.unwrap();
        })
        .await;
}

/// Stages the commit between what would be two statements of a regressed multi-statement
/// view. A test-owned transaction takes `ACCESS EXCLUSIVE` on `party.{locked}`, applies the
/// production `set_ready_tx` + `stamp_tx` uncommitted, and a tagged reader runs the production
/// `user_view` statement, which parks on the table lock. After the commit the view must carry
/// the NEW revision with the NEW ready state. A view assembled from separate statements would
/// read whichever table is not locked pre-commit and the other post-commit, pairing the old
/// revision with the new state (locking `members`) or the new revision with the old state
/// (locking `parties`).
async fn view_blocked_on_locked_table_is_untorn(locked: &'static str) {
    let Some(pool) = test_pool().await else { return };
    let _db = DB_LOCK.lock().await;
    Fixture::new(&pool)
        .await
        .run(move |fx| async move {
            let [leader, subject] = fx.users();
            let party = create_party(&fx, &leader).await;
            let joined = join(&fx, &leader, &subject).await;
            let ready_of = |ids: &[String], readies: &[String]| {
                let i = ids.iter().position(|p| *p == subject).unwrap();
                readies[i].clone()
            };

            let mut tx = fx.pool.begin().await.unwrap();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "LOCK TABLE party.{locked} IN ACCESS EXCLUSIVE MODE"
            )))
            .execute(&mut *tx)
            .await
            .unwrap();
            fx.svc.store.lock_party_tx(&mut tx, &party).await.unwrap();
            assert!(fx
                .svc
                .store
                .set_ready_tx(&mut tx, &party, &subject, READY, 60)
                .await
                .unwrap());
            let staged = fx.svc.store.stamp_tx(&mut tx, &party, None).await.unwrap();
            assert!(staged > joined.revision);

            let reader = fx.racer(2);
            let svc = reader.svc.clone();
            let who_ = leader.clone();
            let read = tokio::spawn(async move { svc.store.user_view(&who_).await });
            wait_blocked(&fx.pool, &reader.app).await;
            assert!(!read.is_finished(), "the view must be parked on the {locked} lock");
            tx.commit().await.unwrap();

            let row = finish("view", read).await.unwrap();
            assert_eq!(
                row.revision, staged,
                "a view parked across the commit reads the committed revision"
            );
            assert_eq!(
                ready_of(&row.member_ids, &row.readies),
                READY,
                "and the ready state that revision committed, not the pre-commit one"
            );
        })
        .await;
}

/// Once-wrong branch: the view paired with `members` locked mid-write (a regressed view that
/// read the party row first would pair the old revision with the new ready state).
#[tokio::test(flavor = "multi_thread")]
async fn a_view_blocked_on_the_members_table_is_untorn() {
    view_blocked_on_locked_table_is_untorn("members").await;
}

/// Once-wrong branch: the same with `parties` locked (a regressed view that read the roster
/// first would pair the new revision with the old ready state).
#[tokio::test(flavor = "multi_thread")]
async fn a_view_blocked_on_the_parties_table_is_untorn() {
    view_blocked_on_locked_table_is_untorn("parties").await;
}

/// Stages the coalesce fallback of the renew-and-view statement: the member's row is deleted in
/// an uncommitted transaction, the heartbeat's UPDATE parks on it, and after the commit it still answers the lease.
#[tokio::test(flavor = "multi_thread")]
async fn heartbeat_parked_on_a_deleted_member_row_still_answers_a_lease() {
    let Some(pool) = test_pool().await else { return };
    Fixture::new(&pool)
        .await
        .run(|fx| async move {
            let [leader, member] = fx.users();
            create_party(&fx, &leader).await;
            join(&fx, &leader, &member).await;
            let mut tx = fx.pool.begin().await.unwrap();
            sqlx::query("DELETE FROM party.members WHERE user_id = $1::uuid")
                .bind(&member)
                .execute(&mut *tx)
                .await
                .unwrap();

            let racer = fx.racer(2);
            let (svc, p) = (racer.svc.clone(), member.clone());
            let beat = tokio::spawn(async move { svc.heartbeat(who(&p)).await });
            wait_blocked(&fx.pool, &racer.app).await;
            assert!(!beat.is_finished(), "the heartbeat must park on the deleted row");
            tx.commit().await.unwrap();

            let view = finish("heartbeat", beat).await.unwrap();
            assert!(
                !view.lease_until.is_empty(),
                "the lease falls back to the pre-renew row"
            );
        })
        .await;
}
