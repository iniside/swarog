//! The product sets of an order: what is kept with it. [`crate::order_read`] reads it.

use opsapi::Error;
use sqlx::PgConnection;

use crate::cart_rule::PaidPieces;
use crate::service::internal;
use crate::set_rule::AppliedSet;

/// Written with the order and never changed: a later edit of a set changes no order. `set_id` has no foreign
/// key to the set, whose check would lock the set's row in a checkout. `taken_off` is the sum over the
/// order's lines in the set of quantity times what the set took off a piece; it is 0 when a code took a
/// piece out of the set and the others give nothing. `order_line_sets.list_price` is the price before the set.
pub(crate) const ORDER_SET_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_sets (
	order_id  text    NOT NULL REFERENCES store.orders (id),
	set_id    text    NOT NULL,
	name_pl   text    NOT NULL,
	name_en   text    NOT NULL,
	percent   integer NOT NULL CHECK (percent BETWEEN 1 AND 50),
	times     bigint  NOT NULL CHECK (times > 0),
	taken_off bigint  NOT NULL CHECK (taken_off >= 0),
	CONSTRAINT order_sets_pkey PRIMARY KEY (order_id, set_id)
);

CREATE TABLE IF NOT EXISTS store.order_line_sets (
	order_id   text    NOT NULL,
	idx        integer NOT NULL,
	set_id     text    NOT NULL,
	list_price bigint  NOT NULL CHECK (list_price >= 0),
	CONSTRAINT order_line_sets_pkey PRIMARY KEY (order_id, idx),
	CONSTRAINT order_line_sets_line_fkey FOREIGN KEY (order_id, idx) REFERENCES store.order_lines (order_id, idx),
	CONSTRAINT order_line_sets_set_fkey FOREIGN KEY (order_id, set_id) REFERENCES store.order_sets (order_id, set_id)
);
"#;

const STORE_SQL: &str = "\
WITH kept AS ( \
  INSERT INTO store.order_sets (order_id, set_id, name_pl, name_en, percent, times, taken_off) \
  SELECT $1, s.* FROM unnest($2::text[], $3::text[], $4::text[], $5::int[], $6::bigint[], $7::bigint[]) AS s \
) \
INSERT INTO store.order_line_sets (order_id, idx, set_id, list_price) \
SELECT $1, l.* FROM unnest($8::int[], $9::text[], $10::bigint[]) AS l";

/// Keeps the sets of an order whose lines are written, `lines` in their order.
pub(crate) async fn store_on(
    conn: &mut PgConnection,
    order_id: &str,
    sets: &[AppliedSet<'_>],
    lines: &[&PaidPieces],
) -> Result<(), Error> {
    let in_sets = || {
        let numbered = (0i32..).zip(lines);
        numbered.filter_map(|(idx, line)| line.pieces.set.map(|at| (idx, sets[at].set.id.as_str(), line)))
    };
    sqlx::query(STORE_SQL)
        .bind(order_id)
        .bind(sets.iter().map(|s| s.set.id.as_str()).collect::<Vec<_>>())
        .bind(sets.iter().map(|s| s.set.name_pl.as_str()).collect::<Vec<_>>())
        .bind(sets.iter().map(|s| s.set.name_en.as_str()).collect::<Vec<_>>())
        .bind(sets.iter().map(|s| s.set.percent).collect::<Vec<_>>())
        .bind(sets.iter().map(|s| s.times).collect::<Vec<_>>())
        .bind(sets.iter().map(|s| s.taken_off).collect::<Vec<_>>())
        .bind(in_sets().map(|(idx, ..)| idx).collect::<Vec<_>>())
        .bind(in_sets().map(|(_, set_id, _)| set_id).collect::<Vec<_>>())
        .bind(in_sets().map(|(.., line)| line.pieces.list_price).collect::<Vec<_>>())
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}
