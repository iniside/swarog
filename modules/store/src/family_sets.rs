//! The product sets a family's page offers: those in force that a customer can buy whole now, with what a
//! page shows of each product. They are read inside the statement of the family.

use std::collections::BTreeMap;

use opsapi::Error;
use serde::Deserialize;
use storeapi::{AxisValue, CardImage, FamilySet, FamilySetPart, FamilySetProduct, LocalText};

use crate::media_route::path_of;
use crate::promo_rule::unit_price;
use crate::service::internal;

/// The parts of a `WITH` that find the sets of the family in `page k (id, whole)`, at most `$2`. A cart
/// has one source and one currency, so a set is offered in one pair of them: that of the family's product
/// with the lowest id, of the pairs in which every part has a product and one is of the family.
macro_rules! family_sets_parts {
    () => {
        concat!(
            "mine AS ( \
               SELECT m.product_id AS id FROM page k JOIN store.family_members m ON m.family_id = k.id \
               UNION ALL SELECT k.id FROM page k \
             ), named AS MATERIALIZED ( \
               SELECT s.id, s.percent, s.parts, n.part, n.product_id, \
                      n.product_id IN (SELECT mine.id FROM mine WHERE mine.id IS NOT NULL) AS of_family \
                 FROM store.product_sets s JOIN store.product_set_products n ON n.set_id = s.id \
                WHERE s.id IN (SELECT h.set_id FROM store.product_set_products h JOIN mine ON mine.id = h.product_id) \
                  AND ",
            $crate::product_sets::set_is_on!(),
            "), buyable AS MATERIALIZED ( \
               SELECT x.* FROM ( \
                 SELECT p.id, p.source, p.title, o.price, o.currency, store.available(p.id) AS available \
                   FROM (SELECT DISTINCT named.product_id FROM named) i \
                   JOIN store.products p ON p.id = i.product_id JOIN store.offers o ON o.product_id = p.id \
                  WHERE ",
            $crate::catalog::on_sale!(),
            " OFFSET 0) x WHERE x.available > 0 \
             ), offered AS ( \
               SELECT DISTINCT ON (n.percent, n.id) n.id, b.source, b.currency \
                 FROM named n JOIN buyable b ON b.id = n.product_id \
                GROUP BY n.percent, n.id, n.parts, b.source, b.currency \
               HAVING count(DISTINCT n.part) = n.parts AND bool_or(n.of_family) \
                ORDER BY n.percent DESC, n.id, min(n.product_id) FILTER (WHERE n.of_family) LIMIT $2 \
             ), filling AS ( \
               SELECT c.id AS set_id, n.part, b.id, b.title, b.price, b.available, m.axes, \
                      COALESCE(m.family_id, b.id) AS family_id \
                 FROM offered c JOIN named n ON n.id = c.id \
                 JOIN buyable b ON b.id = n.product_id AND b.source = c.source AND b.currency = c.currency \
                 LEFT JOIN store.family_members m ON m.product_id = b.id \
             ), titled AS ( \
               SELECT k.id, f.name, ",
            $crate::shop_texts::shown_name!("pl"),
            " AS name_pl, ",
            $crate::shop_texts::shown_name!("en"),
            " AS name_en \
                 FROM (SELECT DISTINCT filling.family_id AS id FROM filling) k \
                 LEFT JOIN store.families f ON f.id = k.id \
                 LEFT JOIN store.product_details d ON d.product_id = k.id ",
            $crate::shop_texts::shop_texts_join!(),
            ") "
        )
    };
}

/// The sets of [`family_sets_parts`] as one JSON value, NULL when there is none. [`family_sets`] reads it.
macro_rules! family_sets_json {
    () => {
        "(SELECT json_agg(json_build_object( \
                   'id', s.id, 'percent', s.percent, 'currency', c.currency, \
                   'name', json_build_object('pl', s.name_pl, 'en', s.name_en), \
                   'text', json_build_object('pl', s.text_pl, 'en', s.text_en), \
                   'products', (SELECT json_agg(json_build_object( \
                                         'part', x.part, 'product_id', x.id, 'family_id', x.family_id, \
                                         'name', COALESCE(t.name, x.title), \
                                         'names', json_build_object('pl', t.name_pl, 'en', t.name_en), \
                                         'axes', x.axes, 'image', i.image, \
                                         'price', x.price, 'available', x.available) ORDER BY x.id) \
                                  FROM filling x JOIN titled t ON t.id = x.family_id \
                                  LEFT JOIN LATERAL ( \
                                    SELECT json_build_object('sha256', pm.sha256, 'alt', \
                                             json_build_object('pl', pm.alt_pl, 'en', pm.alt_en)) AS image \
                                      FROM store.product_media pm \
                                     WHERE pm.product_id = x.id AND pm.kind = 'image' ORDER BY pm.position LIMIT 1 \
                                  ) i ON true \
                                 WHERE x.set_id = s.id)) \
                 ORDER BY s.percent DESC, s.id) \
            FROM offered c JOIN store.product_sets s ON s.id = c.id)"
    };
}

pub(crate) use {family_sets_json, family_sets_parts};

#[derive(Deserialize)]
struct StoredSet {
    id: String,
    name: LocalText,
    text: LocalText,
    percent: i32,
    currency: String,
    products: Vec<StoredProduct>,
}

#[derive(Deserialize)]
struct StoredProduct {
    part: i32,
    product_id: String,
    family_id: String,
    name: String,
    names: LocalText,
    axes: Option<Vec<AxisValue>>,
    image: Option<StoredImage>,
    price: i64,
    available: i64,
}

#[derive(Deserialize)]
struct StoredImage {
    sha256: String,
    alt: LocalText,
}

/// What [`family_sets_json`] answers, priced. A set that lowers no price is left out, as the cart passes
/// it over.
pub(crate) fn family_sets(json: &str) -> Result<Vec<FamilySet>, Error> {
    let stored: Vec<StoredSet> = serde_json::from_str(json).map_err(internal)?;
    let lowers = |set: &FamilySet| {
        let mut products = set.parts.iter().flat_map(|part| &part.products);
        products.any(|p| p.set_price < p.price)
    };
    Ok(stored.into_iter().map(priced).filter(lowers).collect())
}

fn priced(set: StoredSet) -> FamilySet {
    let mut parts: BTreeMap<i32, FamilySetPart> = BTreeMap::new();
    for p in set.products {
        let part = parts
            .entry(p.part)
            .or_insert_with(|| FamilySetPart { products: Vec::new() });
        part.products.push(FamilySetProduct {
            product_id: p.product_id,
            family_id: p.family_id,
            name: p.name,
            names: p.names,
            axes: p.axes.unwrap_or_default(),
            image: p.image.map(|i| CardImage {
                path: path_of(&i.sha256),
                alt: i.alt,
            }),
            price: p.price,
            set_price: unit_price(p.price, set.percent),
            available: p.available,
        });
    }
    FamilySet {
        id: set.id,
        name: set.name,
        text: set.text,
        percent: i64::from(set.percent),
        currency: set.currency,
        parts: parts.into_values().collect(),
    }
}

#[cfg(test)]
#[path = "family_sets_tests.rs"]
mod tests;
