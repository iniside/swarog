use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};
use storeapi::LocalText;

use super::families::store_refusal;
use super::*;
use crate::adapter::ErpDetails;
use crate::feed::feed;
use crate::odoo::double::OdooDouble;

const PRODUCT: &str = "product.product";

#[derive(Clone)]
pub(super) struct Variant {
    pub(super) id: i64,
    pub(super) code: String,
    pub(super) template: i64,
    pub(super) name: String,
    pub(super) description: String,
    pub(super) price: f64,
    pub(super) on_sale: bool,
    pub(super) stock: i64,
    /// Values alone on their line, then the ones on lines with more.
    pub(super) single: Vec<i64>,
    pub(super) choices: Vec<i64>,
    pub(super) category: Option<i64>,
    pub(super) taxes: Vec<i64>,
}

/// An Odoo catalogue as its JSON-2 answers tell it.
#[derive(Clone)]
pub(super) struct Shop {
    pub(super) variants: Vec<Variant>,
    /// Id, attribute, line and name; the shared attribute value is the id plus 1000.
    pub(super) values: Vec<(i64, i64, i64, String)>,
    /// Id, name and `create_variant`.
    pub(super) attributes: Vec<(i64, String, &'static str)>,
    pub(super) categories: Vec<(i64, String)>,
    /// Id, `amount_type`, `amount`, `price_include` and `active`.
    pub(super) taxes: Vec<(i64, &'static str, Value, bool, bool)>,
    /// The codes of the active languages.
    pub(super) languages: Vec<&'static str>,
    /// English by the text it translates; Odoo answers a missing translation with the same text.
    pub(super) english: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Fault {
    Down,
    /// The last record is missing from the answer.
    NoRecord,
    /// The last record comes without this field.
    NoField(&'static str),
}

/// A char field as Odoo answers it.
fn char_field(value: &str) -> Value {
    match value {
        "" => json!(false),
        value => json!(value),
    }
}

impl Shop {
    /// A shop in Polish only.
    pub(super) fn new() -> Shop {
        Shop {
            variants: Vec::new(),
            values: Vec::new(),
            attributes: Vec::new(),
            categories: Vec::new(),
            taxes: Vec::new(),
            languages: vec!["pl_PL"],
            english: BTreeMap::new(),
        }
    }

    pub(super) fn variant(mut self, id: i64, template: i64, name: &str, single: &[i64], choices: &[i64]) -> Shop {
        self.variants.push(Variant {
            id,
            code: format!("P{id}"),
            template,
            name: name.into(),
            description: String::new(),
            price: 10.0,
            on_sale: true,
            stock: 3,
            single: single.to_vec(),
            choices: choices.to_vec(),
            category: None,
            taxes: Vec::new(),
        });
        self
    }

    pub(super) fn attribute(mut self, id: i64, name: &str, create_variant: &'static str) -> Shop {
        self.attributes.push((id, name.into(), create_variant));
        self
    }

    pub(super) fn value(mut self, id: i64, attribute: i64, line: i64, name: &str) -> Shop {
        self.values.push((id, attribute, line, name.into()));
        self
    }

    pub(super) fn category(mut self, id: i64, name: &str) -> Shop {
        self.categories.push((id, name.into()));
        self
    }

    pub(super) fn tax(mut self, id: i64, kind: &'static str, amount: Value, included: bool) -> Shop {
        self.taxes.push((id, kind, amount, included, true));
        self
    }

    pub(super) fn speaking(mut self, languages: &[&'static str], english: &[(&str, &str)]) -> Shop {
        self.languages = languages.to_vec();
        self.english = english.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect();
        self
    }

    /// The same shop with references no other test uses.
    pub(super) fn tagged(mut self, tag: &str) -> Shop {
        for v in &mut self.variants {
            v.code = format!("{tag}-{}", v.id);
        }
        self
    }

    pub(super) fn at(&mut self, id: i64) -> &mut Variant {
        self.variants.iter_mut().find(|v| v.id == id).unwrap()
    }

    pub(super) fn reply_list(&self, odoo: &OdooDouble) {
        let rows: Vec<Value> = self
            .variants
            .iter()
            .map(|v| {
                json!({"id": v.id, "default_code": v.code, "name": v.name, "lst_price": v.price, "free_qty": v.stock,
                       "description_sale": char_field(&v.description), "virtual_available": v.stock,
                       "currency_id": [1, "PLN"], "sale_ok": v.on_sale})
            })
            .collect();
        odoo.reply(PRODUCT, "search_read", 200, json!(rows));
        odoo.reply(
            "res.currency",
            "search_read",
            200,
            json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
        );
    }

    /// Model and records of each call of the detail read, in order.
    pub(super) fn detail_answers(&self) -> Vec<(&'static str, Vec<Value>)> {
        let held: BTreeSet<i64> = self
            .variants
            .iter()
            .flat_map(|v| v.single.iter().chain(&v.choices))
            .copied()
            .collect();
        let values: Vec<_> = self.values.iter().filter(|(id, ..)| held.contains(id)).collect();
        let used: BTreeSet<i64> = values.iter().map(|(_, attribute, ..)| *attribute).collect();
        let codes = |language: &str| self.languages.iter().any(|code| code.starts_with(language));
        // English or not, once per language read.
        let passes: &[bool] = match (codes("pl"), codes("en")) {
            (true, true) => &[false, true],
            (false, true) => &[true],
            _ => &[false],
        };
        let say = |text: &str, english: bool| {
            let translated = self.english.get(text).filter(|_| english);
            char_field(translated.map_or(text, String::as_str))
        };
        let mut answers = vec![(
            "res.lang",
            self.languages
                .iter()
                .map(|code| json!({"id": 1, "code": code}))
                .collect(),
        )];
        for &en in passes {
            let rows = self.variants.iter().map(|v| {
                let all: Vec<i64> = v.single.iter().chain(&v.choices).copied().collect();
                json!({"id": v.id, "name": say(&v.name, en), "description_sale": say(&v.description, en),
                       "product_tmpl_id": [v.template, v.name], "product_template_attribute_value_ids": all,
                       "product_template_variant_value_ids": v.choices, "taxes_id": v.taxes,
                       "categ_id": v.category.map_or(json!(false), |id| json!([id, "All / Its name"]))})
            });
            answers.push((PRODUCT, rows.collect()));
        }
        for &en in passes {
            let rows = values.iter().map(|(id, attribute, line, name)| {
                json!({"id": id, "name": say(name, en), "attribute_id": [attribute, "A"],
                       "attribute_line_id": [line, "L"], "product_attribute_value_id": [id + 1000, name]})
            });
            answers.push(("product.template.attribute.value", rows.collect()));
        }
        for &en in passes {
            let rows = self
                .attributes
                .iter()
                .filter(|(id, ..)| used.contains(id))
                .map(|(id, name, mode)| json!({"id": id, "name": say(name, en), "create_variant": mode}));
            answers.push(("product.attribute", rows.collect()));
        }
        let categories: BTreeSet<i64> = self.variants.iter().filter_map(|v| v.category).collect();
        let rows = self.categories.iter().filter(|(id, _)| categories.contains(id));
        answers.push((
            "product.category",
            rows.map(|(id, name)| json!({"id": id, "name": char_field(name)}))
                .collect(),
        ));
        let taxes: BTreeSet<i64> = self.variants.iter().flat_map(|v| v.taxes.clone()).collect();
        let rows = self.taxes.iter().filter(|(id, ..)| taxes.contains(id));
        answers.push((
            "account.tax",
            rows.map(|(id, kind, amount, included, active)| {
                json!({"id": id, "amount_type": kind, "amount": amount, "price_include": included, "active": active})
            })
            .collect(),
        ));
        answers.retain(|(_, rows): &(_, Vec<Value>)| !rows.is_empty());
        answers
    }

    /// Queues the answers of the detail read, the last of them the one `fault` spoils.
    pub(super) fn reply_details(&self, odoo: &OdooDouble, fault: Option<(usize, Fault)>) {
        for (n, (model, mut rows)) in self.detail_answers().into_iter().enumerate() {
            let fault = fault.filter(|(call, _)| *call == n).map(|(_, fault)| fault);
            match fault {
                None => {}
                Some(Fault::Down) => {
                    odoo.reply(model, "search_read", 503, json!({"name": "down"}));
                    return;
                }
                Some(Fault::NoRecord) => {
                    rows.pop();
                }
                Some(Fault::NoField(field)) => {
                    let last = rows.last_mut().unwrap().as_object_mut().unwrap();
                    assert!(last.remove(field).is_some(), "{field} is not in the answer");
                }
            }
            odoo.reply(model, "search_read", 200, json!(rows));
            if fault.is_some() {
                return;
            }
        }
    }

    /// The products with their details, read over HTTP.
    pub(super) async fn read(&self) -> Vec<ErpProduct> {
        let odoo = OdooDouble::start().await;
        self.reply_list(&odoo);
        self.reply_details(&odoo, None);
        let adapter = odoo.odoo();
        let mut products = adapter.list_products().await.unwrap();
        let mut details = adapter.product_details(&products).await.unwrap();
        for p in &mut products {
            p.details = details.remove(&p.id).unwrap();
        }
        products
    }
}

/// Template 10 in two sizes and one material, and template 20 on its own.
pub(super) fn shirts() -> Shop {
    Shop::new()
        .attribute(1, "Size", "always")
        .attribute(2, "Material", "always")
        .value(101, 1, 11, "M")
        .value(102, 1, 11, "L")
        .value(103, 1, 11, "XL")
        .value(201, 2, 12, "Cotton")
        .variant(1, 10, "Shirt", &[201], &[101])
        .variant(2, 10, "Shirt", &[201], &[102])
        .variant(3, 20, "Mug", &[], &[])
}

pub(super) fn words(pl: Option<&str>, en: Option<&str>) -> LocalText {
    LocalText {
        pl: pl.map(Into::into),
        en: en.map(Into::into),
    }
}

pub(super) fn pl(value: &str) -> LocalText {
    words(Some(value), None)
}

/// The declarations and notes of `products`, each declaration one the store takes.
pub(super) fn sent(products: &[ErpProduct]) -> (BTreeMap<String, ProductDecl>, BTreeMap<String, String>) {
    let feed = feed(products);
    assert!(feed.skipped.is_empty(), "{:?}", feed.skipped);
    assert_eq!(store_refusal(&feed.decls), None);
    let decls = feed.decls.into_iter().map(|d| (d.external_ref.clone(), d)).collect();
    (decls, feed.notes)
}

pub(super) fn service(k: &Kit, adapter: Arc<dyn ErpAdapter>) -> Service {
    let service = Service::new(k.pool.clone());
    let _ = service.adapter.set(adapter);
    let _ = service.shipments.set(k.shipments.clone());
    let _ = service.catalog.set(k.store.clone());
    service
}

pub(super) async fn kept(pool: &PgPool, id: &str) -> Option<ErpDetails> {
    sqlx::query_scalar::<_, String>("SELECT details::text FROM erp.product_details WHERE source = $1 AND erp_id = $2")
        .bind(projection::SOURCE)
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
        .map(|d| serde_json::from_str(&d).unwrap())
}

/// A reference no other test uses.
pub(super) fn unique() -> String {
    format!("T-{}", uuid())
}
