//! `[WH1]`-`[WH8]` (tag `m` in the monolith): outbound webhooks (outbound-webhooks steps 9, 9b).
//!
//! The at-risk path is lorehub-svc and review-svc emitting while webhooks-svc delivers. Every op
//! goes through gateway-svc's front door Remote to webhooks-svc, which asks authz-svc for the
//! caller's actions on the repository. Both producers declare their source on the durable plane
//! from `start` (`webhooks.source_declared`) and emit `webhooks.dispatch_requested` in the
//! transaction of their own fact; webhooks-svc projects the declarations, fans each dispatch out to
//! one delivery per matching subscription, and its worker asks authz-svc whether the creator still
//! reads the repository before it dials the subscription's URL through `core/outbound`'s guard.
//! The proof fleet allowlists `127.0.0.1` (`processctl::PROOF_WEBHOOKS_OUTBOUND_ALLOWLIST`), so
//! the loopback receivers here pass the guard, and trusts the CA `webhooks_tls` minted before boot
//! as its one extra root (`WEBHOOKS_OUTBOUND_EXTRA_ROOTS`), so the receivers, which serve real HTTPS
//! with that CA's `127.0.0.1` leaf, finish the handshake and read each POST. The monolith runs the
//! same pass in-process.
//!
//! - [WH1] `webhooks.sources` for kind `lorehub` answers lorehub's five types and review's seven,
//!   each v1 with `read`: both declarations crossed the plane into webhooks-svc's catalog.
//! - [WH2] the repository's admin A subscribes receiver R1 to `branch.pushed` and
//!   `merge_request.opened` -> 201, a `whsec_` secret, active, A its creator; B, who only reads
//!   (`viewer`), -> 403 and N, who holds nothing, -> 404, and neither left a row.
//! - [WH3] the fake's main moves T0 -> T1 -> one `lorehub.branch_pushed` and one lorehub
//!   `webhooks.dispatch_requested` (`branch.pushed`), one delivery for A's subscription whose stored
//!   envelope is `{type branch.pushed, version 1, resource {lorehub, repo}, data {head T1, branch main}}`,
//!   attempted at least once, and R1 read a request.
//! - [WH4] A opens a merge request feature -> main -> 201, one review `webhooks.dispatch_requested`
//!   (`merge_request.opened`), one delivery for A's subscription whose envelope names the merge
//!   request (id, number, title), attempted at least once, and R3, which A subscribed to
//!   `merge_request.opened` only (so no push or retry can reach it), read exactly one POST: that
//!   delivery's `webhook-id` and stored body, signed with R3's secret.
//! - [WH5] A's `deliveries` through the front door lists exactly those two deliveries, each with its
//!   attempts; A's `delivery` of the push answers the stored envelope as its request body and as
//!   many attempts as its summary counts; B's `deliveries` -> 403.
//! - [WH6] admin C subscribed receiver R2 to `branch.pushed`, then lost every grant on the
//!   repository before WH3's push. The push still fans out a delivery for C's subscription (so the
//!   fan-out, which asks no authz, is not what holds it back), the worker parks it with no attempt
//!   and disables the subscription with `creator_lost_access`, and R2, which only C's subscription
//!   names, accepted no connection. A's subscription to the same push stays active (WH3 is the
//!   control: the push was dispatched and the worker was sending).
//! - [WH7] R1 read the push as exactly one POST to its path, `application/json`, whose
//!   `webhook-id` is the delivery's id, whose `webhook-timestamp` is within five minutes of now,
//!   whose `webhook-signature` verifies as Standard Webhooks v1 (HMAC-SHA256 under the decoded
//!   `whsec_` secret over `id.timestamp.body`, checked here with `ring`, not the module's signer)
//!   with the secret A's create answered and NOT with C's (the check can fail), and whose body is
//!   the stored envelope byte for byte; the delivery is `delivered` after one attempt, status 200.
//! - [WH8] receiver R4 answers every request 410. A subscribed it to `branch.pushed` and
//!   `merge_request.opened`; the push reaches it as one signed POST, its delivery parks after one
//!   attempt with status 410 and the subscription is disabled with `gone`. The merge request opened
//!   after that fans out no delivery for it (while A's and R3's subscriptions got theirs, WH4: the
//!   open was dispatched) and R4 read no further request.
//! - [WH0] / [WH0m] report a fault no check records: a refused fixture write or a failed read.
//!
//! The pass deletes its subscriptions (deliveries and attempts by cascade), merge requests, merge
//! checks, grants and repository (nothing is emitted) and forgets it in the fake, whether or not it
//! completed; a repository an earlier, crashed run left behind is deleted first, by its name prefix.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context as _, Result};
use base64::Engine as _;
use processctl::ProofWebhooksTls;
use reqwest::Method;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use tokio_rustls::TlsAcceptor;
use webhooksapi::{
    DELIVERY_DELIVERED, DELIVERY_PARKED, DISABLED_CREATOR_LOST_ACCESS, DISABLED_GONE, SECRET_PREFIX, STATE_ACTIVE,
    STATE_DISABLED,
};

use crate::lorehub_bridge_checks::{hex, id, poll_events, wire_branch, FakeLore, Repo};
use crate::review_checks::{revision, NONE};
use crate::{friends_call, friends_user, pass_nonce, Ctx, FriendUser, Proof};

/// The authz kind of a Lore repository, the only kind with webhook sources in v1.
const KIND: &str = "lorehub";
/// The name prefix of the pass's repositories, which the next run deletes when one is left over.
const NAME_PREFIX: &str = "splitproof-webhooks-";
/// How long a database read waits for the plane or the worker to reach a state.
const WAIT: Duration = Duration::from_secs(60);
/// The path every receiver URL names.
const HOOK_PATH: &str = "/hook";
/// The most a receiver reads of a request head.
const MAX_HEAD_BYTES: usize = 64 * 1024;
/// How far a `webhook-timestamp` may be from the receiver's clock (Standard Webhooks' tolerance).
const TIMESTAMP_TOLERANCE_SECS: i64 = 300;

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

/// One request a receiver read.
#[derive(Clone, Debug)]
struct Received {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Received {
    /// The first header named `name`, compared without case.
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A loopback HTTPS endpoint serving the proof leaf: it counts every TCP connection it accepts,
/// reads one request per connection after the handshake, keeps it, and answers `status` with an
/// empty body. Dropping it stops the listener.
struct Receiver {
    addr: SocketAddr,
    connections: Arc<AtomicUsize>,
    received: Arc<Mutex<Vec<Received>>>,
    /// Why a handshake or a request read failed, for the check details.
    faults: Arc<Mutex<Vec<String>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Receiver {
    async fn start(acceptor: &TlsAcceptor, status: u16) -> Result<Receiver> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("bind a loopback webhook receiver")?;
        let addr = listener.local_addr().context("the receiver's address")?;
        let connections = Arc::new(AtomicUsize::new(0));
        let received = Arc::new(Mutex::new(Vec::new()));
        let faults = Arc::new(Mutex::new(Vec::new()));
        let task = tokio::spawn({
            let (acceptor, connections, received, faults) =
                (acceptor.clone(), connections.clone(), received.clone(), faults.clone());
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    connections.fetch_add(1, Ordering::SeqCst);
                    let (acceptor, received, faults) = (acceptor.clone(), received.clone(), faults.clone());
                    tokio::spawn(async move {
                        let mut tls = match tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await
                        {
                            Ok(Ok(tls)) => tls,
                            Ok(Err(e)) => return faults.lock().unwrap().push(format!("handshake: {e}")),
                            Err(_) => return faults.lock().unwrap().push("handshake timed out".to_string()),
                        };
                        let request = match tokio::time::timeout(Duration::from_secs(10), read_request(&mut tls)).await
                        {
                            Ok(Some(request)) => request,
                            _ => return faults.lock().unwrap().push("no whole request".to_string()),
                        };
                        received.lock().unwrap().push(request);
                        let reply =
                            format!("HTTP/1.1 {status} Proof\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
                        let _ = tls.write_all(reply.as_bytes()).await;
                        let _ = tls.shutdown().await;
                    });
                }
            }
        });
        Ok(Receiver {
            addr,
            connections,
            received,
            faults,
            task,
        })
    }

    fn url(&self) -> String {
        format!("https://{}{HOOK_PATH}", self.addr)
    }

    fn received(&self) -> Vec<Received> {
        self.received.lock().unwrap().clone()
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn faults(&self) -> Vec<String> {
        self.faults.lock().unwrap().clone()
    }
}

/// One HTTP/1.1 request: the head up to the blank line, then `content-length` bytes of body.
async fn read_request(stream: &mut (impl AsyncRead + Unpin)) -> Option<Received> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return None;
        }
        let mut chunk = [0u8; 4096];
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut start = lines.next()?.split(' ');
    let (method, path) = (start.next()?.to_string(), start.next()?.to_string());
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .collect();
    let length: usize = headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())?;
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < length {
        let mut chunk = vec![0u8; length - body.len()];
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Some(Received {
        method,
        path,
        headers,
        body,
    })
}

/// Whether `r` carries a Standard Webhooks v1 signature by `secret`: HMAC-SHA256 under the
/// base64-decoded key after `whsec_`, over `webhook-id.webhook-timestamp.body`, matched against any
/// `v1,<base64>` entry of the space-separated `webhook-signature`. Written from the spec with
/// `ring`, so a signer that drifts from it fails here.
fn signed_by(secret: &str, r: &Received) -> bool {
    use ring::hmac;
    let b64 = base64::engine::general_purpose::STANDARD;
    let (Some(id), Some(ts), Some(signature)) = (
        r.header("webhook-id"),
        r.header("webhook-timestamp"),
        r.header("webhook-signature"),
    ) else {
        return false;
    };
    let Some(key) = secret.strip_prefix(SECRET_PREFIX).and_then(|k| b64.decode(k).ok()) else {
        return false;
    };
    let key = hmac::Key::new(hmac::HMAC_SHA256, &key);
    let mut content = format!("{id}.{ts}.").into_bytes();
    content.extend_from_slice(&r.body);
    signature
        .split(' ')
        .filter_map(|s| s.strip_prefix("v1,"))
        .filter_map(|tag| b64.decode(tag).ok())
        .any(|tag| hmac::verify(&key, &content, &tag).is_ok())
}

/// Whether `r`'s `webhook-timestamp` is unix seconds within [`TIMESTAMP_TOLERANCE_SECS`] of now.
fn fresh(r: &Received) -> bool {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    r.header("webhook-timestamp")
        .and_then(|ts| ts.parse::<i64>().ok())
        .is_some_and(|ts| (now - ts).abs() <= TIMESTAMP_TOLERANCE_SECS)
}

/// `[WH1{tag}]`-`[WH8{tag}]` through `front`, the fake answering lorehub's reads. A fault is ONE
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

/// The HTTP statuses of one delivery's attempts, oldest first.
async fn attempt_statuses(pool: &PgPool, delivery: &str) -> Result<Vec<Option<i32>>> {
    sqlx::query_scalar("SELECT status FROM webhooks.attempts WHERE delivery_id::text = $1 ORDER BY number")
        .bind(delivery)
        .fetch_all(pool)
        .await
        .context("read a delivery's attempt statuses")
}

/// [`subscription_state`] once it is no longer active, or what it is after [`WAIT`].
async fn poll_disabled(pool: &PgPool, id: &str) -> Result<Option<(String, Option<String>)>> {
    let deadline = Instant::now() + WAIT;
    loop {
        let state = subscription_state(pool, id).await?;
        if state.as_ref().is_none_or(|s| s.0 != STATE_ACTIVE) || Instant::now() >= deadline {
            return Ok(state);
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

/// The receiver's requests once it has read more than `after`, or what is there after [`WAIT`].
async fn poll_received(receiver: &Receiver, after: usize) -> Vec<Received> {
    let deadline = Instant::now() + WAIT;
    loop {
        let received = receiver.received();
        if received.len() > after || Instant::now() >= deadline {
            return received;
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
    let t0 = revision(1, [&NONE, &NONE], &format!("wh-t0-{nonce}"));
    let t1 = revision(2, [&t0.0, &NONE], &format!("wh-t1-{nonce}"));
    let s1 = revision(2, [&t0.0, &NONE], &format!("wh-s1-{nonce}"));
    let acceptor = crate::webhooks_tls::acceptor(&ProofWebhooksTls::beside(&ctx.ca_cert))?;
    let r1 = Receiver::start(&acceptor, 200).await?;
    let r2 = Receiver::start(&acceptor, 200).await?;
    let r3 = Receiver::start(&acceptor, 200).await?;
    let r4 = Receiver::start(&acceptor, 410).await?;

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
    let (r3_code, r3_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/webhooks/subscriptions",
        Some(subscribe(r3.url(), &["merge_request.opened"])),
    )
    .await?;
    let (r4_code, r4_body) = friends_call(
        ctx,
        front,
        &a.token,
        Method::POST,
        "/webhooks/subscriptions",
        Some(subscribe(r4.url(), &a_types)),
    )
    .await?;
    let sub_a = text(&a_body, "/subscription/id").to_string();
    let sub_c = text(&c_body, "/subscription/id").to_string();
    let sub_r3 = text(&r3_body, "/subscription/id").to_string();
    let sub_r4 = text(&r4_body, "/subscription/id").to_string();
    let (secret_a, secret_c) = (text(&a_body, "/secret"), text(&c_body, "/secret"));
    let (secret_r3, secret_r4) = (text(&r3_body, "/secret"), text(&r4_body, "/secret"));
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT creator_id FROM webhooks.subscriptions WHERE kind = 'lorehub' AND resource = $1 ORDER BY creator_id",
    )
    .bind(&repo)
    .fetch_all(pool)
    .await
    .context("read the repository's subscriptions")?;
    let mut want_rows = vec![
        a.user_id.clone(),
        a.user_id.clone(),
        a.user_id.clone(),
        c.user_id.clone(),
    ];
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
            && r3_code == 201
            && r4_code == 201
            && rows == want_rows,
        format!("a={a_code} {a_body} b={b_code} {b_body} n={n_code} {n_body} c={c_code} r3={r3_code} r4={r4_code} rows={rows:?}"),
    );
    if sub_a.is_empty() || sub_c.is_empty() || sub_r3.is_empty() || sub_r4.is_empty() {
        bail!("no subscription to go on with: {a_body} {c_body} {r3_body} {r4_body}");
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
    let got_push = poll_received(&r1, 0).await;
    let envelope: Value = push_deliveries
        .first()
        .and_then(|d| serde_json::from_str(&d.2).ok())
        .unwrap_or(Value::Null);
    p.check(
        &format!("[WH3{tag}] the fake's main moves T0 -> T1 -> one lorehub.branch_pushed, one lorehub dispatch of branch.pushed, one delivery for the admin's subscription whose envelope is branch.pushed v1 on the repository with head T1 on main, attempted, and the receiver read a request"),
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
            && !got_push.is_empty(),
        format!(
            "pushed={} dispatches={push_dispatches:?} deliveries={push_deliveries:?} r1 read {} of {} connections, faults={:?}",
            pushed.len(),
            got_push.len(),
            r1.connections(),
            r1.faults()
        ),
    );

    // ---- [WH7] the push arrived as a signed POST of the stored envelope ---------------------------
    let push_row = push_deliveries.first().cloned();
    let push_statuses = match &push_row {
        Some(d) => attempt_statuses(pool, &d.0).await?,
        None => Vec::new(),
    };
    let push_request = got_push.first();
    p.check(
        &format!("[WH7{tag}] the receiver read the push as one POST, application/json, webhook-id the delivery id, a fresh webhook-timestamp, a Standard Webhooks v1 signature that verifies with the subscription's secret and not another's, over a body that is the stored envelope; the delivery is delivered after one 200"),
        got_push.len() == 1
            && push_row.as_ref().zip(push_request).is_some_and(|(d, r)| {
                r.method == "POST"
                    && r.path == HOOK_PATH
                    && r.header("content-type") == Some("application/json")
                    && r.header("webhook-id") == Some(d.0.as_str())
                    && fresh(r)
                    && signed_by(secret_a, r)
                    && !signed_by(secret_c, r)
                    && r.body == d.2.as_bytes()
                    && d.3 == DELIVERY_DELIVERED
                    && d.4 == 1
            })
            && push_statuses == vec![Some(200)],
        format!(
            "delivery={push_row:?} statuses={push_statuses:?} requests={} headers={:?} body={:?}",
            got_push.len(),
            push_request.map(|r| &r.headers),
            push_request.map(|r| String::from_utf8_lossy(&r.body).into_owned())
        ),
    );

    // [WH8] R4 answers the push 410, which disables its subscription before the merge request opens.
    let r4_push = poll_deliveries(pool, &sub_r4, "branch.pushed", |d| d.4 >= 1).await?;
    let r4_state = poll_disabled(pool, &sub_r4).await?;
    let r4_push_statuses = match r4_push.first() {
        Some(d) => attempt_statuses(pool, &d.0).await?,
        None => Vec::new(),
    };
    let r4_got_push = r4.received();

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
    let open_deliveries = poll_deliveries(pool, &sub_a, "merge_request.opened", |d| d.4 >= 1).await?;
    let open_dispatches = dispatches(pool, &repo, "merge_request.opened").await?;
    let r3_deliveries = poll_deliveries(pool, &sub_r3, "merge_request.opened", |d| d.4 >= 1).await?;
    let got_open = poll_received(&r3, 0).await;
    let opened: Value = open_deliveries
        .first()
        .and_then(|d| serde_json::from_str(&d.2).ok())
        .unwrap_or(Value::Null);
    p.check(
        &format!("[WH4{tag}] the admin opens a merge request -> 201, one review dispatch of merge_request.opened, one delivery for the admin's subscription whose envelope names the merge request, attempted, and a receiver subscribed to merge_request.opened only read exactly that delivery, signed with its secret"),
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
            && r3_deliveries.len() == 1
            && got_open.len() == 1
            && got_open[0].header("webhook-id") == Some(r3_deliveries[0].0.as_str())
            && got_open[0].body == r3_deliveries[0].2.as_bytes()
            && signed_by(secret_r3, &got_open[0]),
        format!(
            "mr={mr_code} {mr_body} dispatches={open_dispatches:?} deliveries={open_deliveries:?} r3 deliveries={r3_deliveries:?} r3 read {} of {} connections, faults={:?}",
            got_open.len(),
            r3.connections(),
            r3.faults()
        ),
    );

    // ---- [WH8] a 410 disables the subscription at once; the open is not delivered to it ------------
    let r4_open = deliveries(pool, &sub_r4, "merge_request.opened").await?;
    let r4_got = r4.received();
    p.check(
        &format!("[WH8{tag}] a receiver answering 410 read the push as one POST signed with its subscription's secret; the delivery parks after one 410 attempt and the subscription is disabled with gone; the merge request opened afterwards fans out no delivery for it and the receiver read nothing more"),
        r4_push.len() == 1
            && r4_push[0].3 == DELIVERY_PARKED
            && r4_push[0].4 == 1
            && r4_push_statuses == vec![Some(410)]
            && r4_state == Some((STATE_DISABLED.to_string(), Some(DISABLED_GONE.to_string())))
            && r4_got_push.len() == 1
            && r4_got_push[0].header("webhook-id") == Some(r4_push[0].0.as_str())
            && signed_by(secret_r4, &r4_got_push[0])
            && open_deliveries.len() == 1
            && r3_deliveries.len() == 1
            && r4_open.is_empty()
            && r4_got.len() == 1,
        format!(
            "push={r4_push:?} statuses={r4_push_statuses:?} state={r4_state:?} open={r4_open:?} read {} then {} of {} connections, faults={:?}",
            r4_got_push.len(),
            r4_got.len(),
            r4.connections(),
            r4.faults()
        ),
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
    let r2_connections = r2.connections();
    p.check(
        &format!("[WH6{tag}] the push fans out a delivery for the subscription whose creator lost read; the worker parks it with no attempt and disables the subscription with creator_lost_access, its receiver accepted no connection, and the admin's subscription stays active"),
        c_deliveries.len() == 1
            && c_deliveries[0].3 == DELIVERY_PARKED
            && c_attempts == 0
            && c_state == Some((STATE_DISABLED.to_string(), Some(DISABLED_CREATOR_LOST_ACCESS.to_string())))
            && r2_connections == 0
            && a_state.as_ref().is_some_and(|s| s.0 == STATE_ACTIVE),
        format!("c={c_state:?} deliveries={c_deliveries:?} attempts={c_attempts} r2 connections={r2_connections} a={a_state:?}"),
    );
    Ok(())
}
