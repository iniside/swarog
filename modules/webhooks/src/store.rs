use sealing::Kek;
use sqlx::PgConnection;
use webhooksevents::{DispatchRequested, SourceDeclared};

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
#[cfg_attr(not(test), allow(dead_code))]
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
#[cfg_attr(not(test), allow(dead_code))]
fn new_id() -> anyhow::Result<String> {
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

/// Stores an active subscription with its secret sealed under `kek`. Answers its id.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn insert_subscription(
    conn: &mut PgConnection,
    kek: &Kek,
    s: &NewSubscription<'_>,
) -> anyhow::Result<String> {
    let id = new_id()?;
    let (nonce, sealed) = sealing::seal(kek, &secret_aad(&id), s.secret.as_bytes())?;
    sqlx::query(
        "INSERT INTO webhooks.subscriptions \
           (id, kind, resource, url, description, event_types, secret_nonce, secret_sealed, creator_id) \
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(s.kind)
    .bind(s.resource)
    .bind(s.url)
    .bind(s.description)
    .bind(s.event_types)
    .bind(nonce)
    .bind(sealed)
    .bind(s.creator_id)
    .execute(conn)
    .await?;
    Ok(id)
}

/// The secret of subscription `id`; `None` when it does not open under `kek`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) async fn open_secret(conn: &mut PgConnection, kek: &Kek, id: &str) -> anyhow::Result<Option<String>> {
    let (nonce, sealed): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT secret_nonce, secret_sealed FROM webhooks.subscriptions WHERE id = $1::uuid")
            .bind(id)
            .fetch_one(conn)
            .await?;
    Ok(sealing::open(kek, &secret_aad(id), &nonce, &sealed).and_then(|p| String::from_utf8(p).ok()))
}
