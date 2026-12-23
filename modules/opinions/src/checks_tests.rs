use opsapi::{Identity, Status};
use testdb::test_pool;

use super::{record_refund, RefundCheck, ReviewCheck, BATCH};
use crate::test_support::{draft, kit, kit_over, Kit};
use crate::tests::{forget, uuid};

impl Kit {
    async fn order_of(&self, user: &str) -> String {
        let order = uuid(&self.pool).await;
        self.store.owners.lock().unwrap().insert(order.clone(), user.into());
        order
    }

    /// What both refund events do.
    async fn refund_event(&self, order: &str) {
        let mut tx = self.pool.begin().await.unwrap();
        record_refund(&mut tx, order).await.unwrap();
        tx.commit().await.unwrap();
    }

    async fn work_off(&self, order: &str) {
        self.svc
            .drain_refund_checks(BATCH, Some(&[order.to_owned()]))
            .await
            .unwrap();
    }

    async fn ask_store(&self, user: &str) {
        let reviews = [self.review_id(user).await];
        self.svc.drain_review_checks(BATCH, Some(&reviews)).await.unwrap();
    }

    async fn claim_review(&self, user: &str) -> Option<ReviewCheck> {
        let reviews = [self.review_id(user).await];
        self.svc.claim_review_check(Some(&reviews)).await.unwrap()
    }

    async fn claim_order(&self, order: &str) -> Option<RefundCheck> {
        self.svc.claim_refund_check(Some(&[order.to_owned()])).await.unwrap()
    }

    fn give_back(&self, user: &str, product: &str) {
        self.store
            .received
            .lock()
            .unwrap()
            .retain(|(u, p)| (u.as_str(), p.as_str()) != (user, product));
    }

    async fn verified(&self, user: &str, product: &str) -> bool {
        self.mine(user, product).await.unwrap().verified
    }

    async fn count(&self, sql: &'static str, id: &str) -> i64 {
        sqlx::query_scalar(sql).bind(id).fetch_one(&self.pool).await.unwrap()
    }

    async fn order_checks(&self, order: &str) -> i64 {
        self.count("SELECT count(*) FROM opinions.refund_checks WHERE order_id = $1", order)
            .await
    }

    async fn review_checks(&self, user: &str) -> i64 {
        self.count(
            "SELECT count(*) FROM opinions.review_checks c JOIN opinions.reviews r ON r.id = c.review_id \
              WHERE r.user_id = $1",
            user,
        )
        .await
    }
}

/// Store has said yes, the refund is made and its event worked off without a review to mark, and only
/// then the review is saved.
#[tokio::test(flavor = "multi_thread")]
async fn a_refund_worked_off_between_the_answer_of_store_and_the_save_still_takes_the_mark() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let order = k.order_of(&user).await;
    let (answered, release) = k.store.hold_next();
    let (author, who, id) = (k.author.clone(), Identity::user(user.clone()), product.clone());
    let save = tokio::spawn(async move { author.save_review(who, id, draft(5)).await });
    answered.await.unwrap();

    k.give_back(&user, &product);
    k.refund_event(&order).await;
    k.work_off(&order).await;
    assert_eq!(k.order_checks(&order).await, 0, "no review was there to mark");
    assert!(!k.has_review(&user).await);

    release.send(()).unwrap();
    save.await.unwrap().unwrap();
    assert!(k.verified(&user, &product).await);
    k.ask_store(&user).await;
    assert!(!k.verified(&user, &product).await);
    assert_eq!(k.review_checks(&user).await, 0);
    let mine = k.mine(&user, &product).await.unwrap();
    assert_eq!(mine.sent.unwrap().content.stars, 5, "the review itself stays");
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mark_goes_with_a_refund_made_and_comes_back_when_it_failed() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let (order, other_order) = (k.order_of(&user).await, k.order_of(&user).await);
    let kept = uuid(&pool).await;
    k.store.received.lock().unwrap().push((user.clone(), kept.clone()));
    for id in [&product, &kept] {
        k.save(&user, id, draft(4)).await.unwrap();
    }
    let reviews: Vec<String> = sqlx::query_scalar("SELECT id FROM opinions.reviews WHERE user_id = $1")
        .bind(&user)
        .fetch_all(&pool)
        .await
        .unwrap();
    let asked = async |order: &str| {
        k.refund_event(order).await;
        k.work_off(order).await;
        assert_eq!(k.review_checks(&user).await, 2);
        k.svc.drain_review_checks(BATCH, Some(&reviews)).await.unwrap();
        assert_eq!((k.order_checks(order).await, k.review_checks(&user).await), (0, 0));
        [k.verified(&user, &product).await, k.verified(&user, &kept).await]
    };
    k.give_back(&user, &product);
    assert_eq!(asked(&order).await, [false, true], "made");
    k.store.received.lock().unwrap().push((user.clone(), product.clone()));
    assert_eq!(asked(&order).await, [true, true], "failed after it was made");
    k.give_back(&user, &product);
    assert_eq!(asked(&other_order).await, [false, true], "another order of the user");
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_events_of_one_order_at_once_are_one_check_that_an_older_answer_does_not_close() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let order = k.order_of(&user).await;
    k.save(&user, &product, draft(4)).await.unwrap();
    k.ask_store(&user).await;

    let mut first = pool.begin().await.unwrap();
    record_refund(&mut first, &order).await.unwrap();
    let (other, id) = (pool.clone(), order.clone());
    let second = tokio::spawn(async move {
        let mut tx = other.begin().await.unwrap();
        record_refund(&mut tx, &id).await.unwrap();
        tx.commit().await.unwrap();
    });
    k.wait_blocked_by(&mut first).await;
    first.commit().await.unwrap();
    second.await.unwrap();
    assert_eq!(k.order_checks(&order).await, 1);

    let older = k.claim_order(&order).await.unwrap();
    k.refund_event(&order).await;
    k.svc.run_refund_check(&older).await.unwrap();
    assert_eq!(
        k.order_checks(&order).await,
        1,
        "the event after the claim has its own run"
    );
    assert_eq!(k.review_checks(&user).await, 0);
    k.work_off(&order).await;
    assert_eq!((k.order_checks(&order).await, k.review_checks(&user).await), (0, 1));
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_read_before_a_newer_refund_is_not_written() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let order = k.order_of(&user).await;
    k.save(&user, &product, draft(4)).await.unwrap();
    let older = k.claim_review(&user).await.unwrap();
    let (answered, release) = k.store.hold_next();
    let svc = k.svc.clone();
    let slow = tokio::spawn(async move { svc.run_review_check(&older).await });
    answered.await.unwrap();

    k.give_back(&user, &product);
    k.refund_event(&order).await;
    k.work_off(&order).await;
    k.ask_store(&user).await;
    assert!(!k.verified(&user, &product).await);
    release.send(()).unwrap();
    slow.await.unwrap().unwrap();
    assert!(!k.verified(&user, &product).await, "the older yes came last");
    forget(&pool, &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_check_left_in_the_middle_by_a_restart_is_taken_over_after_its_lease() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let order = k.order_of(&user).await;
    k.save(&user, &product, draft(4)).await.unwrap();
    k.ask_store(&user).await;
    k.give_back(&user, &product);
    k.refund_event(&order).await;
    k.claim_order(&order).await.unwrap();

    let next = kit_over(&pool, k.store.clone()).await;
    next.work_off(&order).await;
    assert_eq!(next.order_checks(&order).await, 1, "the lease holds");
    let expire_order = "UPDATE opinions.refund_checks SET next_attempt_at = now() WHERE order_id = $1";
    next.execute(expire_order, &order).await;
    next.work_off(&order).await;
    assert_eq!(
        (next.order_checks(&order).await, next.review_checks(&user).await),
        (0, 1)
    );

    next.claim_review(&user).await.unwrap();
    let last = kit_over(&pool, k.store.clone()).await;
    last.ask_store(&user).await;
    assert!(last.verified(&user, &product).await, "the lease holds");
    let expire_review = "UPDATE opinions.review_checks SET next_attempt_at = now() WHERE review_id = $1";
    last.execute(expire_review, &last.review_id(&user).await).await;
    last.ask_store(&user).await;
    assert!(!last.verified(&user, &product).await);
    assert_eq!(last.review_checks(&user).await, 0);
    forget(&pool, &user).await;
}

/// The wait of a check in whole seconds, its attempts and its last error.
async fn waiting(k: &Kit, sql: &'static str, id: &str) -> (i64, i32, Option<String>) {
    sqlx::query_as(sql).bind(id).fetch_one(&k.pool).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_store_away_or_too_old_delays_only_the_check_it_fails_and_is_no_answer() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (user, product) = k.buyer().await;
    let (order, other_order) = (k.order_of(&user).await, uuid(&pool).await);
    k.save(&user, &product, draft(4)).await.unwrap();
    k.ask_store(&user).await;
    let (ann, anns_product) = k.buyer().await;
    k.save(&ann, &anns_product, draft(4)).await.unwrap();
    k.give_back(&ann, &anns_product);
    let anns_order = k.order_of(&ann).await;

    const ORDER: &str = "SELECT ceil(extract(epoch FROM next_attempt_at - now()))::bigint, attempts, last_error \
                           FROM opinions.refund_checks WHERE order_id = $1";
    const REVIEW: &str = "SELECT ceil(extract(epoch FROM next_attempt_at - now()))::bigint, attempts, last_error \
                            FROM opinions.review_checks WHERE review_id = $1";
    k.give_back(&user, &product);
    k.refund_event(&order).await;
    k.refund_event(&anns_order).await;
    let both = [order.clone(), anns_order.clone()];
    let mut waits = Vec::new();
    for status in [Status::NotFound, Status::Unavailable, Status::Internal] {
        k.store.broken.lock().unwrap().insert(order.clone(), status);
        k.svc.drain_refund_checks(BATCH, Some(&both)).await.unwrap();
        let (wait, attempts, error) = waiting(&k, ORDER, &order).await;
        assert_eq!(error.as_deref(), Some("scripted answer"), "{status:?}");
        waits.push((wait, attempts));
        let due = "UPDATE opinions.refund_checks SET next_attempt_at = now() WHERE order_id = $1";
        k.execute(due, &order).await;
    }
    let near =
        |(wait, attempts): (i64, i32), want: (i64, i32)| (want.0 - 3..=want.0).contains(&wait) && attempts == want.1;
    assert!(
        near(waits[0], (5, 1)) && near(waits[1], (10, 2)) && near(waits[2], (20, 3)),
        "{waits:?}"
    );
    assert_eq!(k.order_checks(&anns_order).await, 0, "the other order did not wait");
    k.refund_event(&order).await;
    assert_eq!(waiting(&k, ORDER, &order).await.1, 0, "a new event asks at once");
    k.store.broken.lock().unwrap().remove(&order);
    k.work_off(&order).await;

    let (mine, anns) = (k.review_id(&user).await, k.review_id(&ann).await);
    k.store.broken.lock().unwrap().insert(product.clone(), Status::NotFound);
    k.svc
        .drain_review_checks(BATCH, Some(&[mine.clone(), anns]))
        .await
        .unwrap();
    assert!(!k.verified(&ann, &anns_product).await, "the other review did not wait");
    let (wait, attempts, error) = waiting(&k, REVIEW, &mine).await;
    assert!(near((wait, attempts), (5, 1)), "{wait} {attempts}");
    assert_eq!(error.as_deref(), Some("scripted answer"));
    assert!(k.verified(&user, &product).await, "an error is no answer");
    k.execute(
        "UPDATE opinions.review_checks SET attempts = 40, next_attempt_at = now() WHERE review_id = $1",
        &mine,
    )
    .await;
    k.ask_store(&user).await;
    let (wait, attempts, _) = waiting(&k, REVIEW, &mine).await;
    assert!(near((wait, attempts), (900, 41)), "{wait} {attempts}");

    k.store.broken.lock().unwrap().clear();
    k.execute(
        "UPDATE opinions.review_checks SET next_attempt_at = now() WHERE review_id = $1",
        &mine,
    )
    .await;
    k.ask_store(&user).await;
    assert!(!k.verified(&user, &product).await);
    k.refund_event(&other_order).await;
    k.work_off(&other_order).await;
    assert_eq!(k.order_checks(&other_order).await, 0, "store has no such order");
    for who in [user, ann] {
        forget(&pool, &who).await;
    }
}
