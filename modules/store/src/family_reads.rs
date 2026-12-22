use opsapi::Error;
use sqlx::postgres::PgRow;
use sqlx::Row;
use storeapi::{
    AxisValue, CardAxis, CardVariant, Category, FamilyCard, FamilyPage, FamilyVariant, FamilyView, LocalText,
    ProductTexts, ProductView,
};

use crate::catalog::{decode_cursor, is_uuid_text, on_sale, product_columns, resolve_limit, view};
use crate::service::{internal, Service};

/// The members of the families whose ids the CTE `page (id)` holds, one row each; a family with
/// no member is one row without a product.
macro_rules! family_select {
    ($description:literal, $texts:literal) => {
        concat!(
            "SELECT k.id AS family_id, f.id IS NOT NULL AS grouped, COALESCE(f.source, p.source) AS family_source, \
                    COALESCE(f.name, p.title) AS family_name, m.axes::text AS axes, \
                    d.vat_rate_bp, c.reference AS category, c.name_pl AS category_pl, c.name_en AS category_en, \
                    d.title_pl, d.title_en, ",
            $texts,
            ", COALESCE(",
            on_sale!(),
            ", false) AS on_sale, ",
            product_columns!($description),
            "FROM page k \
             LEFT JOIN store.families f ON f.id = k.id \
             LEFT JOIN store.family_members m ON m.family_id = f.id \
             LEFT JOIN store.products p ON p.id = COALESCE(m.product_id, CASE WHEN f.id IS NULL THEN k.id END) \
             LEFT JOIN store.offers o ON o.product_id = p.id \
             LEFT JOIN store.product_details d ON d.product_id = p.id \
             LEFT JOIN store.categories c ON c.id = d.category_id "
        )
    };
}

const LIST_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT id FROM ( \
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
    family_select!("''", "NULL::text AS description_pl, NULL::text AS description_en"),
    "WHERE ",
    on_sale!(),
    " ORDER BY k.id, p.id"
);

const GET_SQL: &str = concat!(
    "WITH page AS ( \
       SELECT COALESCE((SELECT id FROM store.families WHERE id = $1), \
                       (SELECT family_id FROM store.family_members WHERE product_id = $1), \
                       (SELECT id FROM store.products WHERE id = $1)) AS id \
     ) ",
    family_select!("p.description", "d.description_pl, d.description_en"),
    "WHERE k.id IS NOT NULL ORDER BY p.id"
);

/// A product of a family that is on sale.
struct Variant {
    product: ProductView,
    axes: Vec<AxisValue>,
    texts: ProductTexts,
    category: Option<Category>,
    vat_rate_bp: Option<u32>,
}

/// `texts` are those of a product standing alone. A product of a group that is not on sale leaves
/// nothing here, so no answer can name an unreleased one.
struct Family {
    id: String,
    source: String,
    name: String,
    texts: ProductTexts,
    variants: Vec<Variant>,
}

/// What a family shows beside its variants, for a card and for its page alike.
#[derive(Default)]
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
            names: self.texts.title.clone(),
            description: self.texts.description.clone(),
            category: self.variants.iter().find_map(|v| v.category.clone()),
            ..Shown::default()
        }
    }

    fn into_card(self) -> FamilyCard {
        let shown = self.shown();
        FamilyCard {
            id: self.id,
            source: self.source,
            name: self.name,
            names: shown.names,
            tagline: shown.tagline,
            badge: shown.badge,
            tags: Vec::new(),
            category: shown.category,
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
            care: LocalText::default(),
            badge: shown.badge,
            tags: Vec::new(),
            specs: Vec::new(),
            category: shown.category,
            variants: self
                .variants
                .into_iter()
                .map(|v| FamilyVariant {
                    product: v.product,
                    axes: v.axes,
                    texts: v.texts,
                    vat_rate_bp: v.vat_rate_bp,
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
        );
        let name = local(row, "category_pl", "category_en")?;
        let category: Option<String> = row.try_get("category")?;
        let category = category.map(|reference| Category { reference, name });
        let axes: Option<String> = row.try_get("axes")?;
        let vat: Option<i32> = row.try_get("vat_rate_bp")?;
        Ok((product, axes, texts(row)?, category, vat))
    };
    let (product, axes, texts, category, vat) = get().map_err(internal)?;
    Ok(Variant {
        product: view(product)?,
        axes: match axes {
            Some(json) => serde_json::from_str(&json).map_err(internal)?,
            None => Vec::new(),
        },
        texts,
        category,
        vat_rate_bp: vat.map(u32::try_from).transpose().map_err(internal)?,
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
