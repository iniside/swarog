use sealing::Kek;
use serde::Deserialize;
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};
use webhooksapi::{Attempt, DeliverySummary, LastDelivery, Subscription};
use webhooksevents::{DispatchRequested, SourceDeclared};

/// RFC 3339 UTC text of a timestamptz column.
macro_rules! ts {
    ($col:literal) => {
        concat!(
            "to_char(",
            $col,
            " AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')"
        )
    };
}

/// JSON text of the catalog of the kind `$kind` names: every source with its manage actions and
/// its event types.
macro_rules! catalog {
    ($kind:literal) => {
        concat!(
            "COALESCE((SELECT json_agg(json_build_object(",
            "'source', cs.source, 'manage_actions', cs.manage_actions, 'types', ",
            "COALESCE((SELECT json_agg(json_build_object('name', ct.name, 'version', ct.version, ",
            "'description', ct.description, 'read_action', ct.read_action) ORDER BY ct.name) ",
            "FROM webhooks.event_types ct WHERE ct.kind = cs.kind AND ct.source = cs.source), '[]'::json)",
            ") ORDER BY cs.source) FROM webhooks.sources cs WHERE cs.kind = ",
            $kind,
            "), '[]'::json)::text"
        )
    };
}

/// The columns [`subscription_from_row`] reads, from a subscription row aliased `s`.
macro_rules! subscription_select {
    () => {
        concat!(
            "SELECT s.id::text AS id, s.kind, s.resource, s.url, s.description, s.event_types, s.state, ",
            "s.disabled_reason, s.consecutive_failures, s.creator_id, s.revision, ",
            ts!("s.created_at"),
            " AS created_at, ld.id AS ld_id, ld.state AS ld_state, ld.attempted_at AS ld_attempted_at, ",
            "ld.status AS ld_status FROM "
        )
    };
}

/// The newest delivery of subscription `s` with its latest attempt.
macro_rules! last_delivery_join {
    () => {
        concat!(
            " LEFT JOIN LATERAL (SELECT d.id::text AS id, d.state, ",
            ts!("la.attempted_at"),
            " AS attempted_at, la.status FROM webhooks.deliveries d ",
            "LEFT JOIN LATERAL (SELECT a.attempted_at, a.status FROM webhooks.attempts a ",
            "WHERE a.delivery_id = d.id ORDER BY a.number DESC LIMIT 1) la ON true ",
            "WHERE d.subscription_id = s.id ORDER BY d.created_at DESC, d.id DESC LIMIT 1) ld ON true"
        )
    };
}

/// What a declaration did to the catalog.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Declared {
    /// Stored, with the type names another source of the kind already owns, which were ignored.
    Applied { taken: Vec<String> },
    /// The stored declaration's version is the same or higher; nothing changed.
    Stale,
}

/// Replaces the source's declaration and its event types when `d` carries a higher
/// `declared_version` than the stored one. `d.event_types` holds unique names.
pub(crate) async fn apply_declaration(conn: &mut PgConnection, d: &SourceDeclared) -> sqlx::Result<Declared> {
    let applied: Option<(i64,)> = sqlx::query_as(
        "INSERT INTO webhooks.sources (source, kind, declared_version, manage_actions) \
         VALUES ($1, $2, $3, $4) \
         ON CONFLICT (source, kind) DO UPDATE \
           SET declared_version = EXCLUDED.declared_version, \
               manage_actions = EXCLUDED.manage_actions, \
               updated_at = now() \
           WHERE webhooks.sources.declared_version < EXCLUDED.declared_version \
         RETURNING declared_version",
    )
    .bind(&d.source)
    .bind(&d.kind)
    .bind(i64::from(d.declared_version))
    .bind(&d.manage_actions)
    .fetch_optional(&mut *conn)
    .await?;
    if applied.is_none() {
        return Ok(Declared::Stale);
    }

    sqlx::query("DELETE FROM webhooks.event_types WHERE source = $1 AND kind = $2")
        .bind(&d.source)
        .bind(&d.kind)
        .execute(&mut *conn)
        .await?;

    let names: Vec<String> = d.event_types.iter().map(|t| t.name.clone()).collect();
    let versions: Vec<i64> = d.event_types.iter().map(|t| i64::from(t.version)).collect();
    let descriptions: Vec<String> = d.event_types.iter().map(|t| t.description.clone()).collect();
    let read_actions: Vec<String> = d.event_types.iter().map(|t| t.read_action.clone()).collect();
    let inserted: Vec<(String,)> = sqlx::query_as(
        "INSERT INTO webhooks.event_types (kind, name, source, version, description, read_action) \
         SELECT $1, t.name, $2, t.version, t.description, t.read_action \
         FROM unnest($3::text[], $4::bigint[], $5::text[], $6::text[]) \
           AS t(name, version, description, read_action) \
         ON CONFLICT (kind, name) DO NOTHING \
         RETURNING name",
    )
    .bind(&d.kind)
    .bind(&d.source)
    .bind(&names)
    .bind(&versions)
    .bind(&descriptions)
    .bind(&read_actions)
    .fetch_all(&mut *conn)
    .await?;
    let taken = names
        .into_iter()
        .filter(|n| !inserted.iter().any(|(i,)| i == n))
        .collect();
    Ok(Declared::Applied { taken })
}

/// The owning source and declared version of `(kind, name)`, when some source declares it.
pub(crate) async fn declared_type(
    conn: &mut PgConnection,
    kind: &str,
    name: &str,
) -> sqlx::Result<Option<(String, i64)>> {
    sqlx::query_as("SELECT source, version FROM webhooks.event_types WHERE kind = $1 AND name = $2")
        .bind(kind)
        .bind(name)
        .fetch_optional(conn)
        .await
}

/// Inserts one pending delivery of `body` per active subscription on the dispatch's resource
/// holding its event type; a delivery already made for `event_id` is kept. Answers the rows
/// inserted.
pub(crate) async fn fan_out(
    conn: &mut PgConnection,
    event_id: &str,
    d: &DispatchRequested,
    body: &str,
) -> sqlx::Result<u64> {
    let done = sqlx::query(
        "INSERT INTO webhooks.deliveries (subscription_id, event_id, event_type, event_version, body) \
         SELECT id, $1, $4, $5, $6 FROM webhooks.subscriptions \
         WHERE kind = $2 AND resource = $3 AND state = 'active' AND $4 = ANY (event_types) \
         ON CONFLICT (event_id, subscription_id) DO NOTHING",
    )
    .bind(event_id)
    .bind(&d.kind)
    .bind(&d.resource)
    .bind(&d.event_type)
    .bind(i64::from(d.event_version))
    .bind(body)
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// Disables every subscription `user_id` created and clears its creator. Answers the rows changed.
pub(crate) async fn forget_creator(conn: &mut PgConnection, user_id: &str) -> sqlx::Result<u64> {
    let done = sqlx::query(
        "UPDATE webhooks.subscriptions \
         SET state = 'disabled', disabled_reason = 'creator_deleted', creator_id = NULL, \
             revision = revision + 1, updated_at = now() \
         WHERE creator_id = $1",
    )
    .bind(user_id)
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// A subscription to store; the secret is sealed before it reaches the row.
pub(crate) struct NewSubscription<'a> {
    pub kind: &'a str,
    pub resource: &'a str,
    pub url: &'a str,
    pub description: &'a str,
    pub event_types: &'a [String],
    pub creator_id: &'a str,
    pub secret: &'a str,
}

/// The associated data binding a sealed secret to its subscription row.
fn secret_aad(id: &str) -> Vec<u8> {
    format!("webhooks.subscriptions:{id}").into_bytes()
}

/// A random version 4 UUID in its hyphenated text form.
pub(crate) fn new_id() -> anyhow::Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = [0u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow::anyhow!("webhooks: draw a subscription id from the system random source"))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

/// Stores an active subscription with its secret sealed under `kek`.
pub(crate) async fn insert_subscription(
    conn: &mut PgConnection,
    kek: &Kek,
    s: &NewSubscription<'_>,
) -> anyhow::Result<Subscription> {
    let id = new_id()?;
    let (nonce, sealed) = sealing::seal(kek, &secret_aad(&id), s.secret.as_bytes())?;
    let row = sqlx::query(concat!(
        "WITH s AS (INSERT INTO webhooks.subscriptions ",
        "(id, kind, resource, url, description, event_types, secret_nonce, secret_sealed, creator_id) ",
        "VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING *) ",
        subscription_select!(),
        "s",
        last_delivery_join!()
    ))
    .bind(&id)
    .bind(s.kind)
    .bind(s.resource)
    .bind(s.url)
    .bind(s.description)
    .bind(s.event_types)
    .bind(nonce)
    .bind(sealed)
    .bind(s.creator_id)
    .fetch_one(conn)
    .await?;
    Ok(subscription_from_row(&row)?)
}

/// The secret of subscription `id`; `None` when it does not open under `kek`.
#[cfg(test)]
pub(crate) async fn open_secret(conn: &mut PgConnection, kek: &Kek, id: &str) -> anyhow::Result<Option<String>> {
    let (nonce, sealed): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT secret_nonce, secret_sealed FROM webhooks.subscriptions WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(conn)
            .await?;
    Ok(open_sealed(kek, id, &nonce, &sealed))
}

/// The secret sealed to subscription `id`'s row; `None` when it does not open under `kek`.
pub(crate) fn open_sealed(kek: &Kek, id: &str, nonce: &[u8], sealed: &[u8]) -> Option<String> {
    sealing::open(kek, &secret_aad(id), nonce, sealed).and_then(|p| String::from_utf8(p).ok())
}

/// The secret of subscription `id` (`None` when it does not open under `kek`) with the time now as
/// RFC 3339 UTC; `None` when the row is gone.
pub(crate) async fn secret_now(pool: &PgPool, kek: &Kek, id: &str) -> sqlx::Result<Option<(Option<String>, String)>> {
    let row: Option<(Vec<u8>, Vec<u8>, String)> = sqlx::query_as(concat!(
        "SELECT secret_nonce, secret_sealed, ",
        ts!("now()"),
        " FROM webhooks.subscriptions WHERE id = $1::uuid"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(nonce, sealed, now)| (open_sealed(kek, id, &nonce, &sealed), now)))
}

/// The catalog of one kind as stored: its sources, each with its manage actions and event types.
#[derive(Debug, Default, Deserialize)]
pub(crate) struct Catalog(pub Vec<CatalogSource>);

#[derive(Debug, Deserialize)]
pub(crate) struct CatalogSource {
    pub source: String,
    pub manage_actions: Vec<String>,
    pub types: Vec<CatalogType>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct CatalogType {
    pub name: String,
    pub version: i64,
    pub description: String,
    pub read_action: String,
}

impl Catalog {
    fn parse(text: &str) -> anyhow::Result<Catalog> {
        Ok(serde_json::from_str(text)?)
    }

    /// Every declared type with its source.
    pub fn types(&self) -> impl Iterator<Item = (&CatalogSource, &CatalogType)> {
        self.0.iter().flat_map(|s| s.types.iter().map(move |t| (s, t)))
    }

    pub fn offered(&self, name: &str) -> Option<&CatalogType> {
        self.types().map(|(_, t)| t).find(|t| t.name == name)
    }
}

fn subscription_from_row(row: &PgRow) -> sqlx::Result<Subscription> {
    let last_delivery = match row.try_get::<Option<String>, _>("ld_id")? {
        Some(delivery_id) => Some(LastDelivery {
            delivery_id,
            state: row.try_get("ld_state")?,
            attempted_at: row.try_get("ld_attempted_at")?,
            status: row.try_get::<Option<i32>, _>("ld_status")?.map(|s| s as u32),
        }),
        None => None,
    };
    Ok(Subscription {
        id: row.try_get("id")?,
        kind: row.try_get("kind")?,
        resource: row.try_get("resource")?,
        url: row.try_get("url")?,
        event_types: row.try_get("event_types")?,
        description: row.try_get("description")?,
        state: row.try_get("state")?,
        disabled_reason: row.try_get("disabled_reason")?,
        consecutive_failures: row.try_get::<i32, _>("consecutive_failures")?.max(0) as u32,
        creator_id: row.try_get("creator_id")?,
        revision: row.try_get("revision")?,
        created_at: row.try_get("created_at")?,
        last_delivery,
    })
}

/// The catalog of `kind`; empty when no source declares it.
pub(crate) async fn catalog(pool: &PgPool, kind: &str) -> anyhow::Result<Catalog> {
    let text: String = sqlx::query_scalar(concat!("SELECT ", catalog!("$1")))
        .bind(kind)
        .fetch_one(pool)
        .await?;
    Catalog::parse(&text)
}

/// Subscription `id` with the catalog of its kind.
pub(crate) async fn subscription(pool: &PgPool, id: &str) -> anyhow::Result<Option<(Subscription, Catalog)>> {
    let row = sqlx::query(concat!(
        "SELECT q.*, ",
        catalog!("q.kind"),
        " AS catalog FROM (",
        subscription_select!(),
        "webhooks.subscriptions s",
        last_delivery_join!(),
        " WHERE s.id = $1::uuid) q"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let catalog = Catalog::parse(&row.try_get::<String, _>("catalog")?)?;
    Ok(Some((subscription_from_row(&row)?, catalog)))
}

/// The subscriptions on `resource` of `kind`, oldest first.
pub(crate) async fn subscriptions(pool: &PgPool, kind: &str, resource: &str) -> sqlx::Result<Vec<Subscription>> {
    sqlx::query(concat!(
        subscription_select!(),
        "webhooks.subscriptions s",
        last_delivery_join!(),
        " WHERE s.kind = $1 AND s.resource = $2 ORDER BY s.created_at, s.id"
    ))
    .bind(kind)
    .bind(resource)
    .fetch_all(pool)
    .await?
    .iter()
    .map(subscription_from_row)
    .collect()
}

/// A manager's change to a subscription; `None` keeps the stored value.
pub(crate) struct Changes<'a> {
    pub url: Option<&'a str>,
    pub event_types: Option<&'a [String]>,
    pub description: Option<&'a str>,
    /// `false` disables an active subscription; `true` re-enables a disabled one, resetting its
    /// failure count and making `caller` its creator.
    pub active: Option<bool>,
    /// Becomes the creator on a re-enable and when `event_types` differs from the stored set, so
    /// the creator can read every type delivery sends.
    pub caller: &'a str,
}

/// Applies `c` when the stored revision is `revision`, bumping it; `None` when it is not (or the
/// row is gone).
pub(crate) async fn update_subscription(
    pool: &PgPool,
    id: &str,
    revision: i64,
    c: &Changes<'_>,
) -> sqlx::Result<Option<Subscription>> {
    let row = sqlx::query(concat!(
        "WITH s AS (UPDATE webhooks.subscriptions SET ",
        "url = COALESCE($3::text, url), ",
        "event_types = COALESCE($4::text[], event_types), ",
        "description = COALESCE($5::text, description), ",
        "state = CASE WHEN $6::boolean IS NULL THEN state WHEN $6::boolean THEN 'active' ELSE 'disabled' END, ",
        "disabled_reason = CASE WHEN $6::boolean IS NULL THEN disabled_reason WHEN $6::boolean THEN NULL ",
        "WHEN state = 'disabled' THEN disabled_reason ELSE 'manager' END, ",
        "consecutive_failures = CASE WHEN $6::boolean AND state = 'disabled' THEN 0 ELSE consecutive_failures END, ",
        "creator_id = CASE WHEN ($6::boolean AND state = 'disabled') ",
        "OR ($4::text[] IS NOT NULL AND NOT ($4::text[] @> event_types AND event_types @> $4::text[])) ",
        "THEN $7 ELSE creator_id END, ",
        "revision = revision + 1, updated_at = now() ",
        "WHERE id = $1::uuid AND revision = $2 RETURNING *) ",
        subscription_select!(),
        "s",
        last_delivery_join!()
    ))
    .bind(id)
    .bind(revision)
    .bind(c.url)
    .bind(c.event_types)
    .bind(c.description)
    .bind(c.active)
    .bind(c.caller)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(subscription_from_row).transpose()
}

/// Deletes subscription `id` with its deliveries; whether it existed.
pub(crate) async fn delete_subscription(pool: &PgPool, id: &str) -> sqlx::Result<bool> {
    let done = sqlx::query("DELETE FROM webhooks.subscriptions WHERE id = $1::uuid")
        .bind(id)
        .execute(pool)
        .await?;
    Ok(done.rows_affected() > 0)
}

/// Seals `secret` as subscription `id`'s new secret and bumps its revision; answers the new
/// revision, `None` when the row is gone.
pub(crate) async fn replace_secret(pool: &PgPool, kek: &Kek, id: &str, secret: &str) -> anyhow::Result<Option<i64>> {
    let (nonce, sealed) = sealing::seal(kek, &secret_aad(id), secret.as_bytes())?;
    Ok(sqlx::query_scalar(
        "UPDATE webhooks.subscriptions \
         SET secret_nonce = $2, secret_sealed = $3, revision = revision + 1, updated_at = now() \
         WHERE id = $1::uuid RETURNING revision",
    )
    .bind(id)
    .bind(nonce)
    .bind(sealed)
    .fetch_optional(pool)
    .await?)
}

/// A new secret: [`webhooksapi::SECRET_PREFIX`] and standard base64 of 32 random bytes.
pub(crate) fn new_secret() -> anyhow::Result<String> {
    use base64::Engine as _;
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = [0u8; 32];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| anyhow::anyhow!("webhooks: draw a secret from the system random source"))?;
    Ok(format!(
        "{}{}",
        webhooksapi::SECRET_PREFIX,
        base64::engine::general_purpose::STANDARD.encode(b)
    ))
}

/// The summary columns of a delivery row aliased `d`, with its page key.
macro_rules! delivery_summary_select {
    () => {
        concat!(
            "SELECT d.id::text AS id, d.event_type, d.event_version, d.state, d.attempts, ",
            ts!("d.created_at"),
            " AS created_at, (SELECT a.status FROM webhooks.attempts a WHERE a.delivery_id = d.id ",
            "ORDER BY a.number DESC LIMIT 1) AS last_status, ",
            "CASE WHEN d.state = 'pending' THEN ",
            ts!("d.next_attempt_at"),
            " END AS next_attempt_at, ",
            "(extract(epoch FROM d.created_at) * 1000000)::bigint AS page_key"
        )
    };
}

fn summary_from_row(row: &PgRow) -> sqlx::Result<DeliverySummary> {
    Ok(DeliverySummary {
        id: row.try_get("id")?,
        event_type: row.try_get("event_type")?,
        event_version: row.try_get::<i64, _>("event_version")?.clamp(0, i64::from(u32::MAX)) as u32,
        state: row.try_get("state")?,
        attempts: row.try_get::<i32, _>("attempts")?.max(0) as u32,
        created_at: row.try_get("created_at")?,
        last_status: row.try_get::<Option<i32>, _>("last_status")?.map(|s| s as u32),
        next_attempt_at: row.try_get("next_attempt_at")?,
    })
}

/// Where a deliveries page starts: after the delivery made at `micros` (since the epoch) with id
/// `id`, in newest-first order.
pub(crate) struct PageAfter<'a> {
    pub micros: i64,
    pub id: &'a str,
}

/// Up to `limit` deliveries of `subscription_id` newest first, each with its page key.
pub(crate) async fn deliveries(
    pool: &PgPool,
    subscription_id: &str,
    after: Option<PageAfter<'_>>,
    limit: i64,
) -> sqlx::Result<Vec<(DeliverySummary, i64)>> {
    sqlx::query(concat!(
        delivery_summary_select!(),
        " FROM webhooks.deliveries d WHERE d.subscription_id = $1::uuid AND ($2::bigint IS NULL OR ",
        "(d.created_at, d.id) < ('epoch'::timestamptz + $2::bigint * interval '1 microsecond', $3::uuid)) ",
        "ORDER BY d.created_at DESC, d.id DESC LIMIT $4"
    ))
    .bind(subscription_id)
    .bind(after.as_ref().map(|a| a.micros))
    .bind(after.as_ref().map(|a| a.id))
    .bind(limit)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| Ok((summary_from_row(row)?, row.try_get("page_key")?)))
    .collect()
}

/// A stored delivery with its whole envelope and its attempts, oldest first.
pub(crate) struct StoredDelivery {
    pub summary: DeliverySummary,
    pub subscription_id: String,
    pub kind: String,
    pub resource: String,
    pub body: String,
    pub attempts: Vec<Attempt>,
}

#[derive(Deserialize)]
struct AttemptRow {
    number: i64,
    attempted_at: String,
    status: Option<i64>,
    error: Option<String>,
    duration_ms: i64,
    response_body: String,
    response_truncated: bool,
}

/// Delivery `id` with the catalog of its subscription's kind.
pub(crate) async fn delivery(pool: &PgPool, id: &str) -> anyhow::Result<Option<(StoredDelivery, Catalog)>> {
    let row = sqlx::query(concat!(
        delivery_summary_select!(),
        ", d.subscription_id::text AS subscription_id, d.body, s.kind, s.resource, ",
        "COALESCE((SELECT json_agg(json_build_object('number', a.number, 'attempted_at', ",
        ts!("a.attempted_at"),
        ", 'status', a.status, 'error', a.error, 'duration_ms', a.duration_ms, ",
        "'response_body', a.response_body, 'response_truncated', a.response_truncated) ORDER BY a.number) ",
        "FROM webhooks.attempts a WHERE a.delivery_id = d.id), '[]'::json)::text AS attempts_json, ",
        catalog!("s.kind"),
        " AS catalog FROM webhooks.deliveries d JOIN webhooks.subscriptions s ON s.id = d.subscription_id ",
        "WHERE d.id = $1::uuid"
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else { return Ok(None) };
    let attempts: Vec<AttemptRow> = serde_json::from_str(&row.try_get::<String, _>("attempts_json")?)?;
    let attempts = attempts
        .into_iter()
        .map(|a| Attempt {
            number: a.number.clamp(0, i64::from(u32::MAX)) as u32,
            attempted_at: a.attempted_at,
            status: a.status.map(|s| s.clamp(0, i64::from(u32::MAX)) as u32),
            error: a.error,
            duration_ms: a.duration_ms.max(0) as u64,
            response_body: a.response_body,
            response_truncated: a.response_truncated,
        })
        .collect();
    let catalog = Catalog::parse(&row.try_get::<String, _>("catalog")?)?;
    Ok(Some((
        StoredDelivery {
            summary: summary_from_row(&row)?,
            subscription_id: row.try_get("subscription_id")?,
            kind: row.try_get("kind")?,
            resource: row.try_get("resource")?,
            body: row.try_get("body")?,
            attempts,
        },
        catalog,
    )))
}
