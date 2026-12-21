//! `[WH1]`-`[WH6]` (tag `m` in the monolith): outbound webhooks (outbound-webhooks step 9).
//!
//! The at-risk path is lorehub-svc and review-svc emitting while webhooks-svc delivers. Every op
//! goes through gateway-svc's front door Remote to webhooks-svc, which asks authz-svc for the
//! caller's actions on the repository. Both producers declare their source on the durable plane
//! from `start` (`webhooks.source_declared`) and emit `webhooks.dispatch_requested` in the
//! transaction of their own fact; webhooks-svc projects the declarations, fans each dispatch out to
//! one delivery per matching subscription, and its worker asks authz-svc whether the creator still
//! reads the repository before it dials the subscription's URL through `core/outbound`'s guard.
//! The proof fleet allowlists `127.0.0.1` (`processctl::PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST`), so
//! the loopback receivers here pass the guard. The monolith runs the same pass in-process.
//!
//! - [WH1] `webhooks.sources` for kind `lorehub` answers lorehub's five types and review's seven,
//!   each v1 with `read`: both declarations crossed the plane into webhooks-svc's catalog.
//! - [WH2] the repository's admin A subscribes receiver R1 to `branch.pushed` and
//!   `merge_request.opened` -> 201, a `whsec_` secret, active, A its creator; B, who only reads
//!   (`viewer`), -> 403 and N, who holds nothing, -> 404, and neither left a row.
//! - [WH3] the fake's main moves T0 -> T1 -> one `lorehub.branch_pushed` and one lorehub
//!   `webhooks.dispatch_requested` (`branch.pushed`), one delivery for A's subscription whose stored
//!   envelope is `{type branch.pushed, version 1, resource {lorehub, repo}, data {head T1, branch main}}`,
//!   attempted at least once, and R1 accepted a connection that opened with a TLS handshake record.
//! - [WH4] A opens a merge request feature -> main -> 201, one review `webhooks.dispatch_requested`
//!   (`merge_request.opened`), one delivery for A's subscription whose envelope names the merge
//!   request (id, number, title), attempted at least once, and R1 accepted another connection.
//! - [WH5] A's `deliveries` through the front door lists exactly those two deliveries, each with its
//!   attempts; A's `delivery` of the push answers the stored envelope as its request body and as
//!   many attempts as its summary counts; B's `deliveries` -> 403.
//! - [WH6] admin C subscribed receiver R2 to `branch.pushed`, then lost every grant on the
//!   repository before WH3's push. The push still fans out a delivery for C's subscription (so the
//!   fan-out, which asks no authz, is not what holds it back), the worker parks it with no attempt
//!   and disables the subscription with `creator_lost_access`, and R2, which only C's subscription
//!   names, accepted no connection. A's subscription to the same push stays active (WH3 is the
//!   control: the push was dispatched and the worker was sending).
//! - [WH0] / [WH0m] report a fault no check records: a refused fixture write or a failed read.
//!
//! Not proven here (outbound-webhooks step 9 Leftovers): the signed POST reaching a receiver and
//! its signature verifying, and a 410 disabling the subscription. webhooks-svc's client trusts only
//! the compiled-in webpki roots and no launcher can hand it a test CA, so no loopback receiver can
//! finish a TLS handshake with it; R1 sees the handshake begin and the attempt is recorded as
//! failed. Both are covered in-process by `modules/webhooks/src/worker_tests.rs` with a trusted
//! test CA.
//!
//! The pass deletes its subscriptions (deliveries and attempts by cascade), merge requests, merge
//! checks, grants and repository (nothing is emitted) and forgets it in the fake, whether or not it
//! completed; a repository an earlier, crashed run left behind is deleted first, by its name prefix.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::AsyncReadExt as _;
use webhooksapi::{DELIVERY_PARKED, DISABLED_CREATOR_LOST_ACCESS, SECRET_PREFIX, STATE_ACTIVE, STATE_DISABLED};

use crate::lorehub_bridge_checks::{hex, id, poll_events, wire_branch, FakeLore, Repo};
use crate::review_checks::{revision, NONE};
use crate::{friends_call, friends_user, pass_nonce, Ctx, FriendUser, Proof};

/// The authz kind of a Lore repository, the only kind with webhook sources in v1.
const KIND: &str = "lorehub";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-webhooks-";
/// How long a database read waits for the plane or the worker to reach a state.
const WAIT: Duration = Duration::from_secs(60);
/// The first byte of a TLS record carrying a handshake message (the ClientHello).
const TLS_HANDSHAKE: u8 = 0x16;

const LOREHUB_TYPES: [&str; 5] = [
    "branch.created",
    "branch.deleted",
    "branch.pushed",
    "lock.changed",
    "repository.changed",
];
const REVIEW_TYPES: [&str; 7] = [
    "merge_request.closed",
    "merge_request.commented",
    "merge_request.merged",
    "merge_request.opened",
    "merge_request.reopened",
    "merge_request.reviewed",
    "merge_request.updated",
];

/// A loopback TCP listener standing for a webhook endpoint: it records the first byte of every
/// connection it accepts and closes it. Dropping it stops the listener.
struct Receiver {
    addr: SocketAddr,
    first_bytes: Arc<Mutex<Vec<Option<u8>>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Receiver {
    async fn start() -> Result<Receiver> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("bind a loopback webhook receiver")?;
        let addr = listener.local_addr().context("the receiver's address")?;
        let first_bytes = Arc::new(Mutex::new(Vec::new()));
        let seen = first_bytes.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let seen = seen.clone();
                tokio::spawn(async move {
                    let mut byte = [0u8; 1];
                    let first = match tokio::time::timeout(Duration::from_secs(5), stream.read(&mut byte)).await {
                        Ok(Ok(1)) => Some(byte[0]),
                        _ => None,
                    };
                    seen.lock().unwrap().push(first);
                });
            }
        });
        Ok(Receiver {
            addr,
            first_bytes,
            task,
        })
    }

    fn url(&self) -> String {
        format!("https://{}/hook", self.addr)
    }

    fn seen(&self) -> Vec<Option<u8>> {
        self.first_bytes.lock().unwrap().clone()
    }
}

/// `[WH1{tag}]`-`[WH6{tag}]` through `front`, the fake answering lorehub's reads. A fault is ONE
/// named failing check, `[WH0{tag}]`.
pub(super) async fn assertions(ctx: &Ctx, pool: &PgPool, p: &mut Proof, fake: &FakeLore, front: &str, tag: &str) {
    let nonce = pass_nonce(tag);
    let repository = id(&format!("wh-repo-{nonce}"));
    let outcome = checks(ctx, pool, p, fake, front, &nonce, &repository, tag).await;
    fake.forget(&repository);
    if let Err(e) = outcome.and(cleanup(pool, &repository).await) {
        p.check(
            &format!("[WH0{tag}] the webhooks pass ran to completion"),
            false,
            format!("{e:#}"),
        );
    }
}

/// Deletes the repository's subscriptions (their deliveries and attempts by cascade), review rows
/// and lorehub grants, then the repository; nothing is emitted.
async fn cleanup(pool: &PgPool, repository: &[u8]) -> Result<()> {
    let repo = hex(repository);
    for sql in [
        "DELETE FROM webhooks.subscriptions WHERE kind = 'lorehub' AND resource = $1",
        "DELETE FROM review.merge_requests WHERE repository = $1",
        "DELETE FROM review.merge_checks WHERE repository = $1",
        "DELETE FROM authz.grants WHERE kind = 'lorehub' AND resource = $1",
    ] {
        sqlx::query(sql)
            .bind(&repo)
            .execute(pool)
            .await
            .with_context(|| format!("clean up: {sql}"))?;
    }
    sqlx::query("DELETE FROM lorehub.repositories WHERE id = $1")
        .bind(repository)
        .execute(pool)
        .await
        .context("delete the pass's repository")?;
    Ok(())
}

async fn grant(pool: &PgPool, repo: &str, user: &FriendUser, role: &str) -> Result<()> {
    sqlx::query(
        "INSERT INTO authz.grants (kind, resource, principal_kind, principal_id, role) \
         VALUES ($1, $2, 'user', $3::uuid::text, $4)",
    )
    .bind(KIND)
    .bind(repo)
    .bind(&user.user_id)
    .bind(role)
    .execute(pool)
    .await
    .with_context(|| format!("grant a user lorehub's {role} role on the repository"))?;
    Ok(())
}

fn text<'a>(v: &'a Value, pointer: &str) -> &'a str {
    v.pointer(pointer).and_then(Value::as_str).unwrap_or_default()
}

/// `(event_id, payload)` of every `webhooks.dispatch_requested` naming the repository and `event_type`.
async fn dispatches(pool: &PgPool, repo: &str, event_type: &str) -> Result<Vec<(String, Value)>> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT event_id, payload::text FROM asyncevents.events WHERE topic = 'webhooks.dispatch_requested' \
         AND payload->>'kind' = 'lorehub' AND payload->>'resource' = $1 AND payload->>'event_type' = $2 \
         ORDER BY event_id",
    )
    .bind(repo)
    .bind(event_type)
    .fetch_all(pool)
    .await
    .context("read the webhooks.dispatch_requested events")?;
    Ok(rows
        .into_iter()
        .map(|(id, payload)| (id, serde_json::from_str(&payload).unwrap_or(Value::Null)))
        .collect())
}

/// One delivery row: `(id, event_type, body, state, attempts)`.
type DeliveryRow = (String, String, String, String, i32);

/// The deliveries of `subscription` of `event_type`.
async fn deliveries(pool: &PgPool, subscription: &str, event_type: &str) -> Result<Vec<DeliveryRow>> {
    sqlx::query_as(
        "SELECT id::text, event_type, body, state, attempts FROM webhooks.deliveries \
         WHERE subscription_id::text = $1 AND event_type = $2 ORDER BY created_at",
    )
    .bind(subscription)
    .bind(event_type)
    .fetch_all(pool)
    .await
    .context("read a subscription's deliveries")
}

/// [`deliveries`] once `done` holds for one of them, or what is there after [`WAIT`].
async fn poll_deliveries(
    pool: &PgPool,
    subscription: &str,
    event_type: &str,
    done: impl Fn(&DeliveryRow) -> bool,
) -> Result<Vec<DeliveryRow>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = deliveries(pool, subscription, event_type).await?;
        if found.iter().any(&done) || Instant::now() >= deadline {
            return Ok(found);
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// The `webhooks.attempts` rows of one delivery.
async fn attempt_rows(pool: &PgPool, delivery: &str) -> Result<i64> {
    sqlx::query_scalar("SELECT count(*) FROM webhooks.attempts WHERE delivery_id::text = $1")
        .bind(delivery)
        .fetch_one(pool)
        .await
        .context("count a delivery's attempts")
}

/// `(state, disabled_reason)` of one subscription.
async fn subscription_state(pool: &PgPool, id: &str) -> Result<Option<(String, Option<String>)>> {
    sqlx::query_as("SELECT state, disabled_reason FROM webhooks.subscriptions WHERE id::text = $1")
        .bind(id)
        .fetch_optional(pool)
        .await
        .context("read a subscription's state")
}

/// The receiver's accepted connections once it has more than `after`, or what is there after [`WAIT`].
async fn poll_seen(receiver: &Receiver, after: usize) -> Vec<Option<u8>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let seen = receiver.seen();
        if seen.len() > after || Instant::now() >= deadline {
            return seen;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn checks(
    ctx: &Ctx,
    pool: &PgPool,
    p: &mut Proof,
    fake: &FakeLore,
    front: &str,
    nonce: &str,
    repository: &[u8],
    tag: &str,
) -> Result<()> {
    let leftovers: Vec<Vec<u8>> = sqlx::query_scalar("SELECT id FROM lorehub.repositories WHERE name LIKE $1")
        .bind(format!("{NAME_PREFIX}%"))
        .fetch_all(pool)
        .await
        .context("find a repository an earlier run left behind")?;
    for leftover in &leftovers {
        cleanup(pool, leftover).await?;
    }
    let a = friends_user(ctx, front, &format!("wh-a-{nonce}@test.local"), &format!("WhA{nonce}")).await?;
    let b = friends_user(ctx, front, &format!("wh-b-{nonce}@test.local"), &format!("WhB{nonce}")).await?;
    let c = friends_user(ctx, front, &format!("wh-c-{nonce}@test.local"), &format!("WhC{nonce}")).await?;
    let n = friends_user(ctx, front, &format!("wh-n-{nonce}@test.local"), &format!("WhN{nonce}")).await?;
    let repo = hex(repository);
    let (main, feature) = (id(&format!("wh-main-{nonce}")), id(&format!("wh-feature-{nonce}")));
    let t0 = revision([&NONE, &NONE], &format!("wh-t0-{nonce}"));
    let t1 = revision([&t0.0, &NONE], &format!("wh-t1-{nonce}"));
    let s1 = revision([&t0.0, &NONE], &format!("wh-s1-{nonce}"));
    let r1 = Receiver::start().await?;
    let r2 = Receiver::start().await?;

    // ---- fixtures: the fake's two branches, the registration and the grants -----------------
    fake.set(
        repository,
        Repo {
            branches: vec![
                wire_branch(&main, "main", &t0.0),
                wire_branch(&feature, "feature", &s1.0),
            ],
            revisions: vec![t0.clone(), s1.clone()],
            ..Default::default()
        },
    );
    sqlx::query(
        "INSERT INTO lorehub.repositories (id, name, registered_by, granted) VALUES ($1, $2, 'splitproof', true)",
    )
    .bind(repository)
    .bind(format!("{NAME_PREFIX}{nonce}"))
    .execute(pool)
    .await
    .context("register the pass's repository")?;
    grant(pool, &repo, &a, "admin").await?;
    grant(pool, &repo, &b, "viewer").await?;
    grant(pool, &repo, &c, "admin").await?;
    // The bridge's first reconcile, so main's later move is a push and not a first sighting.
    let created = poll_events(pool, "lorehub.branch_created", &repo, 2).await?;
    if created.len() != 2 {
        bail!("the bridge reconciled {} of the repository's 2 branches", created.len());
    }

    // ---- [WH1] both sources' types offered ------------------------------------------------------
    let (sources_code, sources) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/webhooks/sources/list",
        Some(json!({ "kind": KIND })),
    )
    .await?;
    let offered: Vec<(String, String, u64, String)> = sources
        .as_array()
        .map(|types| {
            let mut offered: Vec<_> = types
                .iter()
                .map(|t| {
                    (
                        text(t, "/source").to_string(),
                        text(t, "/name").to_string(),
                        t["version"].as_u64().unwrap_or_default(),
                        text(t, "/read_action").to_string(),
                    )
                })
                .collect();
            offered.sort();
            offered
        })
        .unwrap_or_default();
    let want_offered: Vec<(String, String, u64, String)> = LOREHUB_TYPES
        .iter()
        .map(|name| ("lorehub", *name))
        .chain(REVIEW_TYPES.iter().map(|name| ("review", *name)))
        .map(|(source, name)| (source.to_string(), name.to_string(), 1, "read".to_string()))
        .collect();
    p.check(
        &format!("[WH1{tag}] webhooks.sources for kind lorehub answers lorehub's five types and review's seven, each v1 read with read: both sources' declarations crossed the plane into the webhooks catalog"),
        sources_code == 200 && offered == want_offered,
        format!("code={sources_code} offered={offered:?}"),
    );

    // ---- [WH2] the admin subscribes; a reader and a stranger are refused --------------------------
    let subscribe = |url: String, types: &[&str]| json!({ "kind": KIND, "resource": repo, "url": url, "event_types": types, "description": "split proof" });
    let a_types = ["branch.pushed", "merge_request.opened"];
    let (a_code, a_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/webhooks/subscriptions",
        Some(subscribe(r1.url(), &a_types)),
    )
    .await?;
    let (b_code, b_body) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        "/webhooks/subscriptions",
        Some(subscribe(r1.url(), &a_types)),
    )
    .await?;
    let (n_code, n_body) = friends_call(
        ctx,
        front,
        &n.token,
        Method::POST,
        "/webhooks/subscriptions",
        Some(subscribe(r1.url(), &a_types)),
    )
    .await?;
    let (c_code, c_body) = friends_call(
        ctx,
        front,
        &c.token,
        Method::POST,
        "/webhooks/subscriptions",
        Some(subscribe(r2.url(), &["branch.pushed"])),
    )
    .await?;
    let sub_a = text(&a_body, "/subscription/id").to_string();
    let sub_c = text(&c_body, "/subscription/id").to_string();
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT creator_id FROM webhooks.subscriptions WHERE kind = 'lorehub' AND resource = $1 ORDER BY creator_id",
    )
    .bind(&repo)
    .fetch_all(pool)
    .await
    .context("read the repository's subscriptions")?;
    let mut want_rows = vec![a.user_id.clone(), c.user_id.clone()];
    want_rows.sort();
    p.check(
        &format!("[WH2{tag}] the repository admin subscribes a loopback receiver to branch.pushed and merge_request.opened -> 201, a whsec_ secret, active, the admin its creator; a reader -> 403 and a non-reader -> 404, neither leaving a row"),
        a_code == 201
            && text(&a_body, "/secret").starts_with(SECRET_PREFIX)
            && text(&a_body, "/subscription/state") == STATE_ACTIVE
            && text(&a_body, "/subscription/creator_id") == a.user_id
            && a_body["subscription"]["event_types"] == json!(a_types)
            && b_code == 403
            && n_code == 404
            && c_code == 201
            && rows == want_rows,
        format!("a={a_code} {a_body} b={b_code} {b_body} n={n_code} {n_body} c={c_code} rows={rows:?}"),
    );
    if sub_a.is_empty() || sub_c.is_empty() {
        bail!("no subscription to go on with: {a_body} {c_body}");
    }

    // C loses every grant on the repository before the push ([WH6]).
    sqlx::query("DELETE FROM authz.grants WHERE kind = 'lorehub' AND resource = $1 AND principal_id = $2::uuid::text")
        .bind(&repo)
        .bind(&c.user_id)
        .execute(pool)
        .await
        .context("revoke C's grant")?;

    // ---- [WH3] a push through the fake reaches webhooks-svc and its worker dials R1 --------------
    fake.set(
        repository,
        Repo {
            branches: vec![
                wire_branch(&main, "main", &t1.0),
                wire_branch(&feature, "feature", &s1.0),
            ],
            revisions: vec![t0.clone(), s1.clone(), t1.clone()],
            ..Default::default()
        },
    );
    let pushed = poll_events(pool, "lorehub.branch_pushed", &repo, 1).await?;
    let push_dispatches = dispatches(pool, &repo, "branch.pushed").await?;
    let push_deliveries = poll_deliveries(pool, &sub_a, "branch.pushed", |d| d.4 >= 1).await?;
    let seen_push = poll_seen(&r1, 0).await;
    let envelope: Value = push_deliveries
        .first()
        .and_then(|d| serde_json::from_str(&d.2).ok())
        .unwrap_or(Value::Null);
    p.check(
        &format!("[WH3{tag}] the fake's main moves T0 -> T1 -> one lorehub.branch_pushed, one lorehub dispatch of branch.pushed, one delivery for the admin's subscription whose envelope is branch.pushed v1 on the repository with head T1 on main, attempted, and the receiver accepted a connection opening with a TLS handshake"),
        pushed.len() == 1
            && push_dispatches.len() == 1
            && text(&push_dispatches[0].1, "/source") == "lorehub"
            && push_deliveries.len() == 1
            && push_deliveries[0].4 >= 1
            && text(&envelope, "/type") == "branch.pushed"
            && envelope["version"] == json!(1)
            && envelope["resource"] == json!({ "kind": KIND, "id": repo })
            && text(&envelope, "/data/head") == hex(&t1.0)
            && text(&envelope, "/data/previous_head") == hex(&t0.0)
            && text(&envelope, "/data/branch/name") == "main"
            && !seen_push.is_empty()
            && seen_push.iter().all(|b| *b == Some(TLS_HANDSHAKE)),
        format!("pushed={} dispatches={push_dispatches:?} deliveries={push_deliveries:?} seen={seen_push:?}", pushed.len()),
    );

    // ---- [WH4] a merge request open in review-svc reaches webhooks-svc ---------------------------
    let (mr_code, mr_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/review/merge-requests",
        Some(json!({
            "repository": repo, "source_branch": hex(&feature), "target_branch": hex(&main), "title": "Webhook feature",
            "description": "opened by the split proof", "draft": 0, "labels": [], "reviewers": [],
        })),
    )
    .await?;
    let mr = text(&mr_body, "/id").to_string();
    let before = r1.seen().len();
    let open_deliveries = poll_deliveries(pool, &sub_a, "merge_request.opened", |d| d.4 >= 1).await?;
    let open_dispatches = dispatches(pool, &repo, "merge_request.opened").await?;
    let seen_open = poll_seen(&r1, before).await;
    let opened: Value = open_deliveries
        .first()
        .and_then(|d| serde_json::from_str(&d.2).ok())
        .unwrap_or(Value::Null);
    p.check(
        &format!("[WH4{tag}] the admin opens a merge request -> 201, one review dispatch of merge_request.opened, one delivery for the admin's subscription whose envelope names the merge request, attempted, and the receiver accepted another connection"),
        mr_code == 201
            && open_dispatches.len() == 1
            && text(&open_dispatches[0].1, "/source") == "review"
            && open_deliveries.len() == 1
            && open_deliveries[0].4 >= 1
            && text(&opened, "/type") == "merge_request.opened"
            && opened["resource"] == json!({ "kind": KIND, "id": repo })
            && text(&opened, "/data/merge_request_id") == mr
            && text(&opened, "/data/title") == "Webhook feature"
            && opened["data"]["number"].is_u64()
            && seen_open.len() > before,
        format!("mr={mr_code} {mr_body} dispatches={open_dispatches:?} deliveries={open_deliveries:?} seen={seen_open:?}"),
    );

    // ---- [WH5] the delivery log through the front door --------------------------------------------
    let (log_code, log) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/webhooks/subscriptions/{sub_a}/deliveries/list"),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    let listed: Vec<(String, String, u64)> = log["deliveries"]
        .as_array()
        .map(|ds| {
            let mut listed: Vec<_> = ds
                .iter()
                .map(|d| {
                    (
                        text(d, "/id").to_string(),
                        text(d, "/event_type").to_string(),
                        d["attempts"].as_u64().unwrap_or_default(),
                    )
                })
                .collect();
            listed.sort_by(|x, y| x.1.cmp(&y.1));
            listed
        })
        .unwrap_or_default();
    let push_id = push_deliveries.first().map(|d| d.0.clone()).unwrap_or_default();
    let open_id = open_deliveries.first().map(|d| d.0.clone()).unwrap_or_default();
    let (one_code, one) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        &format!("/webhooks/deliveries/{push_id}/get"),
        Some(json!({})),
    )
    .await?;
    let stored_body = deliveries(pool, &sub_a, "branch.pushed")
        .await?
        .first()
        .map(|d| d.2.clone())
        .unwrap_or_default();
    let one_attempts = one["attempts"].as_array().map_or(0, Vec::len) as u64;
    let (b_log_code, _) = friends_call(
        ctx,
        front,
        &b.token,
        Method::POST,
        &format!("/webhooks/subscriptions/{sub_a}/deliveries/list"),
        Some(json!({ "cursor": "", "limit": 50 })),
    )
    .await?;
    p.check(
        &format!("[WH5{tag}] the admin's delivery log lists exactly the push and the open, each attempted; the push delivery answers the stored envelope as its request body with as many attempts as its summary; a reader's log -> 403"),
        log_code == 200
            && listed.len() == 2
            && listed[0].0 == push_id
            && listed[0].1 == "branch.pushed"
            && listed[1].0 == open_id
            && listed[1].1 == "merge_request.opened"
            && listed.iter().all(|d| d.2 >= 1)
            && one_code == 200
            && !stored_body.is_empty()
            && text(&one, "/request_body") == stored_body
            && one["request_truncated"] == json!(false)
            && one_attempts >= 1
            && one["summary"]["attempts"].as_u64() == Some(one_attempts)
            && b_log_code == 403,
        format!("log={log_code} listed={listed:?} one={one_code} attempts={one_attempts} summary={} b={b_log_code}", one["summary"]),
    );

    // ---- [WH6] the creator without read: parked, disabled, never sent -----------------------------
    let deadline = Instant::now() + WAIT;
    let mut c_state = subscription_state(pool, &sub_c).await?;
    while c_state.as_ref().is_some_and(|s| s.0 != STATE_DISABLED) && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(500)).await;
        c_state = subscription_state(pool, &sub_c).await?;
    }
    let c_deliveries = poll_deliveries(pool, &sub_c, "branch.pushed", |d| d.3 == DELIVERY_PARKED).await?;
    let c_attempts = match c_deliveries.first() {
        Some(d) => attempt_rows(pool, &d.0).await?,
        None => -1,
    };
    let a_state = subscription_state(pool, &sub_a).await?;
    let seen_r2 = r2.seen();
    p.check(
        &format!("[WH6{tag}] the push fans out a delivery for the subscription whose creator lost read; the worker parks it with no attempt and disables the subscription with creator_lost_access, its receiver accepted no connection, and the admin's subscription stays active"),
        c_deliveries.len() == 1
            && c_deliveries[0].3 == DELIVERY_PARKED
            && c_attempts == 0
            && c_state == Some((STATE_DISABLED.to_string(), Some(DISABLED_CREATOR_LOST_ACCESS.to_string())))
            && seen_r2.is_empty()
            && a_state.as_ref().is_some_and(|s| s.0 == STATE_ACTIVE),
        format!("c={c_state:?} deliveries={c_deliveries:?} attempts={c_attempts} r2={seen_r2:?} a={a_state:?}"),
    );
    Ok(())
}
