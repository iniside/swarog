//! The products of a cart as an order takes them: one source, one currency, all on sale. The checkout and a request
//! for approval read them here.

use std::collections::{BTreeSet, HashMap};

use opsapi::Error;
use sqlx::PgConnection;
use storeapi::{CartLine, CHECKOUT_TOTAL_CHANGED};

use crate::catalog::on_sale;
use crate::promo_rule::ListLine;
use crate::service::internal;

macro_rules! products_sql {
    ($lock:literal) => {
        concat!(
            "SELECT p.id, p.source, p.kind, p.external_ref, p.title, o.price, o.currency, ",
            on_sale!(),
            " AS on_sale, d.vat_rate_bp FROM store.products p JOIN store.offers o ON o.product_id = p.id \
               LEFT JOIN store.product_details d ON d.product_id = p.id \
              WHERE p.id = ANY ($1) ORDER BY p.id",
            $lock
        )
    };
}

const READ_SQL: &str = products_sql!("");
const LOCK_SQL: &str = products_sql!(" FOR NO KEY UPDATE OF p");

#[derive(sqlx::FromRow)]
pub(crate) struct CartProduct {
    pub(crate) id: String,
    pub(crate) source: String,
    pub(crate) kind: String,
    pub(crate) external_ref: String,
    pub(crate) title: String,
    price: i64,
    currency: String,
    pub(crate) on_sale: bool,
    pub(crate) vat_rate_bp: Option<i32>,
}

/// The products the lines name, each once, sorted.
pub(crate) fn product_ids(lines: &[CartLine]) -> Vec<String> {
    let ids: BTreeSet<&String> = lines.iter().map(|l| &l.product_id).collect();
    ids.into_iter().cloned().collect()
}

/// Locks the products in the order of their ids, as `store.reserve` does.
pub(crate) async fn lock_on(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<CartProduct>, Error> {
    fetch(conn, LOCK_SQL, ids).await
}

pub(crate) async fn read_on(conn: &mut PgConnection, ids: &[String]) -> Result<Vec<CartProduct>, Error> {
    fetch(conn, READ_SQL, ids).await
}

async fn fetch(conn: &mut PgConnection, sql: &'static str, ids: &[String]) -> Result<Vec<CartProduct>, Error> {
    sqlx::query_as(sql).bind(ids).fetch_all(conn).await.map_err(internal)
}

/// A cart one order can hold. Whether its goods are in stock is not looked at.
pub(crate) struct OrderableCart<'a> {
    pub(crate) source: &'a str,
    pub(crate) currency: &'a str,
    /// The product of each line.
    pub(crate) rows: Vec<&'a CartProduct>,
    /// The lines at the public prices.
    pub(crate) listed: Vec<ListLine<'a>>,
}

impl<'a> OrderableCart<'a> {
    pub(crate) fn of(lines: &[CartLine], products: &'a [CartProduct]) -> Result<OrderableCart<'a>, Error> {
        let by_id: HashMap<&str, &'a CartProduct> = products.iter().map(|p| (p.id.as_str(), p)).collect();
        let mut rows = Vec::with_capacity(lines.len());
        for line in lines {
            let Some(row) = by_id.get(line.product_id.as_str()) else {
                return Err(Error::not_found(format!("no such product {}", line.product_id)));
            };
            rows.push(*row);
        }
        let Some(first) = products.first() else {
            return Err(Error::invalid("a cart holds at least one line"));
        };
        if products.iter().any(|p| p.source != first.source) {
            return Err(Error::invalid("a cart holds products of one source only"));
        }
        if products.iter().any(|p| p.currency != first.currency) {
            return Err(Error::invalid("a cart's offers must share one currency"));
        }
        if let Some(p) = products.iter().find(|p| !p.on_sale) {
            return Err(Error::conflict(format!("product {} is off sale", p.id)));
        }
        let of_lines = rows.iter().zip(lines);
        let listed = of_lines.map(|(row, line)| ListLine {
            product_id: &row.id,
            quantity: line.quantity,
            list_price: row.price,
        });
        Ok(OrderableCart {
            source: &first.source,
            currency: &first.currency,
            listed: listed.collect(),
            rows,
        })
    }
}

/// Refuses a `total` that is not the one the customer was shown.
pub(crate) fn check_shown(shown: Option<i64>, total: i64) -> Result<(), Error> {
    if shown.is_some_and(|shown| shown != total) {
        return Err(Error::conflict(format!(
            "{CHECKOUT_TOTAL_CHANGED}: the total is not the one the customer was shown"
        )));
    }
    Ok(())
}
