//! Which extras a customer can add to a product.

use opsapi::Error;
use storeapi::LocalText;

use crate::service::{internal, Service};

/// Whether `store.extra_offers e` is for `store.products p` with `store.product_details d`, on or off and in any
/// currency. An offer without an ERP product is not for goods of the ERP: its order could not name the extra.
macro_rules! extra_applies {
    () => {
        "((e.erp_ref IS NOT NULL OR p.source <> 'erp') AND CASE e.applies_to \
            WHEN 'all' THEN true \
            WHEN 'categories' THEN EXISTS (SELECT 1 FROM store.extra_offer_categories ec \
                                            WHERE ec.offer_key = e.key AND ec.category_id = d.category_id) \
            WHEN 'products' THEN EXISTS (SELECT 1 FROM store.extra_offer_products ep \
                                          WHERE ep.offer_key = e.key AND ep.product_id = p.id) \
            ELSE false END)"
    };
}

const FOR_PRODUCTS_SQL: &str = concat!(
    "SELECT p.id AS product_id, e.key, e.name_pl, e.name_en, e.text_pl, e.text_en, e.price, e.currency, \
            e.vat_rate_bp, e.text_max, e.no_return \
       FROM store.products p JOIN store.offers o ON o.product_id = p.id \
       LEFT JOIN store.product_details d ON d.product_id = p.id \
       JOIN store.extra_offers e ON e.active AND e.currency = o.currency \
      WHERE p.id = ANY ($1) AND ",
    extra_applies!(),
    " ORDER BY p.id, e.price, e.key"
);

/// An extra that is on, for one product it can be added to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExtraFor {
    pub(crate) product_id: String,
    pub(crate) key: String,
    pub(crate) names: LocalText,
    pub(crate) texts: LocalText,
    /// For one piece, in `currency`.
    pub(crate) price: i64,
    pub(crate) currency: String,
    pub(crate) vat_rate_bp: i32,
    /// The most characters of the customer's text; `None` takes no text.
    pub(crate) text_max: Option<i32>,
    pub(crate) no_return: bool,
}

#[derive(sqlx::FromRow)]
struct ExtraRow {
    product_id: String,
    key: String,
    name_pl: String,
    name_en: String,
    text_pl: String,
    text_en: String,
    price: i64,
    currency: String,
    vat_rate_bp: i32,
    text_max: Option<i32>,
    no_return: bool,
}

fn both(pl: String, en: String) -> LocalText {
    LocalText {
        pl: Some(pl),
        en: Some(en),
    }
}

impl Service {
    /// The extras that are on, apply to one of the products and are in its currency: by product, price and key.
    pub(crate) async fn extras_for(&self, product_ids: &[String]) -> Result<Vec<ExtraFor>, Error> {
        let rows: Vec<ExtraRow> = sqlx::query_as(FOR_PRODUCTS_SQL)
            .bind(product_ids)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let extra = |r: ExtraRow| ExtraFor {
            product_id: r.product_id,
            key: r.key,
            names: both(r.name_pl, r.name_en),
            texts: both(r.text_pl, r.text_en),
            price: r.price,
            currency: r.currency,
            vat_rate_bp: r.vat_rate_bp,
            text_max: r.text_max,
            no_return: r.no_return,
        };
        Ok(rows.into_iter().map(extra).collect())
    }
}
