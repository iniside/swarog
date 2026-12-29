use std::collections::BTreeMap;

use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::Row;
use storeapi::{
    AxisValue, Category, FamilyExtra, FamilySet, FamilyVariant, FamilyView, LocalText, MediaKind, ProductMedia,
    ProductTexts, ProductView, MAX_FAMILY_SETS,
};

use crate::catalog::{is_uuid_text, on_sale, product_columns, view};
use crate::delivery::is_goods;
use crate::extra_offers::extras_for::{extra_applies, extra_offers_json, ExtraOffer};
use crate::family_sets::{family_sets, family_sets_json, family_sets_parts};
use crate::media_route::path_of;
use crate::prices::current_claim_join;
use crate::service::{internal, Service};
use crate::shop_texts::{self, shop_texts_columns, shop_texts_join, shown_name, ShopTexts};

/// The members of one family that are goods, one row each; a family with no member is one row without a
/// product, and one whose members are all no goods is no row. The first row carries the family's sets.
const GET_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT COALESCE((SELECT id FROM store.families WHERE id = $1), \
                       (SELECT family_id FROM store.family_members WHERE product_id = $1), \
                       (SELECT id FROM store.products WHERE id = $1)) AS id, true AS whole \
     ), ",
    family_sets_parts!(),
    "SELECT k.id AS family_id, f.id IS NOT NULL AS grouped, COALESCE(f.source, p.source) AS family_source, \
            COALESCE(f.name, p.title) AS family_name, m.axes::text AS axes, ",
    shown_name!("pl"),
    " AS shown_name_pl, ",
    shown_name!("en"),
    " AS shown_name_en, ",
    shop_texts_columns!(),
    ", d.vat_rate_bp, c.reference AS category, c.name_pl AS category_pl, c.name_en AS category_en, \
       d.title_pl, d.title_en, d.description_pl, d.description_en, \
       (SELECT json_agg(json_build_object('sha256', pm.sha256, 'kind', pm.kind, \
                                          'alt', json_build_object('pl', pm.alt_pl, 'en', pm.alt_en)) \
                        ORDER BY pm.position) \
          FROM store.product_media pm WHERE pm.product_id = p.id)::text AS media, COALESCE(",
    on_sale!(),
    ", false) AS on_sale, CASE WHEN row_number() OVER (ORDER BY p.id) = 1 THEN ",
    family_sets_json!(),
    " END::text AS sets, ",
    extra_offers_json!("e.active AND e.currency = o.currency AND ", extra_applies!()),
    " AS extras, ",
    product_columns!("p.description"),
    "FROM page k \
     LEFT JOIN store.families f ON f.id = k.id ",
    shop_texts_join!(),
    "LEFT JOIN store.family_members m ON m.family_id = f.id \
     LEFT JOIN store.products p ON p.id = COALESCE(m.product_id, CASE WHEN f.id IS NULL THEN k.id END) \
     LEFT JOIN store.offers o ON o.product_id = p.id ",
    current_claim_join!(),
    "LEFT JOIN store.product_details d ON d.product_id = p.id \
     LEFT JOIN store.categories c ON c.id = d.category_id \
     WHERE k.id IS NOT NULL AND (p.id IS NULL OR ",
    is_goods!(),
    ") ORDER BY p.id"
);

#[derive(serde::Deserialize)]
struct StoredMedia {
    sha256: String,
    kind: MediaKind,
    alt: LocalText,
}

/// A product of a family that is on sale.
struct Variant {
    product: ProductView,
    axes: Vec<AxisValue>,
    texts: ProductTexts,
    category: Option<Category>,
    vat_rate_bp: Option<u32>,
    media: Vec<ProductMedia>,
}

/// `shop` is the operator's words, its names merged with the feed's by [`shown_name`]; `texts` are
/// the feed's, those of a product standing alone. A product of a group that is not on sale leaves
/// nothing here but the shop texts it lends the family, and an unreleased one lends none.
struct Family {
    id: String,
    source: String,
    name: String,
    shop: ShopTexts,
    texts: ProductTexts,
    variants: Vec<Variant>,
    sets: Vec<FamilySet>,
    /// By price and key.
    extras: BTreeMap<(i64, String), FamilyExtra>,
}

/// What a family shows beside its variants.
struct Shown {
    names: LocalText,
    tagline: LocalText,
    description: LocalText,
    badge: LocalText,
    category: Option<Category>,
}

impl Family {
    fn shown(&self) -> Shown {
        Shown {
            names: self.shop.names.clone(),
            tagline: self.shop.tagline.clone(),
            description: or_feed(&self.shop.description, &self.texts.description),
            badge: self.shop.badge.clone(),
            category: self.variants.iter().find_map(|v| v.category.clone()),
        }
    }

    fn into_view(self) -> FamilyView {
        let shown = self.shown();
        FamilyView {
            id: self.id,
            source: self.source,
            name: self.name,
            names: shown.names,
            tagline: shown.tagline,
            description: shown.description,
            care: self.shop.care,
            badge: shown.badge,
            tags: self.shop.tags,
            specs: self.shop.specs,
            category: shown.category,
            variants: self
                .variants
                .into_iter()
                .map(|v| FamilyVariant {
                    product: v.product,
                    axes: v.axes,
                    texts: v.texts,
                    vat_rate_bp: v.vat_rate_bp,
                    media: v.media,
                })
                .collect(),
            sets: self.sets,
            extras: self.extras.into_values().collect(),
        }
    }
}

/// An operator's text, each language the operator left out filled from the feed's.
fn or_feed(shop: &LocalText, feed: &LocalText) -> LocalText {
    LocalText {
        pl: shop.pl.clone().or_else(|| feed.pl.clone()),
        en: shop.en.clone().or_else(|| feed.en.clone()),
    }
}

pub(crate) fn local(row: &PgRow, pl: &str, en: &str) -> Result<LocalText, sqlx::Error> {
    Ok(LocalText {
        pl: row.try_get(pl)?,
        en: row.try_get(en)?,
    })
}

fn texts(row: &PgRow) -> Result<ProductTexts, sqlx::Error> {
    Ok(ProductTexts {
        title: local(row, "title_pl", "title_en")?,
        description: local(row, "description_pl", "description_en")?,
    })
}

fn product_media(json: &str) -> Result<Vec<ProductMedia>, Error> {
    let stored: Vec<StoredMedia> = serde_json::from_str(json).map_err(internal)?;
    let shown = stored.into_iter().map(|m| ProductMedia {
        path: path_of(&m.sha256),
        kind: m.kind,
        alt: m.alt,
    });
    Ok(shown.collect())
}

fn variant(row: &PgRow) -> Result<Variant, Error> {
    let get = || -> Result<_, sqlx::Error> {
        let product = (
            row.try_get("product_id")?,
            row.try_get("source")?,
            row.try_get("external_ref")?,
            row.try_get("kind")?,
            row.try_get("title")?,
            row.try_get("description")?,
            row.try_get("price")?,
            row.try_get("price_source")?,
            row.try_get("currency")?,
            row.try_get("available_from")?,
            row.try_get("available_until")?,
            row.try_get("active")?,
            row.try_get("available")?,
            row.try_get("lowest_price")?,
            row.try_get("reduced_at")?,
        );
        let name = local(row, "category_pl", "category_en")?;
        let category: Option<String> = row.try_get("category")?;
        let category = category.map(|reference| Category { reference, name });
        let axes: Option<String> = row.try_get("axes")?;
        let vat: Option<i32> = row.try_get("vat_rate_bp")?;
        let media: Option<String> = row.try_get("media")?;
        Ok((product, axes, texts(row)?, category, vat, media))
    };
    let (product, axes, texts, category, vat, media) = get().map_err(internal)?;
    Ok(Variant {
        product: view(product)?,
        axes: match axes {
            Some(json) => serde_json::from_str(&json).map_err(internal)?,
            None => Vec::new(),
        },
        texts,
        category,
        vat_rate_bp: vat.map(u32::try_from).transpose().map_err(internal)?,
        media: match media {
            Some(json) => product_media(&json)?,
            None => Vec::new(),
        },
    })
}

/// Offers the extra with the product too.
fn add_extra(
    extras: &mut BTreeMap<(i64, String), FamilyExtra>,
    offer: ExtraOffer,
    product_id: &str,
) -> Result<(), Error> {
    let vat_rate_bp = u32::try_from(offer.vat_rate_bp).map_err(internal)?;
    let extra = extras.entry((offer.price, offer.key.clone())).or_insert(FamilyExtra {
        key: offer.key,
        names: offer.names,
        description: offer.description,
        price: offer.price,
        currency: offer.currency,
        vat_rate_bp,
        text_max: offer.text_max,
        no_return: offer.no_return,
        product_ids: Vec::new(),
    });
    extra.product_ids.push(product_id.to_owned());
    Ok(())
}

/// `rows` hold each family's members one after another.
fn families(rows: &[PgRow]) -> Result<Vec<Family>, Error> {
    let mut out: Vec<Family> = Vec::new();
    for row in rows {
        let id: String = row.try_get("family_id").map_err(internal)?;
        if out.last().is_none_or(|f| f.id != id) {
            let sets: Option<String> = row.try_get("sets").map_err(internal)?;
            let grouped: bool = row.try_get("grouped").map_err(internal)?;
            out.push(Family {
                id,
                source: row.try_get("family_source").map_err(internal)?,
                name: row.try_get("family_name").map_err(internal)?,
                shop: shop_texts::from_row(row, "shown_name_pl", "shown_name_en")?,
                texts: if grouped {
                    ProductTexts::default()
                } else {
                    texts(row).map_err(internal)?
                },
                variants: Vec::new(),
                sets: sets.as_deref().map_or(Ok(Vec::new()), family_sets)?,
                extras: BTreeMap::new(),
            });
        }
        let on_sale: bool = row.try_get("on_sale").map_err(internal)?;
        if let (Some(family), true) = (out.last_mut(), on_sale) {
            let variant = variant(row)?;
            let offers: Json<Vec<ExtraOffer>> = row.try_get("extras").map_err(internal)?;
            for offer in offers.0 {
                add_extra(&mut family.extras, offer, &variant.product.product.id)?;
            }
            family.variants.push(variant);
        }
    }
    Ok(out)
}

impl Service {
    /// `Storefront::get_family`.
    pub(crate) async fn get_family(&self, family_id: String) -> Result<FamilyView, Error> {
        let not_found = || Error::not_found("no such family");
        if !is_uuid_text(&family_id) {
            return Err(not_found());
        }
        let rows = sqlx::query(GET_SQL)
            .bind(&family_id)
            .bind(MAX_FAMILY_SETS as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let family = families(&rows)?.pop().ok_or_else(not_found)?;
        Ok(family.into_view())
    }
}
