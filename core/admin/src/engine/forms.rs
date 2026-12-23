//! The `admin.forms` store: minting form instances, claiming them and click rows, and
//! settling or releasing a claim. Every time comparison runs on Postgres `now()`.

use controlplane::EntityRef;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use super::actions::{Claimant, FormRow, StoredSpec, CLAIM_WINDOW, CLICK_REPEAT_WINDOW, FORM_TTL};
use crate::sweep::BATCH;

/// The row columns every statement returns, timestamps as epoch microseconds.
const COLUMNS: &str = "id, login, module, action, contribution, entity_kind, entity_id, item, spec::text AS spec, \
     generation, incarnation, \
     (extract(epoch FROM claimed_at) * 1000000)::bigint AS claimed_us, \
     (extract(epoch FROM consumed_at) * 1000000)::bigint AS consumed_us, \
     (extract(epoch FROM expires_at) * 1000000)::bigint AS expires_us";

fn decode(row: &PgRow) -> anyhow::Result<FormRow> {
    let kind: Option<String> = row.try_get("entity_kind")?;
    let id: Option<String> = row.try_get("entity_id")?;
    let spec: String = row.try_get("spec")?;
    let (item, items) = split_items(row.try_get("item")?);
    Ok(FormRow {
        id: row.try_get("id")?,
        login: row.try_get("login")?,
        module: row.try_get("module")?,
        action: row.try_get("action")?,
        contribution: row.try_get("contribution")?,
        entity: kind.zip(id).map(|(kind, id)| EntityRef { kind, id }),
        item,
        items,
        spec: serde_json::from_str(&spec)?,
        generation: row.try_get("generation")?,
        incarnation: row.try_get("incarnation")?,
        claimed_at: row.try_get("claimed_us")?,
        consumed_at: row.try_get("consumed_us")?,
        expires_at: row.try_get("expires_us")?,
    })
}

// An item has no control characters (`validate_item`), so a newline ends each element of
// a stored set, and a stored value without one is a single item.
fn stored_item(item: Option<&str>, items: &[String]) -> Option<String> {
    if items.is_empty() {
        return item.map(str::to_string);
    }
    Some(items.iter().map(|i| format!("{i}\n")).collect())
}

fn split_items(stored: Option<String>) -> (Option<String>, Vec<String>) {
    match stored {
        Some(set) if set.contains('\n') => (None, set.split_terminator('\n').map(str::to_string).collect()),
        single => (single, Vec::new()),
    }
}

/// Deletes up to [`BATCH`] expired rows and returns how many, leaving a row claimed within
/// [`CLAIM_WINDOW`], whose settle must find it, and a row another transaction has locked.
/// Best-effort: a failure is logged and counts as none.
pub(crate) async fn prune(pool: &PgPool) -> u64 {
    let sql = format!(
        "DELETE FROM admin.forms WHERE id = ANY(ARRAY( \
             SELECT id FROM admin.forms WHERE expires_at < now() \
             AND (claimed_at IS NULL OR claimed_at < now() - interval '{} seconds') \
             ORDER BY expires_at LIMIT {BATCH} FOR UPDATE SKIP LOCKED))",
        CLAIM_WINDOW.as_secs()
    );
    match sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await {
        Ok(done) => done.rows_affected(),
        Err(err) => {
            tracing::warn!(%err, "admin forms: expired-row prune failed");
            0
        }
    }
}

/// What a new form instance is bound to.
pub(crate) struct Mint<'a> {
    pub(crate) login: &'a str,
    pub(crate) module: &'a str,
    pub(crate) action: &'a str,
    pub(crate) contribution: Option<&'a str>,
    pub(crate) entity: Option<&'a EntityRef>,
    pub(crate) item: Option<&'a str>,
    /// A `multi` modal's element set; stored in place of `item` when non-empty.
    pub(crate) items: &'a [String],
    pub(crate) spec: &'a StoredSpec,
}

/// Inserts a form instance `<prefix>:<token>` and returns its id.
pub(crate) async fn mint(pool: &PgPool, prefix: &str, m: &Mint<'_>) -> anyhow::Result<String> {
    prune(pool).await;
    let token = crate::new_token();
    let id = format!("{prefix}:{token}");
    let sql = format!(
        "INSERT INTO admin.forms (id, login, module, action, contribution, entity_kind, entity_id, item, spec, \
         incarnation, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9::jsonb, $10, now() + interval '{} seconds')",
        FORM_TTL.as_secs()
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&id)
        .bind(m.login)
        .bind(m.module)
        .bind(m.action)
        .bind(m.contribution)
        .bind(m.entity.map(|e| e.kind.as_str()))
        .bind(m.entity.map(|e| e.id.as_str()))
        .bind(stored_item(m.item, m.items))
        .bind(serde_json::to_string(m.spec)?)
        .bind(&token)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Claims an unexpired, unconsumed, unheld form instance of `who`.
pub(crate) async fn claim_form(pool: &PgPool, id: &str, who: &Claimant) -> anyhow::Result<Option<FormRow>> {
    let sql = format!(
        "UPDATE admin.forms SET claimed_at = now() \
         WHERE id = $1 AND login = $2 AND module = $3 AND action = $4 \
           AND spec->>'kind' <> 'Click' \
           AND expires_at > now() AND consumed_at IS NULL \
           AND (claimed_at IS NULL OR claimed_at < now() - interval '{} seconds') \
         RETURNING {COLUMNS}",
        CLAIM_WINDOW.as_secs()
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(&who.login)
        .bind(&who.module)
        .bind(&who.action)
        .fetch_optional(pool)
        .await?;
    claimed(pool, row).await
}

/// Decodes the row a claim just took. A row that does not decode is released before the
/// error returns, so the 503 it answers does not hold the row for [`CLAIM_WINDOW`].
async fn claimed(pool: &PgPool, row: Option<PgRow>) -> anyhow::Result<Option<FormRow>> {
    let Some(row) = row else { return Ok(None) };
    match decode(&row) {
        Ok(decoded) => Ok(Some(decoded)),
        Err(err) => {
            let id = row.try_get::<String, _>("id");
            let claimed_at = row.try_get::<Option<i64>, _>("claimed_us");
            match (id, claimed_at) {
                (Ok(id), Ok(claimed_at)) => end_claim(pool, &id, claimed_at, false).await,
                (id, claimed_at) => {
                    let (id_err, claimed_err) = (id.err(), claimed_at.err());
                    tracing::warn!(
                        ?id_err,
                        ?claimed_err,
                        "admin forms: an undecodable claimed row could not be released; it is held for the claim window"
                    );
                }
            }
            Err(err)
        }
    }
}

/// The row `id`, if any, and Postgres `now()` in epoch microseconds.
pub(crate) async fn lookup(pool: &PgPool, id: &str) -> anyhow::Result<(Option<FormRow>, i64)> {
    let sql = format!(
        "SELECT (extract(epoch FROM now()) * 1000000)::bigint AS now_us, f.* \
         FROM (SELECT 1) AS one LEFT JOIN (SELECT {COLUMNS} FROM admin.forms WHERE id = $1) AS f ON true"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).fetch_one(pool).await?;
    let now: i64 = row.try_get("now_us")?;
    let found: Option<String> = row.try_get("id")?;
    let form = match found {
        Some(_) => Some(decode(&row)?),
        None => None,
    };
    Ok((form, now))
}

/// Inserts the click row `id`, or only extends its expiry when it exists.
pub(crate) async fn upsert_click(
    pool: &PgPool,
    id: &str,
    who: &Claimant,
    entity: Option<&EntityRef>,
    item: Option<&str>,
) -> anyhow::Result<()> {
    prune(pool).await;
    let sql = format!(
        "INSERT INTO admin.forms (id, login, module, action, entity_kind, entity_id, item, spec, incarnation, \
         expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8::jsonb, $9, now() + interval '{ttl} seconds') \
         ON CONFLICT (id) DO UPDATE SET expires_at = now() + interval '{ttl} seconds'",
        ttl = FORM_TTL.as_secs()
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(&who.login)
        .bind(&who.module)
        .bind(&who.action)
        .bind(entity.map(|e| e.kind.as_str()))
        .bind(entity.map(|e| e.id.as_str()))
        .bind(item)
        .bind(serde_json::to_string(&StoredSpec::Click)?)
        .bind(crate::new_token())
        .execute(pool)
        .await?;
    Ok(())
}

/// Claims the click row `id`: free, abandoned, or consumed longer than
/// [`CLICK_REPEAT_WINDOW`] ago, which takes it over as the next generation.
pub(crate) async fn claim_click(pool: &PgPool, id: &str, who: &Claimant) -> anyhow::Result<Option<FormRow>> {
    let sql = format!(
        "UPDATE admin.forms \
         SET claimed_at = now(), consumed_at = NULL, \
             generation = generation + CASE WHEN consumed_at IS NULL THEN 0 ELSE 1 END \
         WHERE id = $1 AND login = $2 AND module = $3 AND action = $4 \
           AND (claimed_at IS NULL OR claimed_at < now() - interval '{claim} seconds' \
                OR consumed_at IS NOT NULL) \
           AND (consumed_at IS NULL OR consumed_at < now() - interval '{repeat} seconds') \
         RETURNING {COLUMNS}",
        claim = CLAIM_WINDOW.as_secs(),
        repeat = CLICK_REPEAT_WINDOW.as_secs()
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(&who.login)
        .bind(&who.module)
        .bind(&who.action)
        .fetch_optional(pool)
        .await?;
    claimed(pool, row).await
}

/// Ends the claim `row` holds: consumed (kept as a tombstone until it expires) or released.
/// Matches the claim's own `claimed_at`, so it never touches a later takeover. A failure is
/// logged.
pub(crate) async fn settle(pool: &PgPool, row: &FormRow, consumed: bool) {
    end_claim(pool, &row.id, row.claimed_at, consumed).await;
}

/// [`settle`] for the claim of row `id` taken at `claimed_at` (epoch microseconds).
async fn end_claim(pool: &PgPool, id: &str, claimed_at: Option<i64>, consumed: bool) {
    let set = if consumed {
        "consumed_at = now()"
    } else {
        "claimed_at = NULL"
    };
    let sql = format!(
        "UPDATE admin.forms SET {set} \
         WHERE id = $1 AND (extract(epoch FROM claimed_at) * 1000000)::bigint = $2"
    );
    if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(claimed_at)
        .execute(pool)
        .await
    {
        tracing::warn!(%err, %id, consumed, "admin forms: settling a claim failed");
    }
}

#[cfg(test)]
#[path = "forms_tests.rs"]
mod tests;
