use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;
use storeapi::{AxisValue, Category, LocalText, ProductGroup, MAX_PRODUCT_AXES};

use super::words::{known, missing, readable, Languages, Words};
use super::{many2one, record_id, taxes, text, Call, Row};
use crate::adapter::{ErpDetails, ErpError, ErpProduct};

/// One value of a template's attribute line, as a variant holds it.
struct VariantValue {
    attribute: i64,
    line: i64,
    /// The shared attribute value, the same on every template that uses it.
    value: i64,
    name: Words,
}

struct Attribute {
    name: Words,
    creates_variants: bool,
}

struct Variant<'a> {
    product: &'a ErpProduct,
    template: i64,
    /// Odoo gives a variant its template's name and sales description.
    name: Words,
    description: Words,
    /// Every value of the variant, the ones that are alone on their line included.
    all: Vec<i64>,
    /// The values on lines with more than one, in Odoo's order of the lines.
    choices: Vec<i64>,
    category: Option<i64>,
    taxes: Vec<i64>,
}

/// A many2many field, a list of record ids; anything else is an unknown, not an empty list.
fn many2many(row: &Row, key: &str, model: &str) -> Result<Vec<i64>, ErpError> {
    row.get(key)
        .and_then(Value::as_array)
        .and_then(|ids| ids.iter().map(Value::as_i64).collect())
        .ok_or_else(|| missing(model, key))
}

impl Call<'_> {
    async fn variants<'a>(
        &self,
        products: &'a [ErpProduct],
        languages: &Languages,
    ) -> Result<Vec<Variant<'a>>, ErpError> {
        const MODEL: &str = "product.product";
        const TEMPLATE: &str = "product_tmpl_id";
        const ALL: &str = "product_template_attribute_value_ids";
        const CHOICES: &str = "product_template_variant_value_ids";
        const CATEGORY: &str = "categ_id";
        const TAXES: &str = "taxes_id";
        let ids = products
            .iter()
            .map(|p| record_id(&p.id))
            .collect::<Result<Vec<i64>, _>>()?;
        let found = self
            .translated(
                MODEL,
                &ids.iter().copied().collect(),
                &["name", "description_sale"],
                &[TEMPLATE, ALL, CHOICES, CATEGORY, TAXES],
                languages,
            )
            .await?;
        products
            .iter()
            .zip(ids)
            .map(|(product, id)| {
                let record = &found[&id];
                let row = &record.row;
                let category = match known(row, CATEGORY, MODEL)? {
                    Value::Bool(false) | Value::Null => None,
                    _ => Some(many2one(row, CATEGORY).ok_or_else(|| missing(MODEL, CATEGORY))?),
                };
                Ok(Variant {
                    product,
                    template: many2one(row, TEMPLATE).ok_or_else(|| missing(MODEL, TEMPLATE))?,
                    name: record.words("name", MODEL, languages)?,
                    description: record.words("description_sale", MODEL, languages)?,
                    all: many2many(row, ALL, MODEL)?,
                    choices: many2many(row, CHOICES, MODEL)?,
                    category,
                    taxes: many2many(row, TAXES, MODEL)?,
                })
            })
            .collect()
    }

    async fn variant_values(
        &self,
        ids: &BTreeSet<i64>,
        languages: &Languages,
    ) -> Result<HashMap<i64, VariantValue>, ErpError> {
        const MODEL: &str = "product.template.attribute.value";
        let record = |row: &Row, key: &str| many2one(row, key).ok_or_else(|| missing(MODEL, key));
        self.translated(
            MODEL,
            ids,
            &["name"],
            &["attribute_id", "attribute_line_id", "product_attribute_value_id"],
            languages,
        )
        .await?
        .into_iter()
        .map(|(id, value)| {
            Ok((
                id,
                VariantValue {
                    attribute: record(&value.row, "attribute_id")?,
                    line: record(&value.row, "attribute_line_id")?,
                    value: record(&value.row, "product_attribute_value_id")?,
                    name: value.words("name", MODEL, languages)?,
                },
            ))
        })
        .collect()
    }

    async fn attributes(
        &self,
        ids: &BTreeSet<i64>,
        languages: &Languages,
    ) -> Result<HashMap<i64, Attribute>, ErpError> {
        const MODEL: &str = "product.attribute";
        self.translated(MODEL, ids, &["name"], &["create_variant"], languages)
            .await?
            .into_iter()
            .map(|(id, attribute)| {
                let mode = text(&attribute.row, "create_variant").ok_or_else(|| missing(MODEL, "create_variant"))?;
                Ok((
                    id,
                    Attribute {
                        name: attribute.words("name", MODEL, languages)?,
                        creates_variants: mode != "no_variant",
                    },
                ))
            })
            .collect()
    }

    /// Each category's own name, which Odoo does not translate.
    async fn categories(&self, ids: &BTreeSet<i64>) -> Result<HashMap<i64, Option<String>>, ErpError> {
        const MODEL: &str = "product.category";
        self.records(MODEL, ids, &["name"], None)
            .await?
            .into_iter()
            .map(|(id, row)| Ok((id, readable(&row, "name", MODEL)?)))
            .collect()
    }

    /// What Odoo knows of each product beyond price and stock, in at most nine calls whatever the
    /// number of products.
    pub(super) async fn product_details(
        &self,
        products: &[ErpProduct],
    ) -> Result<BTreeMap<String, ErpDetails>, ErpError> {
        if products.is_empty() {
            return Ok(BTreeMap::new());
        }
        let languages = self.languages().await?;
        let variants = self.variants(products, &languages).await?;
        let value_ids = variants
            .iter()
            .flat_map(|v| v.all.iter().chain(&v.choices))
            .copied()
            .collect();
        let values = self.variant_values(&value_ids, &languages).await?;
        let attributes = self
            .attributes(&values.values().map(|v| v.attribute).collect(), &languages)
            .await?;
        let categories = self
            .categories(&variants.iter().filter_map(|v| v.category).collect())
            .await?;
        let taxes = self
            .taxes(&variants.iter().flat_map(|v| &v.taxes).copied().collect())
            .await?;

        let families = Families::of(&variants, &values, &attributes);
        Ok(variants
            .iter()
            .map(|v| {
                let mut details = ErpDetails {
                    name: v.name.plain.clone(),
                    description: v.description.plain.clone(),
                    ..ErpDetails::default()
                };
                details.texts.title = v.name.local.clone();
                details.texts.description = v.description.local.clone();
                families.place(v, &mut details);
                if let Some(id) = v.category {
                    match &categories[&id] {
                        Some(name) => {
                            details.category = Some(Category {
                                reference: id.to_string(),
                                name: LocalText {
                                    pl: Some(name.clone()),
                                    en: None,
                                },
                            })
                        }
                        None => details
                            .notes
                            .push(format!("category left out: category {id} has no name")),
                    }
                }
                taxes::apply(&v.taxes.iter().map(|id| &taxes[id]).collect::<Vec<_>>(), &mut details);
                (v.product.id.clone(), details)
            })
            .collect())
    }
}

/// The families the listed variants make: a template each, with the template's attributes that
/// create variants and have more than one value as the axes.
struct Families<'a> {
    values: &'a HashMap<i64, VariantValue>,
    attributes: &'a HashMap<i64, Attribute>,
    /// Why a template's variants cannot be grouped. Decided per template, so they stay together or
    /// all go alone.
    ungroupable: HashMap<i64, String>,
}

impl<'a> Families<'a> {
    fn of(
        variants: &[Variant],
        values: &'a HashMap<i64, VariantValue>,
        attributes: &'a HashMap<i64, Attribute>,
    ) -> Families<'a> {
        let mut families = Families {
            values,
            attributes,
            ungroupable: HashMap::new(),
        };
        let mut lines: BTreeMap<(i64, i64), BTreeSet<i64>> = BTreeMap::new();
        let mut axes: HashMap<i64, BTreeSet<i64>> = HashMap::new();
        for v in variants {
            for value in families.creating(&v.all) {
                lines
                    .entry((v.template, value.attribute))
                    .or_default()
                    .insert(value.line);
            }
            for value in families.creating(&v.choices) {
                axes.entry(v.template).or_default().insert(value.attribute);
                let attribute = families.attribute_name(value.attribute);
                let nameless = if attributes[&value.attribute].name.plain.is_none() {
                    format!("{attribute} has no name")
                } else if value.name.plain.is_none() {
                    format!("a value of {attribute} has no name")
                } else {
                    continue;
                };
                families.ungroupable.insert(v.template, nameless);
            }
        }
        for (template, axes) in axes.iter().filter(|(_, axes)| axes.len() > MAX_PRODUCT_AXES) {
            let why = format!(
                "the product has {} axes, and a group holds at most {MAX_PRODUCT_AXES}",
                axes.len()
            );
            families.ungroupable.insert(*template, why);
        }
        for ((template, attribute), _) in lines.iter().filter(|(_, lines)| lines.len() > 1) {
            let why = format!(
                "the product lists {} more than once",
                families.attribute_name(*attribute)
            );
            families.ungroupable.insert(*template, why);
        }
        families
    }

    fn creating(&self, ids: &[i64]) -> Vec<&'a VariantValue> {
        ids.iter()
            .map(|id| &self.values[id])
            .filter(|v| self.attributes[&v.attribute].creates_variants)
            .collect()
    }

    fn attribute_name(&self, id: i64) -> String {
        match &self.attributes[&id].name.plain {
            Some(name) => format!("attribute {name}"),
            None => format!("attribute {id}"),
        }
    }

    /// Puts a variant with a choice in its template's group, or notes why it goes alone; its values
    /// go into its title either way.
    fn place(&self, v: &Variant, details: &mut ErpDetails) {
        let choices = self.creating(&v.choices);
        if choices.is_empty() {
            return;
        }
        for name in choices.iter().map(|c| &c.name) {
            let Some(plain) = &name.plain else { continue };
            details.title_values.push(plain.clone());
            if !name.local.is_empty() {
                details.title_value_texts.push(name.local.clone());
            }
        }
        if let Some(why) = self.ungroupable.get(&v.template) {
            details.notes.push(format!("{why}: listed on its own"));
            return;
        }
        details.group = Some(ProductGroup {
            reference: v.template.to_string(),
            name: v.name.plain.clone().unwrap_or_default(),
        });
        details.axes = choices
            .iter()
            .map(|c| AxisValue {
                axis: c.attribute.to_string(),
                value: c.value.to_string(),
                axis_label: self.attributes[&c.attribute].name.label(),
                value_label: c.name.label(),
            })
            .collect();
    }
}
