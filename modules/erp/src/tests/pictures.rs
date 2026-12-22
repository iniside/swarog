use std::collections::BTreeMap;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use storeapi::{LocalText, MAX_IMAGE_BYTES};

use super::media::{media_kit_of, MediaKit};
use super::shop::{unique, words};
use super::sync::SYNC_SERIAL;
use super::*;
use crate::media::sha256_hex;
use crate::odoo::double::{OdooDouble, Recorded};

const PRODUCT: &str = "product.product";
const TEMPLATE: &str = "product.template";

struct Attachment {
    id: i64,
    model: &'static str,
    record: i64,
    field: &'static str,
    checksum: String,
    size: usize,
    /// What a download answers; Odoo sends nothing for a file its filestore has lost.
    bytes: Vec<u8>,
}

#[derive(Default)]
struct Catalogue {
    /// Id, reference, template and the display name per language.
    products: Vec<(i64, String, i64, LocalText)>,
    attachments: Vec<Attachment>,
    /// The model whose attachments cannot be listed.
    unlisted: Option<&'static str>,
    downloads_hang: bool,
}

impl Catalogue {
    fn rows(&self, body: &Value) -> Value {
        let only = body["domain"][0][2].as_array();
        let english = body["context"]["lang"] == "en_US";
        let rows = self
            .products
            .iter()
            .filter(|(id, ..)| only.is_none_or(|ids| ids.contains(&json!(id))))
            .map(|(id, code, template, name)| {
                let name = if english { &name.en } else { &name.pl };
                json!({"id": id, "default_code": code, "product_tmpl_id": [template, "T"], "display_name": name,
                       "name": name, "description_sale": false, "lst_price": 10.0, "free_qty": 3, "virtual_available": 3,
                       "currency_id": [1, "PLN"], "sale_ok": true, "categ_id": false, "taxes_id": [],
                       "product_template_attribute_value_ids": [], "product_template_variant_value_ids": []})
            });
        rows.collect()
    }

    fn listed(&self, body: &Value) -> (u16, Value) {
        let domain = &body["domain"];
        assert_eq!(
            (&domain[0][0], &domain[1][0], &domain[2][0]),
            (&json!("res_model"), &json!("res_field"), &json!("res_id"))
        );
        if self.unlisted.is_some_and(|model| domain[0][2] == model) {
            return (503, json!({"name": "down"}));
        }
        let asked = |term: usize, value: Value| domain[term][2].as_array().unwrap().contains(&value);
        let mut found: Vec<&Attachment> = self
            .attachments
            .iter()
            .filter(|a| domain[0][2] == a.model && asked(1, json!(a.field)) && asked(2, json!(a.record)))
            .collect();
        assert_eq!(body["order"], "id desc");
        found.sort_by_key(|a| std::cmp::Reverse(a.id));
        let rows = found.iter().map(|a| {
            json!({"id": a.id, "res_id": a.record, "res_field": a.field, "checksum": a.checksum, "file_size": a.size})
        });
        (200, rows.collect())
    }

    fn download(&self, body: &Value) -> Option<(u16, Value)> {
        if self.downloads_hang {
            return None;
        }
        let domain = &body["domain"];
        assert_eq!((&domain[0][0], &domain[1][0]), (&json!("id"), &json!("checksum")));
        let rows = self
            .attachments
            .iter()
            .filter(|a| domain[0][2] == a.id && domain[1][2] == a.checksum)
            .map(|a| json!({"id": a.id, "datas": STANDARD.encode(&a.bytes)}));
        Some((200, rows.collect()))
    }
}

fn is_download(r: &Recorded) -> bool {
    r.path.contains("ir.attachment") && r.body["fields"] == json!(["datas"])
}

struct Odoo {
    double: OdooDouble,
    catalogue: Arc<Mutex<Catalogue>>,
    tag: String,
}

impl Odoo {
    async fn start() -> Odoo {
        let double = OdooDouble::start().await;
        let catalogue: Arc<Mutex<Catalogue>> = Arc::default();
        let c = catalogue.clone();
        double.answer(PRODUCT, move |body| Some((200, c.lock().unwrap().rows(body))));
        let c = catalogue.clone();
        double.answer("ir.attachment", move |body| {
            let c = c.lock().unwrap();
            if body["fields"] == json!(["datas"]) {
                c.download(body)
            } else {
                Some(c.listed(body))
            }
        });
        for (model, rows) in [
            (
                "res.lang",
                json!([{"id": 1, "code": "en_US"}, {"id": 2, "code": "pl_PL"}]),
            ),
            ("res.currency", json!([{"id": 1, "name": "PLN", "decimal_places": 2}])),
            ("stock.picking", json!([])),
        ] {
            double.answer(model, move |_| Some((200, rows.clone())));
        }
        Odoo {
            double,
            catalogue,
            tag: unique(),
        }
    }

    fn code(&self, id: i64) -> String {
        format!("{}-{id}", self.tag)
    }

    fn product(&self, id: i64, template: i64, pl: &str, en: &str) -> String {
        let code = self.code(id);
        let name = words(Some(pl), Some(en));
        let mut c = self.catalogue.lock().unwrap();
        c.products.push((id, code.clone(), template, name));
        code
    }

    /// Puts a picture on a record's image field, in place of the one with the same id.
    fn picture(&self, id: i64, (model, record, field): (&'static str, i64, &'static str), bytes: &[u8]) {
        self.picture_of(id, (model, record, field), bytes, bytes.len());
    }

    fn picture_of(
        &self,
        id: i64,
        (model, record, field): (&'static str, i64, &'static str),
        bytes: &[u8],
        size: usize,
    ) {
        let mut c = self.catalogue.lock().unwrap();
        c.attachments.retain(|a| a.id != id);
        c.attachments.push(Attachment {
            id,
            model,
            record,
            field,
            checksum: format!("{}-{}", self.tag, sha256_hex(bytes)),
            size,
            bytes: bytes.to_vec(),
        });
    }

    fn change(&self, change: impl FnOnce(&mut Catalogue)) {
        change(&mut self.catalogue.lock().unwrap());
    }

    fn downloads(&self) -> usize {
        self.double.seen().iter().filter(|r| is_download(r)).count()
    }

    /// The id of the listed picture of each product, with whether it can be used.
    async fn chosen(&self) -> BTreeMap<String, Option<(i64, bool)>> {
        let lists = self.double.odoo().product_media().await.unwrap();
        let chosen = lists.into_iter().map(|(code, list)| {
            assert!(list.len() < 2);
            let picture = list.first().map(|m| {
                let id = m.key.split(':').next().unwrap().parse().unwrap();
                (id, m.unusable.is_none())
            });
            (code, picture)
        });
        chosen.collect()
    }
}

const OVER: usize = MAX_IMAGE_BYTES + 1;

fn own(record: i64) -> (&'static str, i64, &'static str) {
    (PRODUCT, record, "image_variant_1920")
}

fn own_smaller(record: i64) -> (&'static str, i64, &'static str) {
    (PRODUCT, record, "image_variant_1024")
}

fn shared(record: i64) -> (&'static str, i64, &'static str) {
    (TEMPLATE, record, "image_1920")
}

fn shared_smaller(record: i64) -> (&'static str, i64, &'static str) {
    (TEMPLATE, record, "image_1024")
}

#[tokio::test]
async fn a_variant_shows_its_own_picture_else_its_templates_in_the_size_that_fits() {
    let odoo = Odoo::start().await;
    for (id, template) in [(1, 10), (2, 10), (3, 20), (4, 30), (5, 40), (6, 50), (7, 60)] {
        odoo.product(id, template, "Koszulka", "Shirt");
    }
    odoo.picture(100, shared(10), b"template");
    odoo.picture(101, own(1), b"own");
    // Product 3: over the limit, with a smaller size.
    odoo.picture_of(102, own(3), b"big", OVER);
    odoo.picture(103, own_smaller(3), b"smaller");
    // Product 4: both sizes over it. Its template's picture is not the variant's.
    odoo.picture_of(104, own(4), b"big", OVER);
    odoo.picture_of(105, own_smaller(4), b"big", OVER);
    odoo.picture(106, shared(30), b"template");
    // Product 5: exactly at the limit. Product 6: an attachment without content is no picture.
    odoo.picture_of(107, shared(40), b"limit", MAX_IMAGE_BYTES);
    odoo.picture(108, shared_smaller(40), b"smaller");
    odoo.picture(109, own(6), b"");
    // Of two attachments of one field Odoo shows the older.
    odoo.picture(111, shared(60), b"newer");
    odoo.picture(110, shared(60), b"older");

    let expected = [
        (1, Some((101, true))),
        (2, Some((100, true))),
        (3, Some((103, true))),
        (4, Some((104, false))),
        (5, Some((107, true))),
        (6, None),
        (7, Some((110, true))),
    ];
    let expected: BTreeMap<_, _> = expected.map(|(id, picture)| (odoo.code(id), picture)).into();
    assert_eq!(odoo.chosen().await, expected);
    assert_eq!(odoo.downloads(), 0, "a list asks for no bytes");
}

#[tokio::test]
async fn a_picture_is_described_by_the_variants_name_in_each_language() {
    let odoo = Odoo::start().await;
    let both = odoo.product(1, 10, "Koszulka (Czerwony)", "Shirt (Red)");
    let same = odoo.product(2, 20, "Kubek", "Kubek");
    let nameless = odoo.product(3, 30, " ", " ");
    odoo.product(4, 40, "Czapka", "Cap");
    odoo.product(5, 50, "Czapka", "Cap");
    odoo.change(|c| c.products[4].1 = c.products[3].1.clone());
    for template in [10, 20, 30, 40, 50] {
        odoo.picture(100 + template, shared(template), b"x");
    }
    let lists = odoo.double.odoo().product_media().await.unwrap();
    let alt = |code: &String| lists[code][0].alt.clone();
    assert_eq!(alt(&both), words(Some("Koszulka (Czerwony)"), Some("Shirt (Red)")));
    assert_eq!(alt(&same), words(None, Some("Kubek")));
    assert_eq!(alt(&nameless), words(Some(&nameless), None));
    assert_eq!(lists.len(), 3, "two products under one reference are not touched");
    let named = odoo
        .double
        .seen()
        .into_iter()
        .filter(|r| r.body["fields"] == json!(["display_name"]));
    assert!(named
        .map(|r| r.body["context"]["display_default_code"].clone())
        .eq([json!(false), json!(false)]));
}

/// A store fed by this Odoo, whose answers have half a second.
async fn fed(pool: &PgPool, odoo: &Odoo) -> (MediaKit, Vec<(String, bool)>) {
    let adapter = odoo.double.odoo().with_budget(Duration::from_millis(500));
    let m = media_kit_of(pool, Arc::new(adapter)).await;
    let before = m.k.synced().await;
    (m, before)
}

#[tokio::test]
async fn an_unchanged_catalogue_downloads_nothing_and_a_changed_picture_only_itself() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let odoo = Odoo::start().await;
    let [a, b, c] = [(1, 10), (2, 10), (3, 20)].map(|(id, t)| odoo.product(id, t, "Koszulka", "Shirt"));
    odoo.picture(100, shared(10), b"template");
    odoo.picture(101, own(3), b"own");
    let (m, before) = fed(&pool, &odoo).await;

    assert_eq!(m.pass().await.error, None);
    let list = |bytes: &[u8]| Some(vec![sha256_hex(bytes)]);
    assert_eq!(
        [&a, &b, &c].map(|r| m.list(r)),
        [list(b"template"), list(b"template"), list(b"own")]
    );
    assert_eq!(odoo.downloads(), 2, "variants share their template's picture");
    assert_eq!(m.pass().await.sent, 0);
    // A renamed product has another alt text and the same picture.
    odoo.change(|c| c.products[0].3 = words(Some("Bluza"), Some("Sweatshirt")));
    assert_eq!(m.pass().await.sent, 1);
    assert_eq!(odoo.downloads(), 2);

    odoo.picture(101, own(3), b"another");
    assert_eq!(m.pass().await.error, None);
    assert_eq!((m.list(&c), odoo.downloads()), (list(b"another"), 3));

    // The store dropped a file no product showed, and one is to show it again.
    m.store.state.lock().unwrap().files.remove(&sha256_hex(b"template"));
    odoo.change(|c| c.products[1].3 = words(Some("Bluza"), None));
    m.pass().await;
    assert_eq!((m.list(&b), odoo.downloads()), (list(b"template"), 4));

    odoo.change(|c| c.attachments.clear());
    m.pass().await;
    m.k.restore_synced(before).await;
    assert_eq!([&a, &b, &c].map(|r| m.list(r)), [(); 3].map(|()| Some(Vec::new())));
    assert_eq!(odoo.downloads(), 4);
}

#[tokio::test]
async fn a_refused_picture_and_one_over_the_limit_are_not_downloaded_again() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let odoo = Odoo::start().await;
    let [refused, over, good] = [1, 2, 3].map(|id| odoo.product(id, id * 10, "Koszulka", "Shirt"));
    odoo.picture(101, own(1), b"bad");
    odoo.picture_of(102, own(2), b"big", OVER);
    odoo.picture(103, own(3), b"good");
    let (m, before) = fed(&pool, &odoo).await;

    let first = m.pass().await;
    let reason: Vec<String> = sqlx::query_scalar("SELECT refused FROM erp.media_files WHERE key LIKE $1")
        .bind(format!("102:{}%", odoo.tag))
        .fetch_all(&pool)
        .await
        .unwrap();
    // Both lists travel again, for their new alt texts.
    odoo.change(|c| c.products.iter_mut().for_each(|p| p.3 = words(Some("Bluza"), None)));
    let second = m.pass().await;
    m.k.restore_synced(before).await;

    assert!(first.error.expect("the refusal is reported").contains(&refused));
    assert_eq!((second.error, second.sent), (None, 3));
    assert_eq!(odoo.downloads(), 2, "the refused one once, the big one never");
    assert_eq!([&refused, &over].map(|r| m.list(r)), [(); 2].map(|()| Some(Vec::new())));
    assert_eq!(m.list(&good), Some(vec![sha256_hex(b"good")]));
    assert!(reason[0].contains(&OVER.to_string()), "{reason:?}");
}

#[tokio::test]
async fn a_picture_list_that_cannot_be_read_removes_no_picture() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let odoo = Odoo::start().await;
    let [own_one, shared_one] = [(1, 10), (2, 20)].map(|(id, t)| odoo.product(id, t, "Koszulka", "Shirt"));
    odoo.picture(101, own(1), b"own");
    odoo.picture(102, shared(20), b"template");
    let (m, before) = fed(&pool, &odoo).await;
    m.pass().await;
    let lists = m.store.state.lock().unwrap().lists.clone();

    let mut failed = Vec::new();
    for model in [PRODUCT, TEMPLATE] {
        odoo.change(|c| c.unlisted = Some(model));
        m.sync().await;
        failed.push(m.svc.run_media().await);
    }
    let kept = m.store.state.lock().unwrap().lists.clone();
    odoo.change(|c| c.unlisted = None);
    let healed = m.pass().await;
    m.k.restore_synced(before).await;

    for outcome in failed {
        assert!(outcome.unwrap_err().msg.contains("ir.attachment"));
    }
    assert!(!lists[&own_one].is_empty() && !lists[&shared_one].is_empty());
    assert_eq!(kept, lists);
    assert_eq!((healed.sent, odoo.downloads()), (0, 2));
}

#[tokio::test]
async fn a_hung_or_broken_download_holds_up_no_stock_and_is_tried_again() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let odoo = Odoo::start().await;
    let a = odoo.product(1, 10, "Koszulka", "Shirt");
    // The filestore has lost the file.
    odoo.picture_of(101, own(1), b"", 4);
    let (m, before) = fed(&pool, &odoo).await;
    let lost = m.pass().await;

    odoo.picture(101, own(1), b"real");
    odoo.change(|c| c.downloads_hang = true);
    m.sync().await;
    let asked = odoo.downloads();
    m.store.state.lock().unwrap().stock.clear();
    let during = async {
        while odoo.downloads() == asked {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        m.sync().await;
        m.store.state.lock().unwrap().stock.contains(&a)
    };
    let (hung, stock) = tokio::join!(m.svc.run_media(), during);
    odoo.change(|c| c.downloads_hang = false);
    let healed = m.pass().await;
    m.k.restore_synced(before).await;

    assert!(lost.error.unwrap().contains("has 0 bytes, listed with 4"));
    assert!(hung.unwrap().unwrap().error.unwrap().contains("ran out of time"));
    assert!(stock, "a sync that starts during the download sends stock");
    assert_eq!((healed.error, m.list(&a)), (None, Some(vec![sha256_hex(b"real")])));
}
