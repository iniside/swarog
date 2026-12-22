use sqlx::PgConnection;

/// How long a price is kept after it stopped applying. A claim looks back at most 31 days from its
/// start and shows for 30, and what follows a deleted period began before it ended, so the record
/// of those days stays complete.
pub(crate) const HISTORY_RETENTION_DAYS: i32 = 400;

/// Most periods one sweep deletes.
pub(crate) const HISTORY_SWEEP_BATCH: i64 = 1000;

/// Joins the claim `store.products p` may show now, at most one row, as `pc`.
macro_rules! current_claim_join {
    () => {
        "LEFT JOIN store.price_claims pc \
           ON pc.product_id = p.id AND pc.starts_at <= now() AND pc.ends_at > now() "
    };
}

pub(crate) use current_claim_join;

/// `price_history` holds one unbroken chain of periods per product, the last one open.
/// `price_claims` holds the reduction a product may announce between `starts_at` and `ends_at`.
pub(crate) const PRICE_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.price_history (
	product_id      text        NOT NULL REFERENCES store.products (id),
	began_at        timestamptz NOT NULL,
	ended_at        timestamptz,
	price           bigint      NOT NULL,
	price_source    text        NOT NULL,
	currency        text        NOT NULL,
	available_from  timestamptz,
	available_until timestamptz,
	on_sale         boolean     NOT NULL,
	at_creation     boolean     NOT NULL,
	CONSTRAINT price_history_pkey PRIMARY KEY (product_id, began_at),
	CONSTRAINT price_history_period_check CHECK (ended_at > began_at)
);

CREATE TABLE IF NOT EXISTS store.price_claims (
	product_id   text        CONSTRAINT price_claims_pkey PRIMARY KEY REFERENCES store.products (id),
	lowest_price bigint      NOT NULL,
	starts_at    timestamptz NOT NULL,
	ends_at      timestamptz NOT NULL
);
"#;

pub(crate) const PRICE_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.record_prices(p_products text[], p_at timestamptz DEFAULT NULL) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_at      timestamptz;
	v_changed text[];
	v_fresh   text[];
BEGIN
	PERFORM 1 FROM store.products p WHERE p.id = ANY (p_products) ORDER BY p.id FOR NO KEY UPDATE;
	-- now() is the transaction's start, which may lie before a period the lock's last holder began.
	v_at := COALESCE(p_at, clock_timestamp());

	SELECT array_agg(p.id) INTO v_changed
	  FROM store.products p
	  JOIN store.offers o ON o.product_id = p.id
	  LEFT JOIN store.price_history h ON h.product_id = p.id AND h.ended_at IS NULL
	 WHERE p.id = ANY (p_products)
	   AND (h.price, h.price_source, h.currency, h.available_from, h.available_until, h.on_sale)
	       IS DISTINCT FROM
	       (o.price, o.price_source, o.currency, o.available_from, o.available_until,
	        o.active AND p.retired_at IS NULL);
	IF v_changed IS NULL THEN
		RETURN;
	END IF;

	-- A clock that stepped back still leaves periods that run forward.
	UPDATE store.price_history h SET ended_at = GREATEST(v_at, h.began_at + interval '1 microsecond')
	 WHERE h.product_id = ANY (v_changed) AND h.ended_at IS NULL;

	-- created_at defaults to now(), so it equals now() only in the transaction that made the product.
	INSERT INTO store.price_history
	       (product_id, began_at, price, price_source, currency, available_from, available_until, on_sale, at_creation)
	SELECT p.id, COALESCE(h.ended_at, v_at), o.price, o.price_source, o.currency, o.available_from,
	       o.available_until, o.active AND p.retired_at IS NULL, h.ended_at IS NULL AND p.created_at = now()
	  FROM store.products p
	  JOIN store.offers o ON o.product_id = p.id
	 CROSS JOIN LATERAL (SELECT max(e.ended_at) AS ended_at FROM store.price_history e WHERE e.product_id = p.id) h
	 WHERE p.id = ANY (v_changed);

	-- A price that has applied since it was last changed keeps its claim, or its lack of one.
	SELECT array_agg(c.product_id) INTO v_fresh
	  FROM store.price_history c
	 WHERE c.product_id = ANY (v_changed) AND c.ended_at IS NULL
	   AND NOT EXISTS (
	       SELECT 1 FROM store.price_history h
	        WHERE h.product_id = c.product_id AND h.ended_at IS NOT NULL AND h.on_sale
	          AND GREATEST(h.began_at, h.available_from) < LEAST(h.ended_at, h.available_until)
	          AND h.began_at > COALESCE((SELECT max(d.began_at) FROM store.price_history d
	                                      WHERE d.product_id = c.product_id
	                                        AND (d.price, d.currency) <> (c.price, c.currency)), '-infinity'));

	DELETE FROM store.price_claims k WHERE k.product_id = ANY (v_fresh);

	-- The period runs from the start of the 30th calendar day before the reduction to the reduction.
	-- A price in another currency inside it cannot be compared, so it leaves no claim.
	INSERT INTO store.price_claims (product_id, lowest_price, starts_at, ends_at)
	SELECT c.product_id, l.price, s.starts_at, s.starts_at + interval '720 hours'
	  FROM store.price_history c
	 CROSS JOIN LATERAL (SELECT GREATEST(c.began_at, c.available_from) AS starts_at) s
	 CROSS JOIN LATERAL (
	       SELECT (date_trunc('day', s.starts_at AT TIME ZONE 'Europe/Warsaw') - interval '30 days')
	              AT TIME ZONE 'Europe/Warsaw' AS since) w
	 CROSS JOIN LATERAL (
	       SELECT min(h.price) AS price, bool_and(h.currency = c.currency) AS comparable
	         FROM store.price_history h
	        WHERE h.product_id = c.product_id AND h.ended_at IS NOT NULL AND h.on_sale
	          AND GREATEST(h.began_at, h.available_from, w.since) < LEAST(h.ended_at, h.available_until)) l
	 WHERE c.product_id = ANY (v_fresh) AND c.ended_at IS NULL
	   AND c.on_sale AND (c.available_until IS NULL OR c.available_until > s.starts_at)
	   AND c.price > 0 AND c.price < l.price AND l.comparable
	   AND EXISTS (SELECT 1 FROM store.price_history k
	                WHERE k.product_id = c.product_id AND (k.at_creation OR k.began_at <= w.since));
END
$fn$;

CREATE OR REPLACE FUNCTION store.retire_product(
	p_source text, p_external_ref text, p_at timestamptz DEFAULT NULL
) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_id text;
BEGIN
	UPDATE store.products SET retired_at = now(), updated_at = now()
	 WHERE source = p_source AND external_ref = p_external_ref AND retired_at IS NULL
	RETURNING id INTO v_id;
	IF FOUND THEN
		PERFORM store.record_prices(ARRAY[v_id], p_at);
	END IF;
END
$fn$;
"#;

/// Deletes one batch of the periods that ended longest ago, past `HISTORY_RETENTION_DAYS`.
pub(crate) async fn sweep_history_on(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(
        "WITH old AS ( \
           SELECT ctid FROM store.price_history \
            WHERE ended_at < now() - make_interval(days => $1) \
            ORDER BY ended_at LIMIT $2 FOR UPDATE SKIP LOCKED \
         ) \
         DELETE FROM store.price_history h USING old WHERE h.ctid = old.ctid",
    )
    .bind(HISTORY_RETENTION_DAYS)
    .bind(HISTORY_SWEEP_BATCH)
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "price_reads_tests.rs"]
mod reads_tests;
#[cfg(test)]
#[path = "price_tests.rs"]
mod tests;
