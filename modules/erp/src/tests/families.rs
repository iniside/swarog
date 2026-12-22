use std::collections::HashSet;

use storeapi::{
    AxisValue, Category, LocalText, ProductGroup, CURRENCY_CODE_BYTES, MAX_AXIS_BYTES, MAX_AXIS_LABEL_BYTES,
    MAX_AXIS_VALUE_BYTES, MAX_CATEGORY_NAME_BYTES, MAX_CATEGORY_REF_BYTES, MAX_DESCRIPTION_BYTES,
    MAX_EXTERNAL_REF_BYTES, MAX_FAMILY_VARIANTS, MAX_FEED_BATCH, MAX_GROUP_NAME_BYTES, MAX_GROUP_REF_BYTES,
    MAX_LOCAL_DESCRIPTION_BYTES, MAX_LOCAL_TITLE_BYTES, MAX_PRICE, MAX_PRODUCT_AXES, MAX_TITLE_BYTES, MAX_VAT_RATE_BP,
};

use super::sync::SYNC_SERIAL;
use super::*;
use crate::adapter::ErpDetails;
use crate::feed::feed;

/// What the store's `upsert_products` refuses a whole call for (`modules/store/src/catalog.rs`,
/// `families.rs`), so a test fails when the sync lets such a product through.
pub(super) fn store_refusal(decls: &[ProductDecl]) -> Option<String> {
    fn line(v: &str, cap: usize) -> bool {
        !v.is_empty() && v.len() <= cap && !v.chars().any(char::is_control)
    }
    fn lines(t: &LocalText, cap: usize) -> bool {
        [&t.pl, &t.en].into_iter().flatten().all(|v| line(v, cap))
    }
    let text = |v: &String| {
        !v.is_empty()
            && v.len() <= MAX_LOCAL_DESCRIPTION_BYTES
            && !v.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
    };
    if decls.len() > MAX_FEED_BATCH {
        return Some("batch too large".into());
    }
    let mut refs = HashSet::new();
    let mut taken = HashSet::new();
    let mut members: HashMap<&str, usize> = HashMap::new();
    for d in decls {
        let r = &d.external_ref;
        let o = &d.offer;
        let sale = !r.is_empty()
            && r.len() <= MAX_EXTERNAL_REF_BYTES
            && !r.contains('\0')
            && refs.insert(r)
            && !d.title.is_empty()
            && d.title.len() <= MAX_TITLE_BYTES
            && !d.title.contains('\0')
            && d.description.len() <= MAX_DESCRIPTION_BYTES
            && !d.description.contains('\0')
            && (0..=MAX_PRICE).contains(&o.price)
            && o.currency.len() == CURRENCY_CODE_BYTES
            && o.currency.bytes().all(|c| c.is_ascii_uppercase());
        let mut names = HashSet::new();
        let details = d.group.as_ref().map_or(d.axes.is_empty(), |g| {
            line(&g.reference, MAX_GROUP_REF_BYTES) && line(&g.name, MAX_GROUP_NAME_BYTES)
        }) && d.axes.len() <= MAX_PRODUCT_AXES
            && d.axes.iter().all(|a| {
                line(&a.axis, MAX_AXIS_BYTES)
                    && line(&a.value, MAX_AXIS_VALUE_BYTES)
                    && lines(&a.axis_label, MAX_AXIS_LABEL_BYTES)
                    && lines(&a.value_label, MAX_AXIS_LABEL_BYTES)
                    && names.insert(&a.axis)
            })
            && d.category
                .as_ref()
                .is_none_or(|c| line(&c.reference, MAX_CATEGORY_REF_BYTES) && lines(&c.name, MAX_CATEGORY_NAME_BYTES))
            && d.vat_rate_bp.is_none_or(|v| v <= MAX_VAT_RATE_BP)
            && lines(&d.texts.title, MAX_LOCAL_TITLE_BYTES)
            && [&d.texts.description.pl, &d.texts.description.en]
                .into_iter()
                .flatten()
                .all(text);
        let grouped = d.group.as_ref().is_none_or(|g| {
            let mut key: Vec<_> = d.axes.iter().map(|a| (&a.axis, &a.value)).collect();
            key.sort();
            let count = members.entry(&g.reference).or_default();
            *count += 1;
            *count <= MAX_FAMILY_VARIANTS && taken.insert((&g.reference, key))
        });
        if !(sale && details && grouped) {
            return Some(format!("the store refuses {r:?}"));
        }
    }
    None
}

/// The fake ERP with a product list of the test's own: what Postgres cannot hold, a NUL byte,
/// and lists too long to leave in the shared fake tables.
struct Listed {
    fake: FakeErp,
    products: Vec<ErpProduct>,
}

#[async_trait]
impl ErpAdapter for Listed {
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
        Ok(self.products.clone())
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.fake.done_pickings().await
    }
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.fake.anonymize_customer(customer).await
    }
}

impl Kit {
    /// The group reference the store was last sent for a product.
    pub(crate) fn sent_group(&self, external_ref: &str) -> Option<String> {
        self.sent(external_ref).group.map(|g| g.reference)
    }

    /// One pass over `products` as the whole ERP list. The sync's own list of what it has sent is
    /// put back afterwards: a product another run sent is not in `products`, and a retirement only
    /// the fake store hears of would keep the next real pass from retiring it.
    pub(super) async fn sync_listed(&self, products: &[ErpProduct]) {
        self.sync_passes(&[products]).await;
    }

    /// One pass per list, each as the whole ERP list, with the sync's own list kept between them.
    pub(super) async fn sync_passes(&self, passes: &[&[ErpProduct]]) {
        let before = self.synced().await;
        let mut outcomes = Vec::new();
        for products in passes {
            self.make_sync_due().await;
            outcomes.push(self.listed_service(products).run_sync().await);
        }
        self.restore_synced(before).await;
        for outcome in outcomes {
            assert!(matches!(outcome.unwrap(), SyncRun::Ran(_)));
        }
    }

    /// The sync's own list of what it has sent, and whether each is still on sale.
    pub(super) async fn synced(&self) -> Vec<(String, bool)> {
        sqlx::query_as("SELECT external_ref, retired_at IS NULL FROM erp.synced_products")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    pub(super) async fn restore_synced(&self, before: Vec<(String, bool)>) {
        let known: Vec<&str> = before.iter().map(|(r, _)| r.as_str()).collect();
        let live: Vec<&str> = before
            .iter()
            .filter(|(_, live)| *live)
            .map(|(r, _)| r.as_str())
            .collect();
        sqlx::query("DELETE FROM erp.synced_products WHERE NOT (external_ref = ANY($1::text[]))")
            .bind(&known)
            .execute(&self.pool)
            .await
            .unwrap();
        sqlx::query("UPDATE erp.synced_products SET retired_at = NULL WHERE external_ref = ANY($1::text[])")
            .bind(&live)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// A service of this kit's store whose ERP list is `products`; its next pass is due.
    fn listed_service(&self, products: &[ErpProduct]) -> Service {
        let service = Service::new(self.pool.clone());
        let _ = service.adapter.set(Arc::new(Listed {
            fake: FakeErp::new(self.pool.clone()),
            products: products.to_vec(),
        }));
        let _ = service.shipments.set(self.shipments.clone());
        let _ = service.catalog.set(self.store.clone());
        service
    }

    pub(super) fn sent(&self, external_ref: &str) -> ProductDecl {
        self.store.0.lock().unwrap().products[external_ref].clone()
    }

    pub(super) async fn note(&self, external_ref: &str) -> Option<String> {
        sqlx::query_scalar("SELECT note FROM erp.product_notes WHERE source = $1 AND external_ref = $2")
            .bind(projection::SOURCE)
            .bind(external_ref)
            .fetch_optional(&self.pool)
            .await
            .unwrap()
    }
}

pub(super) fn plain(external_ref: &str) -> ErpProduct {
    ErpProduct {
        id: external_ref.replace('\0', "0"),
        external_ref: external_ref.into(),
        title: "Knife".into(),
        description: String::new(),
        price: Some(100),
        currency: "PLN".into(),
        active: true,
        level: 3,
        details: ErpDetails::default(),
    }
}

fn axis(name: &str, value: &str) -> AxisValue {
    AxisValue {
        axis: name.into(),
        value: value.into(),
        axis_label: LocalText::default(),
        value_label: LocalText::default(),
    }
}

fn pl(value: impl Into<String>) -> LocalText {
    LocalText {
        pl: Some(value.into()),
        en: None,
    }
}

pub(super) fn variant(external_ref: &str, group: &str, value: &str) -> ErpProduct {
    let mut p = plain(external_ref);
    p.details.group = Some(ProductGroup {
        reference: group.into(),
        name: "Knives".into(),
    });
    p.details.axes = vec![axis("wood", value)];
    p
}

#[tokio::test]
async fn each_limit_costs_only_its_own_detail_and_the_rest_syncs() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let tag = unique_ref();
    let over = |cap: usize| "ż".repeat(cap / 2 + 1);
    // Name, the defect, and a word the note has to say ("" for a defect that leaves no note).
    type Defect = (&'static str, Box<dyn Fn(&mut ErpProduct)>, &'static str);
    let defects: Vec<Defect> = vec![
        ("clean", Box::new(|_| {}), ""),
        (
            "crlf",
            Box::new(|p| {
                p.description = "a\r\nb".into();
                p.details.texts.description = pl("a\r\nb");
            }),
            "",
        ),
        (
            "desc",
            Box::new(move |p| p.description = over(MAX_DESCRIPTION_BYTES)),
            "description shortened",
        ),
        (
            "desc-nul",
            Box::new(|p| p.description = "a\0b".into()),
            "description: characters",
        ),
        (
            "text-title",
            Box::new(move |p| p.details.texts.title = pl(over(MAX_LOCAL_TITLE_BYTES))),
            "title (pl) shortened",
        ),
        (
            "text-title-control",
            Box::new(|p| p.details.texts.title = pl("a\nb")),
            "title (pl): characters",
        ),
        (
            "text-desc",
            Box::new(move |p| p.details.texts.description = pl(over(MAX_LOCAL_DESCRIPTION_BYTES))),
            "description (pl) shortened",
        ),
        (
            "text-desc-control",
            Box::new(|p| p.details.texts.description = pl("a\u{1}b")),
            "description (pl): characters",
        ),
        (
            "group-name",
            Box::new(move |p| p.details.group.as_mut().unwrap().name = over(MAX_GROUP_NAME_BYTES)),
            "group name shortened",
        ),
        (
            "group-name-nul",
            Box::new(|p| p.details.group.as_mut().unwrap().name = "\0".into()),
            "the group has no name",
        ),
        (
            "group-ref",
            Box::new(move |p| p.details.group.as_mut().unwrap().reference = over(MAX_GROUP_REF_BYTES)),
            "group reference",
        ),
        (
            "axes",
            Box::new(|p| p.details.axes = (0..=MAX_PRODUCT_AXES).map(|n| axis(&format!("a{n}"), "v")).collect()),
            "more than",
        ),
        (
            "axis-name",
            Box::new(move |p| p.details.axes[0].axis = over(MAX_AXIS_BYTES)),
            "an axis must be",
        ),
        (
            "axis-value",
            Box::new(move |p| p.details.axes[0].value = over(MAX_AXIS_VALUE_BYTES)),
            "an axis must be",
        ),
        (
            "axis-twice",
            Box::new(|p| p.details.axes.push(axis("wood", "other"))),
            "appears twice",
        ),
        ("no-group", Box::new(|p| p.details.group = None), "need a group"),
        (
            "label",
            Box::new(move |p| p.details.axes[0].value_label = pl(over(MAX_AXIS_LABEL_BYTES))),
            "axis value label (pl) shortened",
        ),
        (
            "category-name",
            Box::new(move |p| {
                p.details.category = Some(Category {
                    reference: "c".into(),
                    name: pl(over(MAX_CATEGORY_NAME_BYTES)),
                })
            }),
            "category name (pl) shortened",
        ),
        (
            "category-ref",
            Box::new(move |p| {
                p.details.category = Some(Category {
                    reference: over(MAX_CATEGORY_REF_BYTES),
                    name: pl("n"),
                })
            }),
            "category left out",
        ),
        (
            "vat",
            Box::new(|p| p.details.vat_rate_bp = Some(MAX_VAT_RATE_BP + 1)),
            "VAT rate left out",
        ),
    ];
    let mut products: Vec<ErpProduct> = defects
        .iter()
        .map(|(name, spoil, _)| {
            let mut p = variant(&format!("{tag}-{name}"), &format!("{tag}-{name}"), "oak");
            spoil(&mut p);
            p
        })
        .collect();
    let title_nul = format!("{tag}-title-nul");
    products.push(ErpProduct {
        title: "a\0b".into(),
        ..plain(&title_nul)
    });
    let ref_nul = format!("{tag}\0ref");
    products.push(plain(&ref_nul));

    k.sync_listed(&products).await;

    for (name, _, says) in &defects {
        let r = format!("{tag}-{name}");
        assert_eq!(
            k.store.level(&r).map(|(level, _)| level),
            Some(3),
            "{name} syncs with its stock"
        );
        assert_eq!(k.sent(&r).offer.price, 100, "{name} syncs with its price");
        match (k.note(&r).await, *says) {
            (None, "") => {}
            (Some(note), says) if !says.is_empty() && note.contains(says) => {}
            (note, _) => panic!("{name}: note {note:?}, expected {says:?}"),
        }
    }
    let sent = |name: &str| k.sent(&format!("{tag}-{name}"));
    assert_eq!(sent("crlf").description, "a\nb");
    assert_eq!(sent("crlf").texts.description, pl("a\nb"));
    assert_eq!(sent("desc").description, "ż".repeat(MAX_DESCRIPTION_BYTES / 2));
    assert_eq!(sent("desc-nul").description, "ab");
    assert_eq!(sent("text-title-control").texts.title, pl("a b"));
    for alone in [
        "group-name-nul",
        "group-ref",
        "axes",
        "axis-name",
        "axis-value",
        "axis-twice",
        "no-group",
    ] {
        assert_eq!(sent(alone).group, None, "{alone}");
        assert!(sent(alone).axes.is_empty(), "{alone}");
    }
    assert!(sent("group-name").group.is_some());
    assert_eq!(sent("category-ref").category, None);
    assert_eq!(sent("vat").vat_rate_bp, None);
    let skipped: Vec<String> = sqlx::query_scalar(
        "SELECT external_ref FROM erp.skipped_products WHERE source = $1 AND external_ref LIKE $2 || '%' \
          ORDER BY external_ref",
    )
    .bind(projection::SOURCE)
    .bind(&tag)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(skipped, vec![title_nul.clone(), format!("{tag}\\0ref")]);
    assert_eq!(k.note(&title_nul).await, None, "a skipped product has no note");
}

#[tokio::test]
async fn of_equal_axis_values_the_first_listed_stays_grouped_until_the_list_is_clean() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let g = unique_ref();
    let (a, b) = (format!("{g}-a"), format!("{g}-b"));
    let twins = [variant(&a, &g, "oak"), variant(&b, &g, "oak")];
    for _ in 0..2 {
        k.sync_listed(&twins).await;
        assert!(k.sent(&a).group.is_some());
        assert_eq!(k.sent(&b).group, None);
        assert_eq!(k.note(&a).await, None);
        assert!(k.note(&b).await.unwrap().contains(&format!("same axis values as {a}")));
        assert_eq!(k.store.level(&b).map(|(level, _)| level), Some(3));
    }

    k.sync_listed(&[variant(&a, &g, "oak"), variant(&b, &g, "ash")]).await;
    assert!(k.sent(&b).group.is_some());
    assert_eq!(k.note(&b).await, None, "a clean product loses its note");

    k.sync_listed(&[variant(&a, &g, "ash"), variant(&b, &g, "oak")]).await;
    for (r, value) in [(&a, "ash"), (&b, "oak")] {
        assert!(k.sent(r).group.is_some(), "a swap keeps both grouped");
        assert_eq!(k.sent(r).axes[0].value, value);
        assert_eq!(k.note(r).await, None);
    }

    k.sync_listed(&twins).await;
    k.sync_listed(&twins[..1]).await;
    assert_eq!(k.note(&b).await, None, "a vanished product leaves no note");
}

#[tokio::test]
async fn a_family_over_the_limit_leaves_the_extra_products_on_their_own() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let g = unique_ref();
    let products: Vec<ErpProduct> = (0..=MAX_FAMILY_VARIANTS)
        .map(|n| variant(&format!("{g}-{n:03}"), &g, &n.to_string()))
        .collect();
    k.sync_listed(&products).await;
    let (last, kept) = products.split_last().unwrap();
    assert!(kept.iter().all(|p| k.sent(&p.external_ref).group.is_some()));
    assert_eq!(k.sent(&last.external_ref).group, None);
    assert!(k.note(&last.external_ref).await.unwrap().contains("holds at most"));
    assert_eq!(k.store.level(&last.external_ref).map(|(level, _)| level), Some(3));
}

#[test]
fn a_group_listed_far_apart_is_declared_together() {
    let mut products = vec![variant("first", "g", "oak")];
    products.extend((0..MAX_FEED_BATCH).map(|n| variant(&format!("other-{n}"), &format!("o{n}"), "oak")));
    products.push(variant("last", "g", "ash"));
    let decls = feed(&products).decls;
    let call = decls
        .chunks(MAX_FEED_BATCH)
        .find(|c| c.iter().any(|d| d.external_ref == "first"))
        .unwrap();
    assert!(call.iter().any(|d| d.external_ref == "last"));
}

#[test]
fn the_demo_catalogue_is_sent_as_it_is_written() {
    let products = crate::demo::catalogue();
    let feed = feed(&products);
    assert!(feed.skipped.is_empty(), "{:?}", feed.skipped);
    assert!(feed.notes.is_empty(), "{:?}", feed.notes);
    assert_eq!(store_refusal(&feed.decls), None);
    let mut families: HashMap<String, usize> = HashMap::new();
    let mut axes = 0;
    for d in &feed.decls {
        if let Some(g) = &d.group {
            *families.entry(g.reference.clone()).or_default() += 1;
        }
        axes = axes.max(d.axes.len());
    }
    assert!(families.len() > 1 && families.values().all(|n| *n > 1));
    assert_eq!(axes, 2);
    assert_eq!(feed.decls.iter().filter(|d| d.group.is_none()).count(), 1);
    assert_eq!(products.iter().filter(|p| p.level == 0).count(), 1);
}

#[tokio::test]
async fn notes_are_written_although_the_pass_fails_afterwards() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let noted = unique_ref();
    let mut p = plain(&noted);
    p.details.vat_rate_bp = Some(MAX_VAT_RATE_BP + 1);
    k.store.0.lock().unwrap().refuse_upserts = true;
    k.make_sync_due().await;
    let err = k
        .listed_service(&[p])
        .run_sync()
        .await
        .expect_err("the refused upload fails the pass");
    assert!(err.msg.contains("store is down"), "{}", err.msg);
    assert!(k.note(&noted).await.unwrap().contains("VAT rate left out"));
}

/// Two groups' worth of names across the boundary between two calls: the group "g" sorts after
/// the `MAX_FEED_BATCH - 1` products alone, so its second member travels in the second call.
#[test]
fn a_group_split_across_two_calls_is_named_once_by_its_first_named_product() {
    let mut products: Vec<ErpProduct> = (1..MAX_FEED_BATCH).map(|n| plain(&format!("alone-{n}"))).collect();
    let named = |external_ref: &str, value: &str, group: &str, category: &str| {
        let mut p = variant(external_ref, "g", value);
        p.details.group.as_mut().unwrap().name = group.into();
        p.details.category = Some(Category {
            reference: "c".into(),
            name: pl(category),
        });
        p
    };
    products.push(named("unnamed", "oak", "", ""));
    products.push(named("first", "ash", "Knives", "Noże"));
    products.push(named("other", "elm", "Blades", "Ostrza"));

    let feed = feed(&products);
    let calls: Vec<&[ProductDecl]> = feed.decls.chunks(MAX_FEED_BATCH).collect();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].last().unwrap().external_ref, "unnamed");
    assert_eq!(calls[1][0].external_ref, "first");
    for d in calls.concat().iter().filter(|d| d.group.is_some()) {
        assert_eq!(d.group.as_ref().unwrap().name, "Knives", "{}", d.external_ref);
        assert_eq!(d.category.as_ref().unwrap().name, pl("Noże"), "{}", d.external_ref);
        assert_eq!(store_refusal(std::slice::from_ref(d)), None);
    }
    assert_eq!(feed.notes.keys().collect::<Vec<_>>(), ["other"]);
    assert!(feed.notes["other"].contains("group g is named differently"));
    assert!(feed.notes["other"].contains("category c is named differently"));
}
