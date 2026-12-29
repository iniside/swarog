//! The ERP product a delivery method or an extra is sold as is no goods, in every read a customer has and in the
//! checkout, for as long as one names it.

use std::collections::BTreeSet;

use opsapi::Status;
use sqlx::PgPool;
use storeapi::*;
use testdb::test_pool;

use crate::delivery::tests::{forget, settings, CURRENCY};
use crate::delivery::{MethodSaved, MethodSettings};
use crate::extra_offers::{tests as extras, ExtraSettings};
use crate::families_tests::{family_id, in_group};
use crate::family_reads_tests::{retire_everything, walk};
use crate::listing_tests::{axis, by_axes, in_category};
use crate::order_delivery::tests::paid_event;
use crate::order_tests::{cleanup, level, line, payment, user, wired};
use crate::orders::CheckoutRequest;
use crate::shop_texts::{Saved, ShopTexts};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};
use crate::{PaidOutcome, Service};

const ERP: &str = "erp";

/// A word of the delivery product's title alone, and the same with a letter missing.
const WORD: &str = "Paczkomatowa";
const MISSPELLED: &str = "Paczkmatowa";

async fn save(svc: &Service, key: &str, expected: Option<u64>, erp_ref: Option<&str>, active: bool) {
    let method = MethodSettings {
        erp_ref: erp_ref.map(Into::into),
        active,
        ..settings(if erp_ref.is_some() { 1_900 } else { 0 })
    };
    let saved = svc
        .save_delivery_method(key, expected, &method, "tester")
        .await
        .unwrap();
    assert_eq!(saved, MethodSaved::Saved);
}

fn priced_in_test_currency(mut d: ProductDecl, price: i64) -> ProductDecl {
    d.offer.price = price;
    d.offer.currency = CURRENCY.into();
    d
}

/// Feeds `decls` as the ERP does, ten of each in stock.
async fn feed(svc: &Service, decls: Vec<ProductDecl>) {
    let levels = decls.iter().map(|d| level(&d.external_ref, 10, 1)).collect();
    svc.upsert_products(ERP.into(), decls).await.unwrap();
    svc.set_stock(ERP.into(), levels, Vec::new()).await.unwrap();
}

async fn listing(
    svc: &Service,
    filter: Option<FamilyFilter>,
    sort: Option<FamilySort>,
    query: Option<&str>,
) -> FamilyPage {
    svc.list_families(String::new(), 100, filter, sort, query.map(Into::into), Some(true))
        .await
        .unwrap()
}

fn cart(product: &str, method: &str) -> CheckoutRequest {
    CheckoutRequest {
        lines: vec![line(product, 1)],
        key: unique("k-"),
        delivery_method: Some(method.into()),
        shown_total: None,
        code: None,
        company_id: None,
        approval_id: None,
    }
}

fn shows(page: &FamilyPage, id: &str) -> bool {
    page.items.iter().flat_map(|c| &c.variants).any(|v| v.product_id == id)
}

/// The reads and the checkout that take the product standing alone, in the category `category`, for goods.
async fn goods_in(svc: &Service, id: &str, category: &str, payer: &str) -> BTreeSet<&'static str> {
    let mut found = BTreeSet::new();
    let mut note = |what, holds: bool| {
        if holds {
            found.insert(what);
        }
    };
    let products = svc.list_products(String::new(), 100).await.unwrap();
    note("list_products", products.items.iter().any(|v| v.product.id == id));
    let cards = walk(svc, 100).await;
    note("list_families", cards.iter().any(|c| c.id == id));

    let everything = listing(svc, None, Some(FamilySort::PriceAsc), None).await;
    note("price order", shows(&everything, id));
    let facets = everything.facets.unwrap();
    assert_eq!(facets.total, everything.items.len() as i64);
    assert_eq!(facets.in_stock, facets.total, "all of the test's products are in stock");
    note(
        "category facet",
        facets.categories.iter().any(|c| c.reference == category),
    );
    let in_test_currency = facets.prices.iter().find(|p| p.currency == CURRENCY).unwrap();
    note("price facet", in_test_currency.min == 700);
    let filter = FamilyFilter {
        categories: vec![CategoryKey {
            source: ERP.into(),
            reference: category.into(),
        }],
        ..FamilyFilter::default()
    };
    note(
        "category filter",
        shows(&listing(svc, Some(filter), None, None).await, id),
    );
    note("query", shows(&listing(svc, None, None, Some(WORD)).await, id));
    let corrected = listing(svc, None, None, Some(MISSPELLED)).await.suggestion;
    note("suggestion", corrected.is_some_and(|s| s == WORD.to_lowercase()));

    match svc.get_product(id.into()).await {
        Ok(view) => {
            note("get_product", true);
            note("reduction", view.reduction.is_some_and(|r| r.lowest_price == 900));
        }
        Err(e) => assert_eq!(e.status, Status::NotFound),
    }
    match svc.get_family(id.into()).await {
        Ok(view) => note("get_family", view.variants.len() == 1),
        Err(e) => assert_eq!(e.status, Status::NotFound),
    }
    note(
        "check_products",
        !svc.check_products(vec![id.into()]).await.unwrap().is_empty(),
    );
    note(
        "family_cards",
        !svc.family_cards(vec![id.into()]).await.unwrap().is_empty(),
    );
    let code = sqlx::query_scalar("SELECT external_ref FROM store.products WHERE id = $1")
        .bind(id)
        .fetch_one(&svc.pool)
        .await
        .unwrap();
    let by_code = svc.products_by_code(vec![code]).await.unwrap().remove(0);
    note("products_by_code", by_code.products.iter().any(|p| p.product_id == id));
    let quote = svc.quote_cart(vec![line(id, 1)], None, None).await;
    note("quote", quote.is_ok_and(|q| q.total == 700));
    match svc.checkout(user(), cart(id, payer)).await {
        Ok(_) => note("checkout", true),
        Err(e) => {
            assert_eq!(e.status, Status::Conflict);
            assert_eq!(e.msg, format!("product {id} is off sale"));
        }
    }
    found
}

/// All that [`goods_in`] can find.
const EVERYWHERE: [&str; 16] = [
    "list_products",
    "list_families",
    "price order",
    "category facet",
    "price facet",
    "category filter",
    "query",
    "suggestion",
    "get_product",
    "reduction",
    "get_family",
    "check_products",
    "family_cards",
    "products_by_code",
    "quote",
    "checkout",
];

/// The only goods of the shop: one product in a category of its own and a knife, and a delivery that is free.
struct TwoProducts {
    sku: String,
    id: String,
    category: String,
    knife: String,
    payer: String,
}

async fn two_products(svc: &Service, pool: &PgPool) -> TwoProducts {
    retire_everything(pool).await;
    forget(pool).await;
    let (sku, knife, category) = (unique("sku-"), unique("sku-"), unique("c-"));
    let mut post = in_category(priced_in_test_currency(decl(&sku, 0), 900), &category);
    post.title = format!("{WORD} przesyłka");
    let mut goods = priced_in_test_currency(decl(&knife, 0), 5_000);
    goods.title = "Santoku".into();
    feed(svc, vec![post.clone(), goods]).await;
    post.offer.price = 700;
    svc.upsert_products(ERP.into(), vec![post]).await.unwrap();
    let payer = unique("t-");
    save(svc, &payer, None, None, true).await;
    TwoProducts {
        id: id_of(pool, ERP, &sku).await,
        knife: id_of(pool, ERP, &knife).await,
        sku,
        category,
        payer,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_is_no_goods_while_an_extra_names_it_on_or_off() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let shop = two_products(&svc, &pool).await;
    let found = || goods_in(&svc, &shop.id, &shop.category, &shop.payer);
    let key = unique("t-");
    let named = |reference: &str, active| ExtraSettings {
        erp_ref: Some(reference.into()),
        active,
        ..extras::settings(1_900)
    };

    assert_eq!(found().await, BTreeSet::from(EVERYWHERE), "before");
    extras::put(&svc, &key, None, &named(&shop.sku, false)).await;
    assert_eq!(found().await, BTreeSet::new(), "off");
    extras::put(&svc, &key, Some(1), &named(&shop.sku, true)).await;
    assert_eq!(found().await, BTreeSet::new(), "on");
    svc.checkout(user(), cart(&shop.knife, &shop.payer)).await.unwrap();
    extras::put(&svc, &key, Some(2), &named(&unique("other-"), true)).await;
    assert_eq!(found().await, BTreeSet::from(EVERYWHERE), "renamed");

    sqlx::query("DELETE FROM store.extra_offers WHERE key = $1")
        .bind(&key)
        .execute(&pool)
        .await
        .unwrap();
    forget(&pool).await;
    retire_everything(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_product_is_no_goods_while_a_method_names_it_and_again_after() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let TwoProducts {
        sku,
        id,
        category,
        knife,
        payer,
    } = two_products(&svc, &pool).await;
    let method = unique("t-");
    let all = BTreeSet::from(EVERYWHERE);
    assert_eq!(goods_in(&svc, &id, &category, &payer).await, all, "before");
    save(&svc, &method, None, Some(&sku), true).await;
    assert_eq!(goods_in(&svc, &id, &category, &payer).await, BTreeSet::new(), "named");
    save(&svc, &method, Some(1), Some(&sku), false).await;
    assert_eq!(goods_in(&svc, &id, &category, &payer).await, BTreeSet::new(), "off");
    svc.get_product(knife.clone()).await.unwrap();
    svc.checkout(user(), cart(&knife, &payer)).await.unwrap();
    save(&svc, &method, Some(2), Some(&unique("other-")), true).await;
    assert_eq!(goods_in(&svc, &id, &category, &payer).await, all, "renamed");
    save(&svc, &method, Some(3), None, true).await;
    assert_eq!(goods_in(&svc, &id, &category, &payer).await, all, "no name");

    forget(&pool).await;
    retire_everything(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_reference_in_another_source_stays_goods_and_the_feed_goes_on() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    forget(&pool).await;
    let (sku, feeder) = (unique("sku-"), unique("f"));
    let one = || priced_in_test_currency(decl(&sku, 0), 700);
    feed(&svc, vec![one()]).await;
    svc.upsert_products(feeder.clone(), vec![one()]).await.unwrap();
    svc.upsert_own_products(vec![one()]).await.unwrap();
    save(&svc, &unique("t-"), None, Some(&sku), true).await;

    let named = id_of(&pool, ERP, &sku).await;
    let listed = svc.list_products(String::new(), 100).await.unwrap().items;
    let sources: BTreeSet<_> = listed.iter().map(|v| v.product.source.as_str()).collect();
    assert_eq!(sources, BTreeSet::from([feeder.as_str(), SOURCE_OWN]));
    for source in [feeder.as_str(), SOURCE_OWN] {
        let id = id_of(&pool, source, &sku).await;
        svc.get_product(id.clone()).await.unwrap();
        assert_eq!(svc.get_family(id).await.unwrap().variants.len(), 1);
    }

    svc.upsert_products(ERP.into(), vec![priced_in_test_currency(decl(&sku, 0), 800)])
        .await
        .unwrap();
    svc.set_stock(ERP.into(), vec![level(&sku, 3, 2)], Vec::new())
        .await
        .unwrap();
    let synced: (i64, i64) = sqlx::query_as(
        "SELECT o.price, s.level FROM store.offers o JOIN store.stock_levels s USING (product_id) \
          WHERE o.product_id = $1",
    )
    .bind(&named)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(synced, (800, 3), "the sync writes a named product like any other");

    forget(&pool).await;
    retire_everything(&pool).await;
}

fn words(name: &str) -> ShopTexts {
    ShopTexts {
        names: LocalText {
            pl: Some(name.into()),
            en: None,
        },
        ..ShopTexts::default()
    }
}

async fn sizes(svc: &Service, family: &str) -> (Vec<String>, Vec<String>, Option<String>) {
    let cards = walk(svc, 100).await;
    let card = cards.iter().find(|c| c.id == family).unwrap();
    let view = svc.get_family(family.into()).await.unwrap();
    assert_eq!(card.names, view.names);
    let mut on_card: Vec<_> = card.variants.iter().map(|v| v.axes[0].value.clone()).collect();
    let mut on_page: Vec<_> = view.variants.iter().map(|v| v.axes[0].value.clone()).collect();
    on_card.sort();
    on_page.sort();
    (on_card, on_page, view.names.pl)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_shows_all_its_variants_but_the_one_a_method_names() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    retire_everything(&pool).await;
    forget(&pool).await;
    let (group, small, large) = (unique("g-"), unique("sku-"), unique("sku-"));
    // The larger variant had words of its own before it joined the family, which then shows them.
    feed(&svc, vec![priced_in_test_currency(decl(&large, 0), 200)]).await;
    let named = id_of(&pool, ERP, &large).await;
    let saved = svc.save_shop_texts(&named, 0, &words("Dowóz"), "tester").await.unwrap();
    assert_eq!(saved, Saved::Saved);
    let member = |r: &str, size: &str, price| priced_in_test_currency(in_group(r, &group, size), price);
    feed(&svc, vec![member(&small, "s", 100), member(&large, "l", 200)]).await;
    let family = family_id(&pool, ERP, &group).await;
    let method = unique("t-");
    let strings = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let both = (strings(&["l", "s"]), strings(&["l", "s"]), Some("Dowóz".into()));
    assert_eq!(sizes(&svc, &family).await, both);

    save(&svc, &method, None, Some(&large), true).await;
    assert_eq!(sizes(&svc, &family).await, (strings(&["s"]), strings(&["s"]), None));
    let page = listing(&svc, None, Some(FamilySort::PriceAsc), None).await;
    let facets = page.facets.unwrap();
    let values: Vec<_> = facets
        .axes
        .iter()
        .flat_map(|a| &a.values)
        .map(|v| v.value.as_str())
        .collect();
    assert_eq!((facets.total, values), (1, vec!["s"]));
    assert_eq!((facets.prices[0].min, facets.prices[0].max), (100, 100));
    let by_size = listing(&svc, Some(by_axes(vec![axis("size", &["l"])])), None, None).await;
    assert_eq!(by_size.items, []);
    let by_word = listing(&svc, None, None, Some("dowóz")).await;
    assert_eq!(by_word.items, [], "the words of the named variant are not the family's");
    let by_variant = svc.get_family(named.clone()).await.unwrap();
    assert_eq!(by_variant.id, family, "its id still leads to the goods beside it");
    assert_eq!(by_variant.variants.len(), 1);

    let second = unique("t-");
    save(&svc, &second, None, Some(&small), true).await;
    assert_eq!(walk(&svc, 100).await, []);
    let e = svc.get_family(family.clone()).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound, "a family of no goods");

    save(&svc, &second, Some(1), None, true).await;
    save(&svc, &method, Some(1), None, true).await;
    assert_eq!(sizes(&svc, &family).await, both);

    forget(&pool).await;
    retire_everything(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_pays_for_the_delivery_and_keeps_a_line_that_is_no_goods_any_more() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let w = wired(&pool).await;
    let svc = &w.svc;
    forget(&pool).await;
    let (post, knife) = (unique("sku-"), unique("sku-"));
    feed(
        svc,
        vec![
            priced_in_test_currency(decl(&post, 0), 1_900),
            priced_in_test_currency(decl(&knife, 0), 5_000),
        ],
    )
    .await;
    let (post_id, knife_id) = (id_of(&pool, ERP, &post).await, id_of(&pool, ERP, &knife).await);
    let (free, courier) = (unique("t-"), unique("t-"));
    save(svc, &free, None, None, true).await;
    let who = user();
    let earlier = svc.checkout(who.clone(), cart(&post_id, &free)).await.unwrap();

    save(svc, &courier, None, Some(&post), true).await;
    let order = svc.checkout(who.clone(), cart(&knife_id, &courier)).await.unwrap();
    assert_eq!(order.total, 6_900);
    assert_eq!(svc.mark_paid(payment(&order)).await.unwrap(), PaidOutcome::Paid);
    let delivery = paid_event(&pool, &order.id).await.delivery.unwrap();
    assert_eq!((delivery.price, delivery.erp_ref), (1_900, Some(post.clone())));

    assert_eq!(svc.mark_paid(payment(&earlier)).await.unwrap(), PaidOutcome::Paid);
    let read = svc.get_my_order(who, earlier.id.clone()).await.unwrap();
    assert_eq!((read.state, &read.lines), (OrderState::Paid, &earlier.lines));
    assert_eq!(paid_event(&pool, &earlier.id).await.lines[0].external_ref, post);

    for id in [&order.id, &earlier.id] {
        cleanup(&pool, id).await;
    }
    for sku in [post, knife] {
        svc.retire(ERP.into(), sku).await.unwrap();
    }
    forget(&pool).await;
}
