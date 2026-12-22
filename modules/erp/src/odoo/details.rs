use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};
use storeapi::{AxisValue, LocalText, ProductGroup, MAX_PRODUCT_AXES};

use super::{int, many2one, record_id, text, unexpected, Call, Row};
use crate::adapter::{ErpDetails, ErpError, ErpProduct};

/// One value of a template's attribute line, as a variant holds it.
struct VariantValue {
    attribute: i64,
    line: i64,
    /// The shared attribute value, the same on every template that uses it.
    value: i64,
    name: String,
}

struct Attribute {
    name: String,
    creates_variants: bool,
}

struct Variant<'a> {
    product: &'a ErpProduct,
    template: i64,
    /// Every value of the variant, the ones that are alone on their line included.
    all: Vec<i64>,
    /// The values on lines with more than one, in Odoo's order of the lines.
    choices: Vec<i64>,
}

/// A many2many field, a list of record ids; anything else is an unknown, not an empty list.
fn many2many(row: &Row, key: &str, model: &str) -> Result<Vec<i64>, ErpError> {
    row.get(key)
        .and_then(Value::as_array)
        .and_then(|ids| ids.iter().map(Value::as_i64).collect())
        .ok_or_else(|| missing(model, key))
}

fn missing(model: &str, key: &str) -> ErpError {
    unexpected(&format!("{model}.search_read ({key})"))
}

fn label(name: &str) -> LocalText {
    LocalText {
        pl: Some(name.to_owned()),
        en: None,
    }
}

impl Call<'_> {
    /// The records `ids` names, archived ones included; an error when Odoo leaves one out.
    async fn records(&self, model: &str, ids: &BTreeSet<i64>, fields: &[&str]) -> Result<HashMap<i64, Row>, ErpError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let found = self
            .search_read(
                model,
                json!({
                    "domain": [["id", "in", ids]],
                    "fields": fields,
                    "context": {"active_test": false},
                }),
            )
            .await?;
        let found: HashMap<i64, Row> = found
            .into_iter()
            .filter_map(|row| Some((int(&row, "id")?, row)))
            .collect();
        match ids.iter().find(|id| !found.contains_key(id)) {
            Some(id) => Err(ErpError::Unavailable(format!(
                "odoo {model}.search_read: record {id} is not in the answer"
            ))),
            None => Ok(found),
        }
    }

    async fn variants<'a>(&self, products: &'a [ErpProduct]) -> Result<Vec<Variant<'a>>, ErpError> {
        const MODEL: &str = "product.product";
        const TEMPLATE: &str = "product_tmpl_id";
        const ALL: &str = "product_template_attribute_value_ids";
        const CHOICES: &str = "product_template_variant_value_ids";
        let ids = products
            .iter()
            .map(|p| record_id(&p.id))
            .collect::<Result<Vec<i64>, _>>()?;
        let rows = self
            .records(MODEL, &ids.iter().copied().collect(), &[TEMPLATE, ALL, CHOICES])
            .await?;
        products
            .iter()
            .zip(ids)
            .map(|(product, id)| {
                let row = &rows[&id];
                Ok(Variant {
                    product,
                    template: many2one(row, TEMPLATE).ok_or_else(|| missing(MODEL, TEMPLATE))?,
                    all: many2many(row, ALL, MODEL)?,
                    choices: many2many(row, CHOICES, MODEL)?,
                })
            })
            .collect()
    }

    async fn variant_values(&self, ids: &BTreeSet<i64>) -> Result<HashMap<i64, VariantValue>, ErpError> {
        const MODEL: &str = "product.template.attribute.value";
        let record = |row: &Row, key: &str| many2one(row, key).ok_or_else(|| missing(MODEL, key));
        self.records(
            MODEL,
            ids,
            &[
                "name",
                "attribute_id",
                "attribute_line_id",
                "product_attribute_value_id",
            ],
        )
        .await?
        .into_iter()
        .map(|(id, row)| {
            Ok((
                id,
                VariantValue {
                    attribute: record(&row, "attribute_id")?,
                    line: record(&row, "attribute_line_id")?,
                    value: record(&row, "product_attribute_value_id")?,
                    name: text(&row, "name").ok_or_else(|| missing(MODEL, "name"))?,
                },
            ))
        })
        .collect()
    }

    async fn attributes(&self, ids: &BTreeSet<i64>) -> Result<HashMap<i64, Attribute>, ErpError> {
        const MODEL: &str = "product.attribute";
        self.records(MODEL, ids, &["name", "create_variant"])
            .await?
            .into_iter()
            .map(|(id, row)| {
                let mode = text(&row, "create_variant").ok_or_else(|| missing(MODEL, "create_variant"))?;
                Ok((
                    id,
                    Attribute {
                        name: text(&row, "name").ok_or_else(|| missing(MODEL, "name"))?,
                        creates_variants: mode != "no_variant",
                    },
                ))
            })
            .collect()
    }

    /// The family of each product: its template, with the template's attributes that create
    /// variants and have more than one value as the axes.
    pub(super) async fn product_details(
        &self,
        products: &[ErpProduct],
    ) -> Result<BTreeMap<String, ErpDetails>, ErpError> {
        let variants = self.variants(products).await?;
        let values = self
            .variant_values(
                &variants
                    .iter()
                    .flat_map(|v| v.all.iter().chain(&v.choices))
                    .copied()
                    .collect(),
            )
            .await?;
        let attributes = self.attributes(&values.values().map(|v| v.attribute).collect()).await?;
        let creating = |ids: &[i64]| -> Vec<&VariantValue> {
            ids.iter()
                .map(|id| &values[id])
                .filter(|v| attributes[&v.attribute].creates_variants)
                .collect()
        };

        let mut lines: HashMap<i64, BTreeMap<i64, BTreeSet<i64>>> = HashMap::new();
        let mut axes: HashMap<i64, BTreeSet<i64>> = HashMap::new();
        for v in &variants {
            for value in creating(&v.all) {
                let of_template = lines.entry(v.template).or_default();
                of_template.entry(value.attribute).or_default().insert(value.line);
            }
            let of_template = axes.entry(v.template).or_default();
            of_template.extend(creating(&v.choices).iter().map(|value| value.attribute));
        }
        // Decided per template, so its variants stay together or all go alone.
        let ungroupable = |template: i64| -> Option<String> {
            let repeated = lines
                .get(&template)
                .and_then(|of| of.iter().find(|(_, lines)| lines.len() > 1));
            if let Some((attribute, _)) = repeated {
                let name = &attributes[attribute].name;
                return Some(format!("the product lists attribute {name} more than once"));
            }
            let count = axes[&template].len();
            (count > MAX_PRODUCT_AXES)
                .then(|| format!("the product has {count} axes, and a group holds at most {MAX_PRODUCT_AXES}"))
        };

        Ok(variants
            .iter()
            .map(|v| {
                let choices = creating(&v.choices);
                let mut details = ErpDetails {
                    title_values: choices.iter().map(|c| c.name.clone()).collect(),
                    ..ErpDetails::default()
                };
                if choices.is_empty() {
                    return (v.product.id.clone(), details);
                }
                match ungroupable(v.template) {
                    Some(why) => details.notes.push(format!("{why}: listed on its own")),
                    None => {
                        details.group = Some(ProductGroup {
                            reference: v.template.to_string(),
                            // Odoo gives a variant its template's name.
                            name: v.product.title.clone(),
                        });
                        details.axes = choices
                            .iter()
                            .map(|c| AxisValue {
                                axis: c.attribute.to_string(),
                                value: c.value.to_string(),
                                axis_label: label(&attributes[&c.attribute].name),
                                value_label: label(&c.name),
                            })
                            .collect();
                    }
                }
                (v.product.id.clone(), details)
            })
            .collect())
    }
}
