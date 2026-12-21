//! The delivery worker and the `ping` and `redeliver` ops against the local Postgres and a local
//! HTTPS receiver on an allowlisted loopback address. Each fixture's worker claims only its own
//! subscription's deliveries, so the tests run in parallel.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use opsapi::{Identity, Status};
use outbound::testing::{HttpsReceiver, Received, Reply};
use outbound::{Allowlist, Guard};
use sqlx::PgPool;
use webhooksapi::User;
use webhooksevents::DispatchRequested;

use crate::outbox::{self, LostAccess, Next};
use crate::projection;
use crate::send::{Outbound, MAX_IN_FLIGHT};
use crate::test_authz::FakeAuthz;
use crate::tests::{declaration, declare, kek, pem_file, pool, unique};
use crate::user::{WebhooksUser, URL_NOT_PUBLIC};
use crate::worker::{next_after_failure, Done, Liveness, Worker, RETRY_SCHEDULE};

struct Fixture {
    pool: PgPool,
    authz: Arc<FakeAuthz>,
    receiver: HttpsReceiver,
    outbound: Arc<Outbound>,
    worker: Worker,
    user: WebhooksUser,
    kind: String,
    repo: String,
    admin: String,
    sub: String,
    secret: String,
}

/// A kind declared by `lorehub` with `branch.pushed` read with `read`, a repository, its admin
/// and the admin's subscription to the receiver, created through the op.
async fn fixture() -> Option<Fixture> {
    let pool = pool().await?;
    let kind = unique("kind");
    declare(&pool, declaration("lorehub", &kind, 1, &[("branch.pushed", 1)])).await;
    let authz = Arc::new(FakeAuthz::default());
    let repo = unique("repo");
    let admin = unique("admin");
    authz.grant(&admin, &repo, &["read", "admin"]);
    let receiver = HttpsReceiver::start().await;
    // The receiver's CA reaches the client the way a boot hands it over: a PEM file named by
    // `WEBHOOKS_OUTBOUND_EXTRA_ROOTS`.
    let roots = crate::extra_roots(Some(pem_file(receiver.ca_pem()).into())).unwrap();
    let outbound = Arc::new(Outbound::new(Guard::new(Allowlist::parse("127.0.0.1").unwrap()), roots));
    let user = WebhooksUser::new(
        pool.clone(),
        Arc::new(OnceLock::from(kek())),
        authz.clone(),
        outbound.clone(),
    );
    let created = user
        .create(
            Identity::user(&admin),
            kind.clone(),
            repo.clone(),
            receiver.url("/in"),
            vec!["branch.pushed".to_string()],
            String::new(),
        )
        .await
        .unwrap();
    let sub = created.subscription.id;
    let worker = Worker {
        pool: pool.clone(),
        kek: kek(),
        authz: authz.clone(),
        outbound: outbound.clone(),
        only: Some(sub.clone()),
    };
    Some(Fixture {
        pool,
        authz,
        receiver,
        outbound,
        worker,
        user,
        kind,
        repo,
        admin,
        sub,
        secret: created.secret,
    })
}

impl Fixture {
    /// Dispatches one `branch.pushed` on the repository; answers its delivery id.
    async fn dispatch(&self) -> String {
        let event_id = unique("event");
        let d = DispatchRequested {
            source: "lorehub".to_string(),
            kind: self.kind.clone(),
            resource: self.repo.clone(),
            event_type: "branch.pushed".to_string(),
            event_version: 1,
            occurred_at: "2026-12-20T09:50:00Z".to_string(),
            data: serde_json::json!({"branch": "main", "note": "zażółć"}),
        };
        let mut tx = self.pool.begin().await.unwrap();
        assert_eq!(projection::dispatch(&mut tx, &event_id, &d).await.unwrap(), 1);
        tx.commit().await.unwrap();
        sqlx::query_scalar("SELECT id::text FROM webhooks.deliveries WHERE event_id = $1")
            .bind(&event_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Claims and delivers until nothing of the subscription is due.
    async fn run(&self) -> Vec<Done> {
        let mut done = Vec::new();
        let permit = self.outbound.permit().await;
        while let Some(c) = self.worker.claim().await.unwrap() {
            done.push(self.worker.deliver(&permit, &c).await.unwrap());
        }
        done
    }

    /// Makes every pending delivery of the subscription due now, as an expired wait or lease does.
    async fn make_due(&self) {
        sqlx::query("UPDATE webhooks.deliveries SET next_attempt_at = now() WHERE subscription_id = $1::uuid AND state = 'pending'")
            .bind(&self.sub)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    async fn hold_back(&self, delivery: &str) {
        sqlx::query("UPDATE webhooks.deliveries SET next_attempt_at = now() + interval '1 hour' WHERE id = $1::uuid")
            .bind(delivery)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// Leaves one send in the delivery's schedule.
    async fn exhaust(&self, delivery: &str) {
        sqlx::query("UPDATE webhooks.deliveries SET attempts = $2 WHERE id = $1::uuid")
            .bind(delivery)
            .bind(RETRY_SCHEDULE.len() as i32)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// State, attempts and whether it waits past now.
    async fn delivery(&self, id: &str) -> (String, i32, bool) {
        sqlx::query_as("SELECT state, attempts, next_attempt_at > now() FROM webhooks.deliveries WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn body(&self, id: &str) -> String {
        sqlx::query_scalar("SELECT body FROM webhooks.deliveries WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn generation(&self, id: &str) -> i32 {
        sqlx::query_scalar("SELECT generation FROM webhooks.deliveries WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// State, disable reason, failures in a row and revision.
    async fn subscription(&self) -> (String, Option<String>, i32, i64) {
        sqlx::query_as(
            "SELECT state, disabled_reason, consecutive_failures, revision FROM webhooks.subscriptions WHERE id = $1::uuid",
        )
        .bind(&self.sub)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// Status and error of each attempt, oldest first.
    async fn attempts(&self, delivery: &str) -> Vec<(Option<i32>, Option<String>)> {
        sqlx::query_as("SELECT status, error FROM webhooks.attempts WHERE delivery_id = $1::uuid ORDER BY number")
            .bind(delivery)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    async fn park_one(&self) {
        let d = self.dispatch().await;
        self.exhaust(&d).await;
        self.receiver.reply(Reply::status(500));
        assert_eq!(self.run().await, vec![Done::Sent(Next::Park)]);
    }
}

/// Checks the Standard Webhooks v1 signature with the secret `create` answered.
fn verify(secret: &str, r: &Received) {
    use ring::hmac;
    let b64 = base64::engine::general_purpose::STANDARD;
    let id = r.header("webhook-id").unwrap();
    let ts = r.header("webhook-timestamp").unwrap();
    let sig = r.header("webhook-signature").unwrap().strip_prefix("v1,").unwrap();
    let key = b64.decode(secret.strip_prefix("whsec_").unwrap()).unwrap();
    let mut signed = format!("{id}.{ts}.").into_bytes();
    signed.extend_from_slice(&r.body);
    hmac::verify(
        &hmac::Key::new(hmac::HMAC_SHA256, &key),
        &signed,
        &b64.decode(sig).unwrap(),
    )
    .expect("the signature verifies over id.timestamp.body");
}

#[tokio::test]
async fn a_delivery_is_signed_with_the_stored_secret_and_sends_the_stored_envelope() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    let got = f.receiver.received();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].method, "POST");
    assert_eq!(got[0].header("webhook-id"), Some(d.as_str()));
    assert_eq!(got[0].header("content-type"), Some("application/json"));
    assert_eq!(got[0].body, f.body(&d).await.into_bytes());
    verify(&f.secret, &got[0]);
    assert_eq!(f.delivery(&d).await.0, "delivered");
    assert_eq!(f.attempts(&d).await, vec![(Some(200), None)]);
}

/// The receiver's CA is trusted only through the extra roots: a client built without them refuses
/// the handshake, so the receiver reads no request, and the same delivery sent again through the
/// fixture's trusting client is delivered (the refusal was the root, not the receiver).
#[tokio::test]
async fn a_send_to_a_receiver_whose_root_is_not_trusted_is_refused_before_any_request() {
    let Some(f) = fixture().await else { return };
    let untrusting = Arc::new(Outbound::new(
        Guard::new(Allowlist::parse("127.0.0.1").unwrap()),
        Vec::new(),
    ));
    let worker = Worker {
        pool: f.pool.clone(),
        kek: kek(),
        authz: f.authz.clone(),
        outbound: untrusting.clone(),
        only: Some(f.sub.clone()),
    };
    let d = f.dispatch().await;
    {
        let permit = untrusting.permit().await;
        let claimed = worker.claim().await.unwrap().expect("the dispatched delivery is due");
        assert_eq!(
            worker.deliver(&permit, &claimed).await.unwrap(),
            Done::Sent(Next::Retry(RETRY_SCHEDULE[0]))
        );
    }
    let attempts = f.attempts(&d).await;
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].0, None, "no HTTP status without a handshake");
    assert!(attempts[0].1.is_some(), "the failed attempt names its error");
    assert!(f.receiver.received().is_empty());

    f.make_due().await;
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    assert_eq!(f.receiver.received().len(), 1);
}

#[tokio::test]
async fn a_500_then_a_200_retries_once_with_the_same_id_and_bytes() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    f.receiver.reply(Reply::status(500).body("down"));
    assert_eq!(f.run().await, vec![Done::Sent(Next::Retry(RETRY_SCHEDULE[0]))]);
    assert_eq!(f.delivery(&d).await, ("pending".to_string(), 1, true));
    assert!(f.run().await.is_empty(), "the retry waits");
    f.make_due().await;
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    let got = f.receiver.received();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].header("webhook-id"), got[1].header("webhook-id"));
    assert_eq!(got[0].body, got[1].body);
    assert_eq!(got[1].body, f.body(&d).await.into_bytes());
    verify(&f.secret, &got[1]);
    assert_eq!(f.attempts(&d).await, vec![(Some(500), None), (Some(200), None)]);
    assert_eq!(f.subscription().await.2, 0);
}

#[tokio::test]
async fn four_parked_in_a_row_disable_and_park_the_pending_while_a_delivered_one_resets() {
    let Some(f) = fixture().await else { return };
    for _ in 0..3 {
        f.park_one().await;
    }
    assert_eq!(f.subscription().await.2, 3);
    f.dispatch().await;
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    assert_eq!(f.subscription().await.2, 0, "a delivered one resets the count");
    for _ in 0..3 {
        f.park_one().await;
    }
    let (state, _, failures, revision) = f.subscription().await;
    assert_eq!((state.as_str(), failures), ("active", 3));
    let waiting = f.dispatch().await;
    f.hold_back(&waiting).await;
    f.park_one().await;
    let (state, reason, failures, after) = f.subscription().await;
    assert_eq!(
        (state.as_str(), reason.as_deref(), failures),
        ("disabled", Some("failing"), 4)
    );
    assert_eq!(after, revision + 1);
    assert_eq!(f.delivery(&waiting).await.0, "parked");
}

#[tokio::test]
async fn an_authz_outage_reschedules_without_counting() {
    let Some(f) = fixture().await else { return };
    f.authz.set_outage(true);
    let d = f.dispatch().await;
    assert_eq!(f.run().await, vec![Done::Rescheduled]);
    assert_eq!(f.delivery(&d).await, ("pending".to_string(), 0, true));
    assert!(f.receiver.received().is_empty());
    assert!(f.attempts(&d).await.is_empty());
    assert_eq!(f.subscription().await.2, 0);
}

#[tokio::test]
async fn a_410_disables_at_once_and_parks_the_pending() {
    let Some(f) = fixture().await else { return };
    let waiting = f.dispatch().await;
    f.hold_back(&waiting).await;
    let d = f.dispatch().await;
    f.receiver.reply(Reply::status(410));
    assert_eq!(f.run().await, vec![Done::Sent(Next::Gone)]);
    assert_eq!(f.delivery(&d).await.0, "parked");
    assert_eq!(f.delivery(&waiting).await.0, "parked");
    let (state, reason, failures, _) = f.subscription().await;
    assert_eq!(
        (state.as_str(), reason.as_deref(), failures),
        ("disabled", Some("gone"), 0)
    );
}

#[tokio::test]
async fn a_302_is_a_failure_and_is_not_followed() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    f.receiver
        .reply(Reply::status(302).header("location", &f.receiver.url("/elsewhere")));
    assert_eq!(f.run().await, vec![Done::Sent(Next::Retry(RETRY_SCHEDULE[0]))]);
    let got = f.receiver.received();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].path, "/in");
    assert_eq!(f.attempts(&d).await, vec![(Some(302), None)]);
}

#[tokio::test]
async fn a_creator_who_lost_read_parks_the_delivery_and_disables() {
    let Some(f) = fixture().await else { return };
    f.authz.grant(&f.admin, &f.repo, &["admin"]);
    let d = f.dispatch().await;
    assert_eq!(f.run().await, vec![Done::CreatorLostAccess]);
    assert_eq!(f.delivery(&d).await.0, "parked");
    assert!(f.receiver.received().is_empty());
    let (state, reason, _, _) = f.subscription().await;
    assert_eq!(
        (state.as_str(), reason.as_deref()),
        ("disabled", Some("creator_lost_access"))
    );
}

#[tokio::test]
async fn a_creator_change_after_the_check_keeps_the_subscription_and_the_delivery() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    let c = f.worker.claim().await.unwrap().unwrap();
    // A manager re-enabled the subscription or changed its types after the worker checked the admin.
    sqlx::query("UPDATE webhooks.subscriptions SET creator_id = $2 WHERE id = $1::uuid")
        .bind(&f.sub)
        .bind(unique("manager"))
        .execute(&f.pool)
        .await
        .unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    assert_eq!(
        outbox::lose_access(&mut tx, &c, &f.admin).await.unwrap(),
        LostAccess::Changed
    );
    tx.commit().await.unwrap();
    let (state, reason, _, _) = f.subscription().await;
    assert_eq!((state.as_str(), reason), ("active", None));
    assert_eq!(f.delivery(&d).await.0, "pending");
    assert_eq!(f.generation(&d).await, c.generation, "the lease still holds");
}

#[tokio::test]
async fn a_creator_change_while_authz_answers_reschedules_the_delivery_soon() {
    let Some(f) = fixture().await else { return };
    f.authz.grant(&f.admin, &f.repo, &["admin"]);
    let d = f.dispatch().await;
    let before = f.generation(&d).await;
    // A manager re-enables the subscription or changes its types while the worker asks about the admin.
    let (pool, sub, manager) = (f.pool.clone(), f.sub.clone(), unique("manager"));
    f.authz.before_next_answer(async move {
        sqlx::query("UPDATE webhooks.subscriptions SET creator_id = $2 WHERE id = $1::uuid")
            .bind(&sub)
            .bind(&manager)
            .execute(&pool)
            .await
            .unwrap();
    });
    assert_eq!(f.run().await, vec![Done::Rescheduled]);
    let (state, attempts, waits) = f.delivery(&d).await;
    assert_eq!((state.as_str(), attempts, waits), ("pending", 0, true));
    let soon: bool = sqlx::query_scalar(
        "SELECT next_attempt_at <= now() + interval '31 seconds' FROM webhooks.deliveries WHERE id = $1::uuid",
    )
    .bind(&d)
    .fetch_one(&f.pool)
    .await
    .unwrap();
    assert!(soon, "due again after the unchecked retry, not after the lease");
    assert_eq!(f.generation(&d).await, before + 2, "the claim and the reschedule");
    assert!(f.receiver.received().is_empty());
    let (state, reason, _, _) = f.subscription().await;
    assert_eq!((state.as_str(), reason), ("active", None));
}

#[tokio::test]
async fn a_lane_claims_nothing_while_every_permit_is_held() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    let before = f.generation(&d).await;
    let held = futures::future::join_all((0..MAX_IN_FLIGHT).map(|_| f.outbound.permit())).await;
    let (_stop_tx, stop) = tokio::sync::watch::channel(false);
    assert!(
        tokio::time::timeout(Duration::from_secs(2), f.worker.pass(&stop))
            .await
            .is_err(),
        "the pass waits for a permit"
    );
    assert_eq!(f.generation(&d).await, before, "no lease was taken while waiting");
    drop(held);
    f.worker.pass(&stop).await.unwrap();
    assert_eq!(f.delivery(&d).await.0, "delivered");
}

#[tokio::test]
async fn redeliver_queues_again_under_the_same_id_with_the_stored_bytes() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    let me = Identity::user(&f.admin);
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    f.user.redeliver(me.clone(), d.clone()).await.unwrap();
    assert_eq!(f.delivery(&d).await, ("pending".to_string(), 0, false));
    let again = f.user.redeliver(me.clone(), d.clone()).await.unwrap_err();
    assert_eq!(again.status, Status::Conflict, "a pending delivery is not queued again");
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    let got = f.receiver.received();
    assert_eq!(got.len(), 2);
    assert_eq!(got[1].header("webhook-id"), Some(d.as_str()));
    assert_eq!(got[0].body, got[1].body);
    assert_eq!(f.attempts(&d).await.len(), 2);

    sqlx::query(
        "UPDATE webhooks.subscriptions SET state = 'disabled', disabled_reason = 'manager' WHERE id = $1::uuid",
    )
    .bind(&f.sub)
    .execute(&f.pool)
    .await
    .unwrap();
    let disabled = f.user.redeliver(me, d).await.unwrap_err();
    assert_eq!(
        disabled.status,
        Status::Conflict,
        "a disabled subscription's delivery is not queued again"
    );
}

#[tokio::test]
async fn a_crash_after_the_send_sends_again_under_the_same_id() {
    let Some(f) = fixture().await else { return };
    let d = f.dispatch().await;
    let lost = f.worker.claim().await.unwrap().unwrap();
    let permit = f.outbound.permit().await;
    let sent = f
        .outbound
        .send(&permit, &f.receiver.url("/in"), &f.secret, &lost.id, &lost.body)
        .await;
    drop(permit);
    assert!(sent.succeeded());
    f.make_due().await;
    assert_eq!(f.run().await, vec![Done::Sent(Next::Delivered)]);
    let got = f.receiver.received();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].header("webhook-id"), Some(d.as_str()));
    assert_eq!(got[1].header("webhook-id"), Some(d.as_str()));
    let mut tx = f.pool.begin().await.unwrap();
    assert!(
        !outbox::record(&mut tx, &lost, &sent, &Next::Delivered).await.unwrap(),
        "the expired lease's write matches nothing"
    );
    tx.commit().await.unwrap();
    assert_eq!(f.attempts(&d).await.len(), 1);
}

#[tokio::test]
async fn the_prune_deletes_only_rows_past_the_retention() {
    let Some(f) = fixture().await else { return };
    let old = f.dispatch().await;
    let kept = f.dispatch().await;
    let fresh = f.dispatch().await;
    assert_eq!(f.run().await.len(), 3);
    sqlx::query("UPDATE webhooks.deliveries SET updated_at = now() - interval '15 days' WHERE id = $1::uuid")
        .bind(&old)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE webhooks.attempts SET attempted_at = now() - interval '15 days' WHERE delivery_id = $1::uuid")
        .bind(&kept)
        .execute(&f.pool)
        .await
        .unwrap();
    sqlx::query("UPDATE webhooks.deliveries SET updated_at = now() - interval '13 days' WHERE id = $1::uuid")
        .bind(&fresh)
        .execute(&f.pool)
        .await
        .unwrap();
    let mut tx = f.pool.begin().await.unwrap();
    outbox::prune(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    let left: Vec<String> = sqlx::query_scalar(
        "SELECT id::text FROM webhooks.deliveries WHERE subscription_id = $1::uuid ORDER BY created_at",
    )
    .bind(&f.sub)
    .fetch_all(&f.pool)
    .await
    .unwrap();
    assert!(!left.contains(&old));
    assert!(left.contains(&kept) && left.contains(&fresh));
    assert!(f.attempts(&kept).await.is_empty());
    assert_eq!(f.attempts(&fresh).await.len(), 1);
}

#[tokio::test]
async fn a_ping_answering_410_changes_nothing() {
    let Some(f) = fixture().await else { return };
    let before = f.subscription().await;
    f.receiver.reply(Reply::status(410).body("gone"));
    let attempt = f.user.ping(Identity::user(&f.admin), f.sub.clone()).await.unwrap();
    assert_eq!(
        (attempt.number, attempt.status, attempt.response_body.as_str()),
        (1, Some(410), "gone")
    );
    assert_eq!(f.subscription().await, before);
    let deliveries: i64 =
        sqlx::query_scalar("SELECT count(*) FROM webhooks.deliveries WHERE subscription_id = $1::uuid")
            .bind(&f.sub)
            .fetch_one(&f.pool)
            .await
            .unwrap();
    assert_eq!(deliveries, 0);
    let got = f.receiver.received();
    assert_eq!(got.len(), 1);
    verify(&f.secret, &got[0]);
    let envelope: serde_json::Value = serde_json::from_slice(&got[0].body).unwrap();
    assert_eq!(envelope["type"], webhooksapi::PING_EVENT_TYPE);
    assert_eq!(envelope["data"], serde_json::json!({}));
    assert_eq!(envelope["resource"]["id"], f.repo.as_str());
}

#[tokio::test]
async fn the_url_is_validated_again_at_send() {
    let Some(f) = fixture().await else { return };
    sqlx::query("UPDATE webhooks.subscriptions SET url = 'https://10.0.0.1/in' WHERE id = $1::uuid")
        .bind(&f.sub)
        .execute(&f.pool)
        .await
        .unwrap();
    let d = f.dispatch().await;
    assert_eq!(f.run().await, vec![Done::Sent(Next::Retry(RETRY_SCHEDULE[0]))]);
    assert_eq!(f.attempts(&d).await, vec![(None, Some(URL_NOT_PUBLIC.to_string()))]);
    assert!(f.receiver.received().is_empty());
}

#[test]
fn retry_after_lengthens_a_wait_up_to_the_next_entry_and_the_schedule_parks_after_its_last() {
    let secs = Duration::from_secs;
    assert_eq!(next_after_failure(1, None), Some(secs(5)));
    assert_eq!(
        next_after_failure(2, Some(secs(1))),
        Some(secs(5 * 60)),
        "a shorter one keeps the wait"
    );
    assert_eq!(
        next_after_failure(1, Some(secs(20))),
        Some(secs(20)),
        "a longer one lengthens it"
    );
    assert_eq!(
        next_after_failure(1, Some(secs(86_400))),
        Some(secs(5 * 60)),
        "a huge one stops at the next entry"
    );
    assert_eq!(
        next_after_failure(6, Some(secs(86_400))),
        Some(secs(10 * 3600)),
        "a next entry shorter than the wait never shortens it"
    );
    assert_eq!(next_after_failure(7, None), Some(secs(6 * 3600)));
    assert_eq!(
        next_after_failure(7, Some(secs(86_400))),
        Some(secs(6 * 3600)),
        "the last entry does not lengthen"
    );
    assert_eq!(next_after_failure(8, None), None);
    assert_eq!(next_after_failure(8, Some(secs(20))), None);
}

#[test]
fn readiness_is_green_until_the_loop_dies() {
    let liveness = Liveness::default();
    assert!(liveness.check().is_ok());
    liveness.mark_dead_for_test();
    assert!(liveness.check().is_err());
}
