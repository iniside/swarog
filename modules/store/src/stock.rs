use std::collections::HashSet;
use std::time::Duration;

use opsapi::Error;
use sqlx::PgConnection;
use storeapi::{CartLine, StockLevel, MAX_CART_LINES, MAX_FEED_BATCH, MAX_LINE_QUANTITY, SOURCE_OWN};

use crate::catalog::{check_external_ref, check_feed_source};
use crate::service::{db_code, internal, Service};

/// Byte cap on a reservation hold id (the order id that owns the reservation).
pub(crate) const MAX_HOLD_ID_BYTES: usize = 128;

const APPLY_LEVELS_SQL: &str = "\
WITH input AS ( \
  SELECT * FROM unnest($2::text[], $3::bigint[], $4::bigint[]) AS t(external_ref, level, source_rev) \
) \
INSERT INTO store.stock_levels AS cur (product_id, level, source_rev) \
SELECT p.id, i.level, i.source_rev \
  FROM input i \
  JOIN store.products p \
    ON p.source = $1 AND p.external_ref = i.external_ref AND p.retired_at IS NULL \
ON CONFLICT (product_id) DO UPDATE \
   SET level = EXCLUDED.level, source_rev = EXCLUDED.source_rev, updated_at = now() \
 WHERE cur.source_rev < EXCLUDED.source_rev \
RETURNING cur.product_id";

const LOCK_OWN_PRODUCT_SQL: &str = "\
SELECT id FROM store.products WHERE source = $2 AND external_ref = $1 AND retired_at IS NULL \
   FOR NO KEY UPDATE";

const SET_OWN_LEVEL_SQL: &str = "\
INSERT INTO store.stock_levels AS cur (product_id, level, source_rev) VALUES ($1, $2, 1) \
ON CONFLICT (product_id) DO UPDATE \
   SET level = EXCLUDED.level, source_rev = cur.source_rev + 1, updated_at = now()";

pub(crate) fn check_levels(source: &str, levels: &[StockLevel]) -> Result<(), Error> {
    check_feed_source(source)?;
    if levels.len() > MAX_FEED_BATCH {
        return Err(Error::invalid(format!("at most {MAX_FEED_BATCH} levels per call")));
    }
    let mut seen = HashSet::new();
    for l in levels {
        check_external_ref(&l.external_ref)?;
        if !seen.insert(l.external_ref.as_str()) {
            return Err(Error::invalid(format!(
                "external_ref {:?} appears twice",
                l.external_ref
            )));
        }
        if l.level < 0 {
            return Err(Error::invalid("level must not be negative"));
        }
    }
    Ok(())
}

impl Service {
    /// Applies each feeder level whose `source_rev` is newer than the stored one; an equal
    /// or older one, and one for an unknown or retired reference, is ignored. Returns the
    /// ids of the products whose level this call applied.
    pub async fn apply_levels_on(
        &self,
        conn: &mut PgConnection,
        source: &str,
        levels: &[StockLevel],
    ) -> Result<Vec<String>, Error> {
        check_levels(source, levels)?;
        if levels.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query_scalar(APPLY_LEVELS_SQL)
            .bind(source)
            .bind(levels.iter().map(|l| l.external_ref.clone()).collect::<Vec<_>>())
            .bind(levels.iter().map(|l| l.level).collect::<Vec<_>>())
            .bind(levels.iter().map(|l| l.source_rev).collect::<Vec<_>>())
            .fetch_all(&mut *conn)
            .await
            .map_err(internal)
    }

    /// Sets an `own` product's level as the operator enters it; each write bumps its
    /// `source_rev`. An unknown or retired reference is `Status::NotFound`.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no caller outside the tests until the operator surface of step 10a"
        )
    )]
    pub async fn set_own_level(&self, external_ref: String, level: i64) -> Result<(), Error> {
        check_external_ref(&external_ref)?;
        if level < 0 {
            return Err(Error::invalid("level must not be negative"));
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        let product: Option<String> = sqlx::query_scalar(LOCK_OWN_PRODUCT_SQL)
            .bind(&external_ref)
            .bind(SOURCE_OWN)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(product) = product else {
            return Err(Error::not_found("no such own product"));
        };
        sqlx::query(SET_OWN_LEVEL_SQL)
            .bind(&product)
            .bind(level)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// Reserves `lines` under `hold_id` until `ttl` from now, on the caller's
    /// connection (the checkout's transaction). An unknown product is `Status::NotFound`;
    /// a retired one, too little available stock, or a hold that already reserved is
    /// `Status::Conflict`.
    pub async fn reserve_on(
        &self,
        conn: &mut PgConnection,
        hold_id: &str,
        lines: &[CartLine],
        ttl: Duration,
    ) -> Result<(), Error> {
        if hold_id.is_empty() || hold_id.len() > MAX_HOLD_ID_BYTES {
            return Err(Error::invalid(format!("hold id must be 1..={MAX_HOLD_ID_BYTES} bytes")));
        }
        if lines.is_empty() || lines.len() > MAX_CART_LINES {
            return Err(Error::invalid(format!(
                "a reservation holds 1..={MAX_CART_LINES} lines"
            )));
        }
        if let Some(l) = lines.iter().find(|l| !(1..=MAX_LINE_QUANTITY).contains(&l.quantity)) {
            return Err(Error::invalid(format!(
                "quantity {} is outside 1..={MAX_LINE_QUANTITY}",
                l.quantity
            )));
        }
        let outcome: String = sqlx::query_scalar("SELECT store.reserve($1, $2, $3, $4)")
            .bind(hold_id)
            .bind(lines.iter().map(|l| l.product_id.clone()).collect::<Vec<_>>())
            .bind(lines.iter().map(|l| l.quantity).collect::<Vec<_>>())
            .bind(ttl.as_secs_f64())
            .fetch_one(&mut *conn)
            .await
            .map_err(|e| match db_code(&e) {
                Some((code, _)) if code == "23505" => Error::conflict("the hold already reserved stock"),
                _ => internal(e),
            })?;
        match outcome.split_once(':') {
            None if outcome == "ok" => Ok(()),
            Some(("unknown", id)) => Err(Error::not_found(format!("no such product {id}"))),
            Some(("retired", id)) => Err(Error::conflict(format!("product {id} is off sale"))),
            Some(("short", id)) => Err(Error::conflict(format!("not enough stock of product {id}"))),
            _ => Err(internal(format!("store.reserve answered {outcome:?}"))),
        }
    }
}
