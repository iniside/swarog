//! The delivery of an order: chosen and priced in the checkout's transaction, kept with the order.

use opsapi::Error;
use sqlx::PgConnection;
use storeapi::DeliveryMethod;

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

/// The estimated days of the order's method when the order was made. An order of an older store has no row.
pub(crate) const ORDER_DELIVERY_DAYS_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.order_delivery_days (
	order_id       text    CONSTRAINT order_delivery_days_pkey PRIMARY KEY
		REFERENCES store.order_deliveries (order_id) ON DELETE CASCADE,
	estimated_days integer NOT NULL CHECK (estimated_days BETWEEN 0 AND 90)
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
), timed AS ( \
  INSERT INTO store.order_delivery_days (order_id, estimated_days) VALUES ($1, $9) \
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
    pub(crate) method: DeliveryMethod,
    pub(crate) name_pl: String,
    pub(crate) name_en: String,
    erp_ref: Option<String>,
    pub(crate) vat_rate_bp: Option<i32>,
}

impl OrderDelivery {
    /// What it costs with lines that sum to `lines_total`.
    pub(crate) fn price_for(&self, lines_total: i64) -> i64 {
        self.method.price_for(lines_total)
    }
}

/// The delivery of a new order in `currency`. `None` only when no method was named and none is on in the
/// currency.
pub(crate) async fn choose_on(
    conn: &mut PgConnection,
    method: Option<&str>,
    currency: &str,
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
        method,
        name_pl,
        name_en,
        erp_ref,
        vat_rate_bp,
    }))
}

/// `price` is what [`OrderDelivery::price_for`] told for the order.
pub(crate) async fn store_on(
    conn: &mut PgConnection,
    order_id: &str,
    delivery: &OrderDelivery,
    price: i64,
) -> Result<(), Error> {
    sqlx::query(INSERT_SQL)
        .bind(order_id)
        .bind(&delivery.method.key)
        .bind(&delivery.name_pl)
        .bind(&delivery.name_en)
        .bind(price)
        .bind(&delivery.erp_ref)
        .bind(&delivery.method.kind)
        .bind(delivery.vat_rate_bp)
        .bind(delivery.method.estimated_days as i32)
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
