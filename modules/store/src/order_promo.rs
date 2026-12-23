//! The promo code of an order: the code read for a cart with its uses, and what is kept with the order.

use opsapi::Error;
use sqlx::{PgConnection, PgExecutor};

use crate::promo_codes::code_of;
use crate::promo_rule::{self, ListLine, Priced, PromoCode, Refusal, SmallestSum};
use crate::service::{internal, Service};

/// Written with the order and never changed: a later edit of the code changes no order. `taken_off` is
/// the sum over the lines of quantity times `list_price` less `store.order_lines.unit_price`.
pub(crate) const ORDER_PROMO_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_promo_codes (
	order_id  text    CONSTRAINT order_promo_codes_pkey PRIMARY KEY REFERENCES store.orders (id),
	code      text    NOT NULL REFERENCES store.promo_codes (code),
	percent   integer NOT NULL CHECK (percent BETWEEN 1 AND 90),
	taken_off bigint  NOT NULL CHECK (taken_off > 0)
);

CREATE TABLE IF NOT EXISTS store.order_line_list_prices (
	order_id   text    NOT NULL REFERENCES store.order_promo_codes (order_id),
	idx        integer NOT NULL,
	list_price bigint  NOT NULL CHECK (list_price >= 0),
	CONSTRAINT order_line_list_prices_pkey PRIMARY KEY (order_id, idx),
	CONSTRAINT order_line_list_prices_line_fkey FOREIGN KEY (order_id, idx) REFERENCES store.order_lines (order_id, idx)
);
"#;

/// `promo_code_uses` alone says which orders use a code up. `read_promo_code` answers no row for an
/// unknown code. `other_uses` leaves out the unpaid orders of `p_user` and stops at the limit.
pub(crate) const ORDER_PROMO_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.promo_code_uses(p_code text)
RETURNS TABLE (order_id text, user_id text, state text)
LANGUAGE sql STABLE AS $fn$
	SELECT o.id, o.user_id, o.state
	  FROM store.order_promo_codes u JOIN store.orders o ON o.id = u.order_id
	 WHERE u.code = p_code AND o.state <> 'cancelled'
$fn$;

CREATE OR REPLACE FUNCTION store.read_promo_code(
	p_code text, p_products text[], p_user text, p_lock boolean
) RETURNS TABLE (
	percent integer, in_force boolean, smallest_sum bigint, currency text, covered text[],
	max_uses bigint, once_per_account boolean, other_uses bigint, own_unpaid bigint, own_kept boolean
)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_code store.promo_codes%ROWTYPE;
	v_now  timestamptz;
BEGIN
	-- The lock is a statement of its own: the next ones then see what was committed while it waited.
	IF p_lock THEN
		PERFORM 1 FROM store.promo_codes c WHERE c.code = p_code FOR NO KEY UPDATE;
	END IF;
	SELECT c.* INTO v_code FROM store.promo_codes c WHERE c.code = p_code;
	IF NOT FOUND THEN
		RETURN;
	END IF;
	v_now := clock_timestamp();
	RETURN QUERY SELECT
		v_code.percent,
		v_code.active AND v_now >= COALESCE(v_code.starts_at, '-infinity')
		              AND v_now < COALESCE(v_code.ends_at, 'infinity'),
		v_code.smallest_sum,
		v_code.currency,
		CASE WHEN NOT v_code.all_products THEN ARRAY(
			SELECT n.product_id FROM store.promo_code_products n
			 WHERE n.code = p_code AND n.product_id = ANY (p_products)) END,
		v_code.max_uses,
		v_code.once_per_account,
		(SELECT count(*) FROM (
			SELECT 1 FROM store.promo_code_uses(p_code) u
			 WHERE NOT (u.state = 'pending' AND u.user_id IS NOT DISTINCT FROM p_user)
			 LIMIT COALESCE(v_code.max_uses, 0)) counted),
		(SELECT count(*) FROM store.promo_code_uses(p_code) u WHERE u.user_id = p_user AND u.state = 'pending'),
		EXISTS (SELECT 1 FROM store.promo_code_uses(p_code) u WHERE u.user_id = p_user AND u.state <> 'pending');
END
$fn$;
"#;

const READ_SQL: &str = "\
SELECT percent, in_force, smallest_sum, currency, covered, max_uses, once_per_account, other_uses, own_unpaid, own_kept \
  FROM store.read_promo_code($1, $2, $3, $4)";

const STORE_SQL: &str = "\
WITH kept AS ( \
  INSERT INTO store.order_promo_codes (order_id, code, percent, taken_off) VALUES ($1, $2, $3, $4) \
) \
INSERT INTO store.order_line_list_prices (order_id, idx, list_price) \
SELECT $1, l.at - 1, l.list_price FROM unnest($5::bigint[]) WITH ORDINALITY AS l(list_price, at)";

#[derive(sqlx::FromRow)]
struct CodeRow {
    percent: i32,
    in_force: bool,
    smallest_sum: Option<i64>,
    currency: Option<String>,
    covered: Option<Vec<String>>,
    max_uses: Option<i64>,
    once_per_account: bool,
    other_uses: i64,
    own_unpaid: i64,
    own_kept: bool,
}

impl CodeRow {
    fn refusal(&self) -> Option<Refusal> {
        let full = |uses: i64| self.max_uses.is_some_and(|most| uses >= most);
        if !self.in_force {
            Some(Refusal::NotValid)
        } else if self.once_per_account && self.own_kept {
            Some(Refusal::AlreadyUsed)
        } else if full(self.other_uses) {
            Some(Refusal::NotValid)
        } else if self.own_unpaid > 0 && (self.once_per_account || full(self.other_uses + self.own_unpaid)) {
            Some(Refusal::HeldByOwnOrder)
        } else {
            None
        }
    }
}

async fn read(
    on: impl PgExecutor<'_>,
    typed: &str,
    products: &[String],
    user: Option<&str>,
    lock: bool,
) -> Result<Result<PromoCode, Refusal>, Error> {
    let Some(code) = code_of(typed) else {
        return Ok(Err(Refusal::NotValid));
    };
    let row: Option<CodeRow> = sqlx::query_as(READ_SQL)
        .bind(&code)
        .bind(products)
        .bind(user)
        .bind(lock)
        .fetch_optional(on)
        .await
        .map_err(internal)?;
    let Some(row) = row else {
        return Ok(Err(Refusal::NotValid));
    };
    if let Some(refusal) = row.refusal() {
        return Ok(Err(refusal));
    }
    let smallest_sum = row.smallest_sum.zip(row.currency);
    Ok(Ok(PromoCode {
        code,
        percent: row.percent,
        smallest_sum: smallest_sum.map(|(amount, currency)| SmallestSum { amount, currency }),
        covered: row.covered,
    }))
}

/// The code for a checkout of `user`. Its row stays locked until the transaction ends, so no other
/// checkout adds a use before this order is written. Call it with the products locked.
#[cfg_attr(not(test), expect(dead_code, reason = "the checkout with a code (SWG-867) calls it"))]
pub(crate) async fn lock_on(
    conn: &mut PgConnection,
    typed: &str,
    products: &[String],
    user: &str,
) -> Result<Result<PromoCode, Refusal>, Error> {
    read(conn, typed, products, Some(user), true).await
}

/// Keeps the code and the list prices of an order whose lines are written, `priced` in their order.
#[cfg_attr(not(test), expect(dead_code, reason = "the checkout with a code (SWG-867) calls it"))]
pub(crate) async fn store_on(
    conn: &mut PgConnection,
    order_id: &str,
    code: &PromoCode,
    priced: &Priced,
) -> Result<(), Error> {
    sqlx::query(STORE_SQL)
        .bind(order_id)
        .bind(&code.code)
        .bind(code.percent)
        .bind(priced.taken_off)
        .bind(priced.lines.iter().map(|l| l.list_price).collect::<Vec<_>>())
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

impl Service {
    /// The code for a quote: it takes no lock and speaks of no account.
    #[cfg_attr(not(test), expect(dead_code, reason = "the quote (SWG-866) calls it"))]
    pub(crate) async fn read_promo_code(
        &self,
        typed: &str,
        products: &[String],
    ) -> Result<Result<PromoCode, Refusal>, Error> {
        read(&self.pool, typed, products, None, false).await
    }

    /// [`promo_rule::price`] with this store's smallest payable amount.
    #[cfg_attr(not(test), expect(dead_code, reason = "the quote (SWG-866) calls it"))]
    pub(crate) fn price_with_code(
        &self,
        lines: &[ListLine<'_>],
        currency: &str,
        code: &PromoCode,
        delivery: Option<i64>,
    ) -> Result<Priced, Refusal> {
        promo_rule::price(lines, currency, code, delivery, self.smallest_payable)
    }
}

#[cfg(test)]
#[path = "order_promo_tests.rs"]
mod tests;
