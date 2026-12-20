//! The worker's side of the delivery rows: the claim, each outcome's write, redeliver, the prune and
//! the gauges. Every write after a claim is compare-and-set on `(id, state = 'pending', generation)`,
//! so the write of a worker whose lease ran out matches nothing.

use std::time::Duration;

use sealing::Kek;
use sqlx::{PgConnection, PgPool, Row};

use crate::send::Sent;
use crate::store;

/// Parked deliveries in a row that disable a subscription.
pub(crate) const FAILURES_TO_DISABLE: i32 = 4;

/// Deliveries and attempts are kept this long.
pub(crate) const RETENTION_DAYS: i32 = 14;

/// A delivery a worker leased.
#[derive(Debug)]
pub(crate) struct Claimed {
    pub id: String,
    pub subscription_id: String,
    pub event_type: String,
    pub body: String,
    pub attempts: i32,
    pub generation: i32,
}

/// Leases the earliest due delivery for `lease`; `only` keeps the claim to one subscription.
pub(crate) async fn claim(
    conn: &mut PgConnection,
    lease: Duration,
    only: Option<&str>,
) -> sqlx::Result<Option<Claimed>> {
    let row = sqlx::query(
        "WITH due AS ( \
             SELECT id FROM webhooks.deliveries \
              WHERE state = 'pending' AND next_attempt_at <= now() \
                AND ($2::uuid IS NULL OR subscription_id = $2::uuid) \
              ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
         UPDATE webhooks.deliveries d \
            SET generation = d.generation + 1, next_attempt_at = now() + make_interval(secs => $1), \
                updated_at = now() \
           FROM due WHERE d.id = due.id \
         RETURNING d.id::text AS id, d.subscription_id::text AS subscription_id, d.event_type, d.body, \
                   d.attempts, d.generation",
    )
    .bind(lease.as_secs_f64())
    .bind(only)
    .fetch_optional(conn)
    .await?;
    row.map(|r| {
        Ok(Claimed {
            id: r.try_get("id")?,
            subscription_id: r.try_get("subscription_id")?,
            event_type: r.try_get("event_type")?,
            body: r.try_get("body")?,
            attempts: r.try_get("attempts")?,
            generation: r.try_get("generation")?,
        })
    })
    .transpose()
}

/// What a send to a claimed delivery needs from its subscription.
pub(crate) struct SendTarget {
    pub active: bool,
    pub url: String,
    pub creator_id: Option<String>,
    pub kind: String,
    pub resource: String,
    /// `None` once no source declares the event type any more.
    pub read_action: Option<String>,
    /// `None` when the secret does not open under the KEK.
    pub secret: Option<String>,
}

/// The subscription of `subscription_id` as a send to it of `event_type` needs it.
pub(crate) async fn send_target(
    conn: &mut PgConnection,
    kek: &Kek,
    subscription_id: &str,
    event_type: &str,
) -> sqlx::Result<Option<SendTarget>> {
    let row = sqlx::query(
        "SELECT s.state, s.url, s.creator_id, s.kind, s.resource, s.secret_nonce, s.secret_sealed, t.read_action \
           FROM webhooks.subscriptions s \
           LEFT JOIN webhooks.event_types t ON t.kind = s.kind AND t.name = $2 \
          WHERE s.id = $1::uuid",
    )
    .bind(subscription_id)
    .bind(event_type)
    .fetch_optional(conn)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let nonce: Vec<u8> = row.try_get("secret_nonce")?;
    let sealed: Vec<u8> = row.try_get("secret_sealed")?;
    Ok(Some(SendTarget {
        active: row.try_get::<String, _>("state")? == webhooksapi::STATE_ACTIVE,
        url: row.try_get("url")?,
        creator_id: row.try_get("creator_id")?,
        kind: row.try_get("kind")?,
        resource: row.try_get("resource")?,
        read_action: row.try_get("read_action")?,
        secret: store::open_sealed(kek, subscription_id, &nonce, &sealed),
    }))
}

/// Where a sent delivery goes next.
#[derive(Debug, PartialEq)]
pub(crate) enum Next {
    Delivered,
    Retry(Duration),
    /// The schedule is spent: one more failure in a row for the subscription.
    Park,
    /// A 410: the subscription is disabled at once.
    Gone,
}

/// Writes one send's outcome with its attempt; `false` when the lease was lost.
pub(crate) async fn record(conn: &mut PgConnection, c: &Claimed, sent: &Sent, next: &Next) -> sqlx::Result<bool> {
    let (state, delay) = match next {
        Next::Delivered => (webhooksapi::DELIVERY_DELIVERED, Duration::ZERO),
        Next::Retry(delay) => (webhooksapi::DELIVERY_PENDING, *delay),
        Next::Park | Next::Gone => (webhooksapi::DELIVERY_PARKED, Duration::ZERO),
    };
    let done = sqlx::query(
        "UPDATE webhooks.deliveries \
            SET state = $3, attempts = attempts + 1, generation = generation + 1, \
                next_attempt_at = now() + make_interval(secs => $4), updated_at = now() \
          WHERE id = $1::uuid AND state = 'pending' AND generation = $2",
    )
    .bind(&c.id)
    .bind(c.generation)
    .bind(state)
    .bind(delay.as_secs_f64())
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() == 0 {
        return Ok(false);
    }
    sqlx::query(
        "INSERT INTO webhooks.attempts \
             (delivery_id, number, status, error, duration_ms, response_body, response_truncated) \
         VALUES ($1::uuid, (SELECT COALESCE(max(number), 0) + 1 FROM webhooks.attempts WHERE delivery_id = $1::uuid), \
                 $2, $3, $4, $5, $6)",
    )
    .bind(&c.id)
    .bind(sent.status.map(i32::from))
    .bind(&sent.error)
    .bind(sent.duration_ms.min(i64::MAX as u64) as i64)
    .bind(&sent.response_body)
    .bind(sent.response_truncated)
    .execute(&mut *conn)
    .await?;
    match next {
        Next::Delivered => {
            sqlx::query(
                "UPDATE webhooks.subscriptions SET consecutive_failures = 0, updated_at = now() \
                  WHERE id = $1::uuid AND consecutive_failures <> 0",
            )
            .bind(&c.subscription_id)
            .execute(&mut *conn)
            .await?;
        }
        Next::Park => count_failure(conn, &c.subscription_id).await?,
        Next::Gone => disable(conn, &c.subscription_id, webhooksapi::DISABLED_GONE).await?,
        Next::Retry(_) => {}
    }
    Ok(true)
}

/// Adds one to the subscription's failures in a row; at [`FAILURES_TO_DISABLE`] an active one is
/// disabled (`failing`, revision bumped), and a disabled one's pending deliveries park.
async fn count_failure(conn: &mut PgConnection, subscription_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "WITH s AS ( \
             UPDATE webhooks.subscriptions SET \
                 consecutive_failures = consecutive_failures + 1, \
                 state = CASE WHEN state = 'active' AND consecutive_failures + 1 >= $2 \
                              THEN 'disabled' ELSE state END, \
                 disabled_reason = CASE WHEN state = 'active' AND consecutive_failures + 1 >= $2 \
                                        THEN 'failing' ELSE disabled_reason END, \
                 revision = revision + CASE WHEN state = 'active' AND consecutive_failures + 1 >= $2 \
                                            THEN 1 ELSE 0 END, \
                 updated_at = now() \
              WHERE id = $1::uuid RETURNING id, state) \
         UPDATE webhooks.deliveries d \
            SET state = 'parked', generation = d.generation + 1, updated_at = now() \
           FROM s WHERE s.state = 'disabled' AND d.subscription_id = s.id AND d.state = 'pending'",
    )
    .bind(subscription_id)
    .bind(FAILURES_TO_DISABLE)
    .execute(conn)
    .await?;
    Ok(())
}

/// Disables an active subscription for `reason`, bumping its revision, and parks its pending
/// deliveries.
async fn disable(conn: &mut PgConnection, subscription_id: &str, reason: &str) -> sqlx::Result<()> {
    sqlx::query(
        "WITH s AS ( \
             UPDATE webhooks.subscriptions \
                SET state = 'disabled', disabled_reason = $2, revision = revision + 1, updated_at = now() \
              WHERE id = $1::uuid AND state = 'active' RETURNING id) \
         UPDATE webhooks.deliveries d \
            SET state = 'parked', generation = d.generation + 1, updated_at = now() \
           FROM s WHERE d.subscription_id = s.id AND d.state = 'pending'",
    )
    .bind(subscription_id)
    .bind(reason)
    .execute(conn)
    .await?;
    Ok(())
}

/// Parks a claimed delivery that is not sent; `false` when the lease was lost.
pub(crate) async fn park(conn: &mut PgConnection, c: &Claimed) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE webhooks.deliveries SET state = 'parked', generation = generation + 1, updated_at = now() \
          WHERE id = $1::uuid AND state = 'pending' AND generation = $2",
    )
    .bind(&c.id)
    .bind(c.generation)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// What [`lose_access`] did.
#[derive(Debug, PartialEq)]
pub(crate) enum LostAccess {
    Disabled,
    /// The subscription is no longer active under the creator that was checked (a manager who
    /// re-enabled it or changed its types since is its creator now); nothing was written.
    Changed,
    LeaseLost,
}

/// Parks a delivery whose creator `checked` lost the event type's read action and disables its
/// subscription (`creator_lost_access`), only while the subscription is still active under
/// `checked`; the subscription row is locked first, so no edit lands between the check and the write.
pub(crate) async fn lose_access(conn: &mut PgConnection, c: &Claimed, checked: &str) -> sqlx::Result<LostAccess> {
    let still = sqlx::query(
        "SELECT 1 FROM webhooks.subscriptions \
          WHERE id = $1::uuid AND state = 'active' AND creator_id = $2 FOR UPDATE",
    )
    .bind(&c.subscription_id)
    .bind(checked)
    .fetch_optional(&mut *conn)
    .await?;
    if still.is_none() {
        return Ok(LostAccess::Changed);
    }
    if !park(conn, c).await? {
        return Ok(LostAccess::LeaseLost);
    }
    disable(conn, &c.subscription_id, webhooksapi::DISABLED_CREATOR_LOST_ACCESS).await?;
    Ok(LostAccess::Disabled)
}

/// Makes a claimed delivery due again after `delay` without counting an attempt.
pub(crate) async fn reschedule(conn: &mut PgConnection, c: &Claimed, delay: Duration) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE webhooks.deliveries \
            SET next_attempt_at = now() + make_interval(secs => $3), generation = generation + 1, updated_at = now() \
          WHERE id = $1::uuid AND state = 'pending' AND generation = $2",
    )
    .bind(&c.id)
    .bind(c.generation)
    .bind(delay.as_secs_f64())
    .execute(conn)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Queues a parked or delivered delivery of an active subscription again with a fresh schedule;
/// `false` when it is pending or its subscription is disabled.
pub(crate) async fn redeliver(pool: &PgPool, id: &str) -> sqlx::Result<bool> {
    let done = sqlx::query(
        "UPDATE webhooks.deliveries d \
            SET state = 'pending', attempts = 0, generation = d.generation + 1, next_attempt_at = now(), \
                updated_at = now() \
           FROM webhooks.subscriptions s \
          WHERE d.id = $1::uuid AND s.id = d.subscription_id AND s.state = 'active' \
            AND d.state IN ('parked', 'delivered')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// Deletes the deliveries untouched and the attempts made more than [`RETENTION_DAYS`] ago.
pub(crate) async fn prune(conn: &mut PgConnection) -> sqlx::Result<(u64, u64)> {
    let deliveries =
        sqlx::query("DELETE FROM webhooks.deliveries WHERE updated_at < now() - make_interval(days => $1)")
            .bind(RETENTION_DAYS)
            .execute(&mut *conn)
            .await?
            .rows_affected();
    let attempts = sqlx::query("DELETE FROM webhooks.attempts WHERE attempted_at < now() - make_interval(days => $1)")
        .bind(RETENTION_DAYS)
        .execute(&mut *conn)
        .await?
        .rows_affected();
    Ok((deliveries, attempts))
}

/// The parked deliveries and how long the earliest due pending one is overdue, in seconds.
pub(crate) async fn gauges(conn: &mut PgConnection) -> sqlx::Result<(i64, f64)> {
    sqlx::query_as(
        "SELECT (SELECT count(*) FROM webhooks.deliveries WHERE state = 'parked'), \
                COALESCE((SELECT extract(epoch FROM now() - min(next_attempt_at))::float8 \
                            FROM webhooks.deliveries WHERE state = 'pending' AND next_attempt_at <= now()), 0)",
    )
    .fetch_one(conn)
    .await
}
