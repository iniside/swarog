use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use serde_json::{json, Value};
use storeapi::{LocalText, MAX_FAMILY_VARIANTS, MAX_TITLE_BYTES};

use super::families::{plain, store_refusal, variant};
use super::sync::SYNC_SERIAL;
use super::*;
use crate::adapter::ErpDetails;
use crate::feed::feed;
use crate::odoo::double::OdooDouble;

const PRODUCT: &str = "product.product";
const VALUE: &str = "product.template.attribute.value";
const ATTRIBUTE: &str = "product.attribute";
const DETAIL_CALLS: [&str; 3] = [PRODUCT, VALUE, ATTRIBUTE];

#[derive(Clone)]
struct Variant {
    id: i64,
    code: String,
    template: i64,
    name: String,
    price: f64,
    on_sale: bool,
    stock: i64,
    /// Values alone on their line, then the ones on lines with more.
    single: Vec<i64>,
    choices: Vec<i64>,
}

/// An Odoo catalogue as its JSON-2 answers tell it.
#[derive(Clone, Default)]
struct Shop {
    variants: Vec<Variant>,
    /// Id, attribute, line and name; the shared attribute value is the id plus 1000.
    values: Vec<(i64, i64, i64, String)>,
    /// Id, name and `create_variant`.
    attributes: Vec<(i64, String, &'static str)>,
}

#[derive(Clone, Copy, Debug)]
enum Fault {
    Down,
    /// The last record is missing from the answer.
    NoRecord,
    /// The last record comes without this field.
    NoField(&'static str),
}

impl Shop {
    fn variant(mut self, id: i64, template: i64, name: &str, single: &[i64], choices: &[i64]) -> Shop {
        self.variants.push(Variant {
            id,
            code: format!("P{id}"),
            template,
            name: name.into(),
            price: 10.0,
            on_sale: true,
            stock: 3,
            single: single.to_vec(),
            choices: choices.to_vec(),
        });
        self
    }

    fn attribute(mut self, id: i64, name: &str, create_variant: &'static str) -> Shop {
        self.attributes.push((id, name.into(), create_variant));
        self
    }

    fn value(mut self, id: i64, attribute: i64, line: i64, name: &str) -> Shop {
        self.values.push((id, attribute, line, name.into()));
        self
    }

    /// The same shop with references no other test uses.
    fn tagged(mut self, tag: &str) -> Shop {
        for v in &mut self.variants {
            v.code = format!("{tag}-{}", v.id);
        }
        self
    }

    fn at(&mut self, id: i64) -> &mut Variant {
        self.variants.iter_mut().find(|v| v.id == id).unwrap()
    }

    fn reply_list(&self, odoo: &OdooDouble) {
        let rows: Vec<Value> = self
            .variants
            .iter()
            .map(|v| {
                json!({"id": v.id, "default_code": v.code, "name": v.name, "lst_price": v.price, "free_qty": v.stock,
                       "virtual_available": v.stock, "currency_id": [1, "PLN"], "sale_ok": v.on_sale})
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

    /// Queues the answers of the detail read, the last of them the one `fault` spoils.
    fn reply_details(&self, odoo: &OdooDouble, fault: Option<(usize, Fault)>) {
        let held: HashSet<i64> = self
            .variants
            .iter()
            .flat_map(|v| v.single.iter().chain(&v.choices))
            .copied()
            .collect();
        let answers: [Vec<Value>; 3] = [
            self.variants
                .iter()
                .map(|v| {
                    let all: Vec<i64> = v.single.iter().chain(&v.choices).copied().collect();
                    json!({"id": v.id, "product_tmpl_id": [v.template, v.name],
                           "product_template_attribute_value_ids": all,
                           "product_template_variant_value_ids": v.choices})
                })
                .collect(),
            self.values
                .iter()
                .filter(|(id, ..)| held.contains(id))
                .map(|(id, attribute, line, name)| {
                    json!({"id": id, "name": name, "attribute_id": [attribute, "A"], "attribute_line_id": [line, "L"],
                           "product_attribute_value_id": [id + 1000, name]})
                })
                .collect(),
            self.attributes
                .iter()
                .map(|(id, name, mode)| json!({"id": id, "name": name, "create_variant": mode}))
                .collect(),
        ];
        for (n, (model, mut rows)) in DETAIL_CALLS.into_iter().zip(answers).enumerate() {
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
    async fn read(&self) -> Vec<ErpProduct> {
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
fn shirts() -> Shop {
    Shop::default()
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

fn pl(value: &str) -> LocalText {
    LocalText {
        pl: Some(value.into()),
        en: None,
    }
}

fn sent(products: &[ErpProduct]) -> (BTreeMap<String, ProductDecl>, BTreeMap<String, String>) {
    let feed = feed(products);
    assert!(feed.skipped.is_empty(), "{:?}", feed.skipped);
    assert_eq!(store_refusal(&feed.decls), None);
    let decls = feed.decls.into_iter().map(|d| (d.external_ref.clone(), d)).collect();
    (decls, feed.notes)
}

fn service(k: &Kit, adapter: Arc<dyn ErpAdapter>) -> Service {
    let service = Service::new(k.pool.clone());
    let _ = service.adapter.set(adapter);
    let _ = service.shipments.set(k.shipments.clone());
    let _ = service.catalog.set(k.store.clone());
    service
}

async fn kept(pool: &PgPool, id: &str) -> Option<ErpDetails> {
    sqlx::query_scalar::<_, String>("SELECT details::text FROM erp.product_details WHERE source = $1 AND erp_id = $2")
        .bind(projection::SOURCE)
        .bind(id)
        .fetch_optional(pool)
        .await
        .unwrap()
        .map(|d| serde_json::from_str(&d).unwrap())
}

#[tokio::test]
async fn variants_of_a_template_are_one_family_and_their_titles_name_their_values() {
    let shop = shirts()
        .attribute(3, "Engraving", "no_variant")
        .value(301, 3, 13, "Yes")
        .value(302, 3, 13, "No")
        .variant(4, 30, "Ring", &[], &[301])
        .variant(5, 40, "Cap", &[201], &[]);
    let products = shop.read().await;
    let (decls, notes) = sent(&products);
    assert!(notes.is_empty(), "{notes:?}");
    for (code, size, value) in [("P1", "M", "1101"), ("P2", "L", "1102")] {
        let d = &decls[code];
        assert_eq!(d.title, format!("Shirt, {size}"));
        let group = d.group.as_ref().unwrap();
        assert_eq!((group.reference.as_str(), group.name.as_str()), ("10", "Shirt"));
        assert_eq!(d.axes.len(), 1, "a material with one value is no axis");
        assert_eq!((d.axes[0].axis.as_str(), d.axes[0].value.as_str()), ("1", value));
        assert_eq!(
            (&d.axes[0].axis_label, &d.axes[0].value_label),
            (&pl("Size"), &pl(size))
        );
    }
    for (code, title) in [("P3", "Mug"), ("P4", "Ring"), ("P5", "Cap")] {
        assert_eq!(decls[code].title, title);
        assert_eq!(decls[code].group, None, "{code} has no attribute that makes a family");
        assert!(decls[code].axes.is_empty());
    }
}

#[tokio::test]
async fn the_detail_read_asks_for_the_listed_ids_in_three_calls() {
    let shop = shirts();
    let odoo = OdooDouble::start().await;
    shop.reply_list(&odoo);
    shop.reply_details(&odoo, None);
    let adapter = odoo.odoo();
    let products = adapter.list_products().await.unwrap();
    let before = odoo.seen().len();
    adapter.product_details(&products).await.unwrap();
    let asked: Vec<Value> = odoo.seen()[before..].iter().map(|r| r.body["domain"].clone()).collect();
    assert_eq!(
        asked,
        [
            json!([["id", "in", [1, 2, 3]]]),
            json!([["id", "in", [101, 102, 201]]]),
            json!([["id", "in", [1, 2]]]),
        ]
    );
    let seen = odoo.seen().len();
    assert!(adapter.product_details(&[]).await.unwrap().is_empty());
    assert_eq!(odoo.seen().len(), seen, "no product, no call");

    odoo.delay_each(Duration::from_secs(5));
    shop.reply_details(&odoo, None);
    let slow = odoo.odoo().with_budget(Duration::from_millis(200));
    let err = slow.product_details(&products).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Unavailable(m) if m.contains("ran out of time")),
        "{err:?}"
    );
}

#[tokio::test]
async fn a_repeated_attribute_or_a_fourth_axis_leaves_every_variant_alone_with_a_note() {
    let mut shop = shirts()
        .attribute(3, "Colour", "always")
        .attribute(4, "Cut", "always")
        // Size a second time on template 30, with one value there.
        .value(111, 1, 31, "Tall")
        .value(112, 1, 32, "M")
        .value(113, 1, 32, "L")
        .variant(6, 30, "Coat", &[111], &[112])
        .variant(7, 30, "Coat", &[111], &[113]);
    // Template 40 has one line per attribute, each with a choice.
    for (attribute, name) in [(1, "S"), (2, "Wool"), (3, "Red"), (4, "Slim")] {
        shop = shop.value(400 + attribute, attribute, 40 + attribute, name);
    }
    shop = shop.value(405, 4, 44, "Wide");
    shop = shop
        .variant(8, 40, "Suit", &[], &[401, 402, 403, 404])
        .variant(9, 40, "Suit", &[], &[401, 402, 403, 405]);
    let (decls, notes) = sent(&shop.read().await);
    for (code, title, says) in [
        ("P6", "Coat, M", "attribute Size more than once"),
        ("P7", "Coat, L", "attribute Size more than once"),
        ("P8", "Suit, S, Wool, Red, Slim", "4 axes"),
        ("P9", "Suit, S, Wool, Red, Wide", "4 axes"),
    ] {
        assert_eq!(decls[code].title, title);
        assert_eq!(decls[code].group, None);
        assert!(decls[code].axes.is_empty());
        assert!(notes[code].contains(says), "{code}: {}", notes[code]);
    }
    assert!(decls["P1"].group.is_some(), "another template keeps its family");
    assert_eq!(notes.len(), 4);
}

#[tokio::test]
async fn of_a_family_over_the_limit_the_lowest_odoo_ids_stay_grouped() {
    let mut shop = Shop::default().attribute(1, "Size", "always");
    for n in 0..=MAX_FAMILY_VARIANTS as i64 {
        shop = shop
            .value(1000 + n, 1, 11, &format!("no {n}"))
            .variant(500 + n, 10, "Shirt", &[], &[1000 + n]);
    }
    let (decls, notes) = sent(&shop.read().await);
    let last = format!("P{}", 500 + MAX_FAMILY_VARIANTS);
    assert_eq!(notes.keys().collect::<Vec<_>>(), [&last]);
    for (code, d) in &decls {
        assert_eq!(d.group.is_none(), *code == last, "{code}");
    }
    assert_eq!(decls[&last].title, format!("Shirt, no {MAX_FAMILY_VARIANTS}"));
}

#[test]
fn a_title_over_the_cap_loses_the_end_of_the_name_and_keeps_the_values() {
    let titled = |name: String, values: &[&str]| {
        let mut p = variant("p", "g", "xl");
        p.details.group.as_mut().unwrap().name = "Coat".into();
        p.title = name;
        p.details.title_values = values.iter().map(|v| (*v).to_string()).collect();
        let (mut decls, notes) = sent(&[p]);
        let d = decls.remove("p").unwrap();
        assert_eq!(d.group.unwrap().name, "Coat");
        (d.title, notes.get("p").cloned().unwrap_or_default())
    };
    let fits = "x".repeat(MAX_TITLE_BYTES - ", XL".len());
    assert_eq!(titled(fits.clone(), &["XL"]), (format!("{fits}, XL"), String::new()));
    for len in [MAX_TITLE_BYTES / 2 - 1, MAX_TITLE_BYTES / 2, MAX_TITLE_BYTES] {
        let (title, note) = titled("ż".repeat(len), &["XL", "Red"]);
        assert!(title.len() <= MAX_TITLE_BYTES && title.starts_with('ż'), "{title}");
        assert!(title.ends_with("ż, XL, Red"), "{title}");
        assert!(note.contains("title shortened"), "{note}");
    }
    let long = "v".repeat(MAX_TITLE_BYTES);
    let (title, note) = titled("Winter coat".into(), &[&long]);
    assert!(
        title.starts_with("Winter coat, vvv") && title.len() <= MAX_TITLE_BYTES,
        "{title}"
    );
    assert!(note.contains("title values shortened"), "{note}");
}

#[tokio::test]
async fn a_detail_read_failing_at_any_call_keeps_the_families_and_sends_everything_else() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let tag = unique();
    let code = |id: i64| format!("{tag}-{id}");
    let odoo = OdooDouble::start().await;
    let erp = service(&k, Arc::new(odoo.odoo()));
    let before = k.synced().await;
    let pass = async |shop: &Shop, fault| {
        shop.reply_list(&odoo);
        shop.reply_details(&odoo, fault);
        odoo.reply("stock.picking", "search_read", 200, json!([]));
        k.make_sync_due().await;
        erp.run_sync().await
    };

    let faults = [
        (0, Fault::Down),
        (0, Fault::NoRecord),
        (0, Fault::NoField("product_tmpl_id")),
        (0, Fault::NoField("product_template_variant_value_ids")),
        (0, Fault::NoField("product_template_attribute_value_ids")),
        (1, Fault::Down),
        (1, Fault::NoRecord),
        (1, Fault::NoField("name")),
        (1, Fault::NoField("attribute_id")),
        (1, Fault::NoField("attribute_line_id")),
        (1, Fault::NoField("product_attribute_value_id")),
        (2, Fault::Down),
        (2, Fault::NoRecord),
        (2, Fault::NoField("name")),
        (2, Fault::NoField("create_variant")),
    ];
    // One product vanishes and one is new in each failing pass.
    let mut good = shirts();
    for n in 0..faults.len() as i64 {
        good = good.variant(100 + n, 10, "Shirt", &[201], &[103]);
    }
    let mut shop = good.tagged(&tag);
    pass(&shop, None).await.unwrap();
    assert_eq!(k.sent(&code(1)).title, "Shirt, M");
    let family = k.sent(&code(1)).group;
    assert!(family.is_some());

    for (n, fault) in faults.into_iter().enumerate() {
        let n = n as i64;
        let at = format!("{fault:?}");
        let gone = shop.variants.iter().position(|v| v.id == 100 + n).unwrap();
        shop.variants.remove(gone);
        shop = shop.variant(200 + n, 10, "Shirt", &[201], &[103]).tagged(&tag);
        let on_sale = n % 2 == 1;
        *shop.at(1) = Variant {
            price: 20.0 + n as f64,
            on_sale,
            stock: 10 + n,
            ..shop.at(1).clone()
        };

        let err = pass(&shop, Some(fault)).await.expect_err(&at);
        assert!(err.msg.contains(DETAIL_CALLS[fault.0]), "{at}: {}", err.msg);
        let shown: Option<String> = sqlx::query_scalar("SELECT last_error FROM erp.sync_state WHERE source = $1")
            .bind(projection::SOURCE)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(shown.as_deref(), Some(err.msg.as_str()), "{at}: the ERP page shows it");

        let first = k.sent(&code(1));
        assert_eq!(first.offer.price, 2_000 + 100 * n, "{at}");
        assert_eq!(first.offer.active, on_sale, "{at}");
        assert_eq!(k.store.level(&code(1)).map(|(level, _)| level), Some(10 + n), "{at}");
        assert_eq!((first.title.as_str(), &first.group), ("Shirt, M", &family), "{at}");
        assert_eq!(first.axes[0].value, "1101", "{at}");
        assert_eq!(k.sent(&code(2)).group, family, "{at}");
        let new = k.sent(&code(200 + n));
        assert_eq!(
            (new.title.as_str(), new.group),
            ("Shirt", None),
            "{at}: nothing is known of it"
        );
        let retired = k.store.0.lock().unwrap().retired.clone();
        assert!(
            retired.contains(&code(100 + n)),
            "{at}: the vanished product is retired"
        );
        assert_eq!(kept(&pool, &(100 + n).to_string()).await, None, "{at}");
        assert_eq!(
            kept(&pool, &(200 + n).to_string()).await,
            None,
            "{at}: a failed read keeps nothing"
        );
    }

    // A good read: a renamed value keeps its reference, and variant 2 has left the family.
    shop.values[0].3 = "Medium".into();
    shop.attributes[0].1 = "Fit".into();
    shop.at(2).choices.clear();
    pass(&shop, None).await.unwrap();
    let first = k.sent(&code(1));
    assert_eq!((first.title.as_str(), &first.group), ("Shirt, Medium", &family));
    assert_eq!(
        (first.axes[0].axis.as_str(), first.axes[0].value.as_str()),
        ("1", "1101")
    );
    assert_eq!(first.axes[0].axis_label, pl("Fit"));
    // Read whole and without a choice, it is out of the family, and a later failure keeps it out.
    for fault in [None, Some((0, Fault::Down))] {
        assert_eq!(pass(&shop, fault).await.is_ok(), fault.is_none());
        let second = k.sent(&code(2));
        assert_eq!((second.title.as_str(), second.group), ("Shirt", None));
        assert!(second.axes.is_empty());
    }
    k.restore_synced(before).await;
}

/// A reference no other test uses.
fn unique() -> String {
    format!("T-{}", uuid())
}

enum Answer {
    Whole,
    /// Leaves the last product out.
    Partial,
    Never,
}

/// The products of a test, with a detail read that answers as told.
struct Details {
    fake: FakeErp,
    products: Vec<ErpProduct>,
    answer: Answer,
}

#[async_trait]
impl ErpAdapter for Details {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.fake.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.fake.create_sales_order(order).await
    }
    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.confirm_sales_order(id).await
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        let bare = |p: &ErpProduct| ErpProduct {
            details: ErpDetails::default(),
            ..p.clone()
        };
        Ok(self.products.iter().map(bare).collect())
    }
    async fn product_details(&self, _: &[ErpProduct]) -> Result<BTreeMap<String, ErpDetails>, ErpError> {
        let answered = match self.answer {
            Answer::Whole => self.products.len(),
            Answer::Partial => self.products.len() - 1,
            Answer::Never => std::future::pending().await,
        };
        let products = self.products[..answered].iter();
        Ok(products.map(|p| (p.id.clone(), p.details.clone())).collect())
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.fake.done_pickings().await
    }
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.fake.anonymize_customer(customer).await
    }
}

#[tokio::test]
async fn kept_details_follow_the_product_and_the_list_rules_when_the_read_is_partial_or_hangs() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let g = unique();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| format!("{g}-{n}"));
    let before = k.synced().await;
    let pass = async |products: &[ErpProduct], answer| {
        let details = Details {
            fake: FakeErp::new(pool.clone()),
            products: products.to_vec(),
            answer,
        };
        k.make_sync_due().await;
        service(&k, Arc::new(details)).run_sync().await
    };
    // b holds a's value, so it is kept as a duplicate.
    let mut products = vec![
        variant(&a, &g, "oak"),
        variant(&b, &g, "oak"),
        variant(&c, &g, "ash"),
        plain(&d),
    ];
    pass(&products, Answer::Whole).await.unwrap();

    // a and c swap their references and get a new price; d would join the family.
    products[0].external_ref = c.clone();
    products[2].external_ref = a.clone();
    products[3] = variant(&d, &g, "elm");
    for (n, answer) in [Answer::Partial, Answer::Never].into_iter().enumerate() {
        let price = 200 + n as i64;
        for p in &mut products {
            p.price = Some(price);
        }
        let says = match answer {
            Answer::Never => "product details call timed out",
            _ => "left out product",
        };
        let err = pass(&products, answer).await.expect_err(says);
        assert!(err.msg.contains(says), "{}", err.msg);
        for r in [&a, &b, &c, &d] {
            assert_eq!(k.sent(r).offer.price, price, "{r}");
        }
        assert_eq!(k.sent(&c).axes[0].value, "oak", "details stay with their product");
        assert_eq!(k.sent(&a).axes[0].value, "ash");
        assert_eq!(k.sent(&b).group, None, "a kept duplicate is still sent alone");
        assert!(k.note(&b).await.unwrap().contains("same axis values as"));
        assert_eq!(k.sent(&d).group, None);
        assert_eq!(
            kept(&pool, &d).await,
            Some(ErpDetails::default()),
            "nothing new is kept"
        );
    }
    let held: bool = sqlx::query_scalar("SELECT lease_until > now() FROM erp.sync_state WHERE source = $1")
        .bind(projection::SOURCE)
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE erp.sync_state SET lease_until = to_timestamp(0), due = false WHERE source = $1")
        .bind(projection::SOURCE)
        .execute(&pool)
        .await
        .unwrap();
    assert!(
        held,
        "a detail read that timed out holds the claim, as any call of the pass"
    );

    pass(&products, Answer::Whole).await.unwrap();
    assert!(k.sent(&d).group.is_some());
    k.restore_synced(before).await;
}
