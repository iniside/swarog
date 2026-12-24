//! The delivery of an order: chosen and priced in the checkout's transaction, kept with the order.

use opsapi::Error;
use sqlx::PgConnection;

use crate::delivery::method_of;
use crate::service::internal;

/// `price` is what the order pays for delivery, 0 when it is free; `store.orders.total` includes it.
pub(crate) const ORDER_DELIVERY_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_deliveries (
	order_id   text   CONSTRAINT order_deliveries_pkey PRIMARY KEY REFERENCES store.orders (id),
	method_key text   NOT NULL CHECK (octet_length(method_key) BETWEEN 1 AND 32),
	name_pl    text   NOT NULL CHECK (octet_length(name_pl) BETWEEN 1 AND 80),
	name_en    text   NOT NULL CHECK (octet_length(name_en) BETWEEN 1 AND 80),
	price      bigint NOT NULL CHECK (price BETWEEN 0 AND 1000000000),
	erp_ref    text   CHECK (octet_length(erp_ref) BETWEEN 1 AND 128)
);
"#;

/// The kind of the order's method when the order was made. A delivery without a row is by courier.
pub(crate) const ORDER_DELIVERY_KIND_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_delivery_kinds (
	order_id text CONSTRAINT order_delivery_kinds_pkey PRIMARY KEY
		REFERENCES store.order_deliveries (order_id) ON DELETE CASCADE,
	kind     text NOT NULL
);
"#;

const METHOD_SQL: &str = "\
SELECT m.key, m.name_pl, m.name_en, m.price, m.currency, m.free_from, m.estimated_days, k.kind, m.erp_ref, m.active, \
       v.rate_bp \
  FROM store.delivery_methods m LEFT JOIN store.delivery_method_kinds k ON k.method_key = m.key \
  LEFT JOIN store.delivery_method_vat_rates v ON v.method_key = m.key WHERE m.key = $1";

const OFFERED_SQL: &str = "SELECT EXISTS (SELECT 1 FROM store.delivery_methods WHERE active AND currency = $1)";

const INSERT_SQL: &str = "\
WITH delivery AS ( \
  INSERT INTO store.order_deliveries (order_id, method_key, name_pl, name_en, price, erp_ref) \
  VALUES ($1, $2, $3, $4, $5, $6) \
), rated AS ( \
  INSERT INTO store.order_delivery_vat_rates (order_id, rate_bp) SELECT $1, $8::int WHERE $8::int IS NOT NULL \
) \
INSERT INTO store.order_delivery_kinds (order_id, kind) SELECT $1, $7::text WHERE $7::text IS NOT NULL";

const PAID_PART_SQL: &str =
    "SELECT method_key, name_pl, price, erp_ref FROM store.order_deliveries WHERE order_id = $1";

type ChosenRow = (
    String,
    String,
    String,
    i64,
    String,
    Option<i64>,
    i32,
    Option<String>,
    Option<String>,
    bool,
    Option<i32>,
);

pub(crate) struct OrderDelivery {
    key: String,
    name_pl: String,
    name_en: String,
    pub(crate) price: i64,
    erp_ref: Option<String>,
    kind: Option<String>,
    vat_rate_bp: Option<i32>,
}

/// The delivery of a new order whose lines, in `currency`, sum to `lines_total`. `None` only when no
/// method was named and none is on in the currency.
pub(crate) async fn choose_on(
    conn: &mut PgConnection,
    method: Option<&str>,
    currency: &str,
    lines_total: i64,
) -> Result<Option<OrderDelivery>, Error> {
    let Some(key) = method else {
        let offered: bool = sqlx::query_scalar(OFFERED_SQL)
            .bind(currency)
            .fetch_one(conn)
            .await
            .map_err(internal)?;
        return if offered {
            Err(Error::invalid("the order needs a delivery method"))
        } else {
            Ok(None)
        };
    };
    let row: Option<ChosenRow> = sqlx::query_as(METHOD_SQL)
        .bind(key)
        .fetch_optional(conn)
        .await
        .map_err(internal)?;
    let Some((key, name_pl, name_en, price, method_currency, free_from, days, kind, erp_ref, active, vat_rate_bp)) =
        row
    else {
        return Err(Error::not_found("no such delivery method"));
    };
    if !active {
        return Err(Error::conflict(format!("delivery method {key} is off")));
    }
    if method_currency != currency {
        return Err(Error::invalid(
            "the delivery method is in another currency than the cart",
        ));
    }
    let method = method_of((
        key.clone(),
        name_pl.clone(),
        name_en.clone(),
        price,
        method_currency,
        free_from,
        days,
        kind,
    ));
    let Some(method) = method else {
        return Err(Error::conflict(format!(
            "delivery method {key} is not offered by this store"
        )));
    };
    Ok(Some(OrderDelivery {
        key,
        name_pl,
        name_en,
        price: method.price_for(lines_total),
        erp_ref,
        kind: method.kind,
        vat_rate_bp,
    }))
}

pub(crate) async fn store_on(conn: &mut PgConnection, order_id: &str, delivery: &OrderDelivery) -> Result<(), Error> {
    sqlx::query(INSERT_SQL)
        .bind(order_id)
        .bind(&delivery.key)
        .bind(&delivery.name_pl)
        .bind(&delivery.name_en)
        .bind(delivery.price)
        .bind(&delivery.erp_ref)
        .bind(&delivery.kind)
        .bind(delivery.vat_rate_bp)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

pub(crate) async fn paid_part_on(
    conn: &mut PgConnection,
    order_id: &str,
) -> Result<Option<storeevents::Delivery>, Error> {
    let row: Option<(String, String, i64, Option<String>)> = sqlx::query_as(PAID_PART_SQL)
        .bind(order_id)
        .fetch_optional(conn)
        .await
        .map_err(internal)?;
    Ok(row.map(|(key, title, price, erp_ref)| storeevents::Delivery {
        key,
        title,
        price,
        erp_ref,
    }))
}

#[cfg(test)]
#[path = "order_delivery_tests.rs"]
pub(crate) mod tests;
