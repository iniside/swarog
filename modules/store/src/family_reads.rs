use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{
    AxisValue, CardAxis, CardImage, CardVariant, Category, FamilyCard, FamilyPage, FamilyVariant, FamilyView,
    LocalText, MediaKind, ProductMedia, ProductTexts, ProductView,
};

use crate::catalog::{decode_cursor, is_uuid_text, on_sale, product_columns, resolve_limit, view};
use crate::media_route::path_of;
use crate::prices::current_claim_join;
use crate::service::{internal, Service};
use crate::shop_texts::{self, shop_texts_columns, shop_texts_join, shown_name, ShopTexts};

/// The members of the families whose ids the CTE `page (id)` holds, one row each; a family with
/// no member is one row without a product. `$media` is an expression over `p`, a JSON array of
/// [`StoredMedia`] or null.
macro_rules! family_select {
    ($description:literal, $texts:literal, $media:expr) => {
        concat!(
            "SELECT k.id AS family_id, f.id IS NOT NULL AS grouped, COALESCE(f.source, p.source) AS family_source, \
                    COALESCE(f.name, p.title) AS family_name, m.axes::text AS axes, ",
            shown_name!("pl"),
            " AS shown_name_pl, ",
            shown_name!("en"),
            " AS shown_name_en, ",
            shop_texts_columns!(),
            ", \
                    d.vat_rate_bp, c.reference AS category, c.name_pl AS category_pl, c.name_en AS category_en, \
                    d.title_pl, d.title_en, ",
            $texts,
            ", ",
            $media,
            "::text AS media, COALESCE(",
            on_sale!(),
            ", false) AS on_sale, ",
            product_columns!($description),
            "FROM page k \
             LEFT JOIN store.families f ON f.id = k.id ",
            shop_texts_join!(),
            "LEFT JOIN store.family_members m ON m.family_id = f.id \
             LEFT JOIN store.products p ON p.id = COALESCE(m.product_id, CASE WHEN f.id IS NULL THEN k.id END) \
             LEFT JOIN store.offers o ON o.product_id = p.id ",
            current_claim_join!(),
            "LEFT JOIN store.product_details d ON d.product_id = p.id \
             LEFT JOIN store.categories c ON c.id = d.category_id "
        )
    };
}

/// One row of `store.product_media pm` as JSON.
macro_rules! media_json {
    () => {
        "json_build_object('sha256', pm.sha256, 'kind', pm.kind, \
                           'alt', json_build_object('pl', pm.alt_pl, 'en', pm.alt_en))"
    };
}

const LIST_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT id, false AS whole FROM ( \
         (SELECT g.id FROM store.families g \
           WHERE ($1::text IS NULL OR g.id > $1) \
             AND EXISTS (SELECT 1 FROM store.family_members gm \
                           JOIN store.products p ON p.id = gm.product_id \
                           JOIN store.offers o ON o.product_id = p.id \
                          WHERE gm.family_id = g.id AND ",
    on_sale!(),
    ") ORDER BY g.id LIMIT $2) \
         UNION ALL \
         (SELECT p.id FROM store.products p JOIN store.offers o ON o.product_id = p.id \
           WHERE ($1::text IS NULL OR p.id > $1) AND ",
    on_sale!(),
    " AND NOT EXISTS (SELECT 1 FROM store.family_members gm WHERE gm.product_id = p.id) \
           ORDER BY p.id LIMIT $2) \
       ) u ORDER BY id LIMIT $2 \
     ) ",
    family_select!(
        "''",
        "NULL::text AS description_pl, NULL::text AS description_en",
        concat!(
            "(SELECT json_build_array(",
            media_json!(),
            ") FROM store.product_media pm WHERE pm.product_id = p.id AND pm.kind = 'image' \
              ORDER BY pm.position LIMIT 1)"
        )
    ),
    "WHERE ",
    on_sale!(),
    " ORDER BY k.id, p.id"
);

const GET_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT COALESCE((SELECT id FROM store.families WHERE id = $1), \
                       (SELECT family_id FROM store.family_members WHERE product_id = $1), \
                       (SELECT id FROM store.products WHERE id = $1)) AS id, true AS whole \
     ) ",
    family_select!(
        "p.description",
        "d.description_pl, d.description_en",
        concat!(
            "(SELECT json_agg(",
            media_json!(),
            " ORDER BY pm.position) FROM store.product_media pm WHERE pm.product_id = p.id)"
        )
    ),
    "WHERE k.id IS NOT NULL ORDER BY p.id"
);

#[derive(serde::Deserialize)]
struct StoredMedia {
    sha256: String,
    kind: MediaKind,
    alt: LocalText,
}

/// A product of a family that is on sale. For a card `media` is its first picture alone.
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
}

/// What a family shows beside its variants, for a card and for its page alike.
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

    fn into_card(self) -> FamilyCard {
        let shown = self.shown();
        let mut media = self.variants.iter().flat_map(|v| &v.media);
        let image = media.find(|m| m.kind == MediaKind::Image).map(|m| CardImage {
            path: m.path.clone(),
            alt: m.alt.clone(),
        });
        FamilyCard {
            id: self.id,
            source: self.source,
            name: self.name,
            names: shown.names,
            tagline: shown.tagline,
            badge: shown.badge,
            tags: self.shop.tags,
            category: shown.category,
            image,
            variants: self.variants.into_iter().map(card_variant).collect(),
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
        }
    }
}

fn card_variant(v: Variant) -> CardVariant {
    CardVariant {
        product_id: v.product.product.id,
        axes: v
            .axes
            .into_iter()
            .map(|a| CardAxis {
                axis: a.axis,
                value: a.value,
            })
            .collect(),
        price: v.product.offer.price,
        currency: v.product.offer.currency,
        available: v.product.stock.available,
        vat_rate_bp: v.vat_rate_bp,
        reduction: v.product.reduction,
    }
}

/// An operator's text, each language the operator left out filled from the feed's.
fn or_feed(shop: &LocalText, feed: &LocalText) -> LocalText {
    LocalText {
        pl: shop.pl.clone().or_else(|| feed.pl.clone()),
        en: shop.en.clone().or_else(|| feed.en.clone()),
    }
}

fn local(row: &PgRow, pl: &str, en: &str) -> Result<LocalText, sqlx::Error> {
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

/// `rows` hold each family's members one after another.
fn families(rows: &[PgRow]) -> Result<Vec<Family>, Error> {
    let mut out: Vec<Family> = Vec::new();
    for row in rows {
        let id: String = row.try_get("family_id").map_err(internal)?;
        if out.last().is_none_or(|f| f.id != id) {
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
            });
        }
        let on_sale: bool = row.try_get("on_sale").map_err(internal)?;
        if let (Some(family), true) = (out.last_mut(), on_sale) {
            family.variants.push(variant(row)?);
        }
    }
    Ok(out)
}

impl Service {
    /// `Storefront::list_families`.
    pub(crate) async fn list_families(&self, cursor: String, limit: i64) -> Result<FamilyPage, Error> {
        let after = decode_cursor(&cursor)?;
        let limit = resolve_limit(limit)?;
        let rows = sqlx::query(LIST_SQL)
            .bind(after)
            .bind(limit + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let mut found = families(&rows)?;
        let more = found.len() as i64 > limit;
        found.truncate(limit as usize);
        let next_cursor = match (more, found.last()) {
            (true, Some(last)) => last.id.clone(),
            _ => String::new(),
        };
        Ok(FamilyPage {
            items: found.into_iter().map(Family::into_card).collect(),
            next_cursor,
        })
    }

    /// `Storefront::get_family`.
    pub(crate) async fn get_family(&self, family_id: String) -> Result<FamilyView, Error> {
        let not_found = || Error::not_found("no such family");
        if !is_uuid_text(&family_id) {
            return Err(not_found());
        }
        let rows = sqlx::query(GET_SQL)
            .bind(&family_id)
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
        let family = families(&rows)?.pop().ok_or_else(not_found)?;
        Ok(family.into_view())
    }
}
