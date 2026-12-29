use opsapi::Status;
use storeapi::{Category, FamilyExtra, LocalText, ProductDecl, SOURCE_OWN};
use testdb::test_pool;

use super::*;
use crate::families_tests::in_group;
use crate::listing_tests::{in_category, in_euro};
use crate::tests::{decl, drop_database, id_of, own_database, service};

const BY: &str = "tester";
const ERP: &str = "erp";

/// An extra for every product, switched off.
pub(crate) fn settings(price: i64) -> ExtraSettings {
    ExtraSettings {
        name_pl: "Grawer".into(),
        name_en: "Engraving".into(),
        text_pl: "Do 40 znaków na ostrzu".into(),
        text_en: "Up to 40 characters on the blade".into(),
        price,
        currency: "PLN".into(),
        vat_rate_bp: 2_300,
        erp_ref: Some("ENGRAVING".into()),
        text_max: Some(40),
        no_return: true,
        applies_to: AppliesTo::All,
        active: false,
    }
}

fn on(applies_to: AppliesTo) -> ExtraSettings {
    ExtraSettings {
        applies_to,
        active: true,
        ..settings(4_900)
    }
}

/// Saves past the closed switch.
pub(crate) async fn put(svc: &Service, key: &str, expected: Option<u64>, settings: &ExtraSettings) {
    let saved = svc.write_extra_offer(key, expected, settings, BY).await.unwrap();
    assert_eq!(saved, ExtraSaved::Saved);
}

/// What the page of the product offers.
pub(crate) async fn offered(svc: &Service, product: &str) -> Vec<FamilyExtra> {
    svc.get_family(product.to_string()).await.unwrap().extras
}

async fn keys_for(svc: &Service, product: &str) -> Vec<String> {
    offered(svc, product).await.into_iter().map(|e| e.key).collect()
}

async fn fed(svc: &Service, source: &str, product: ProductDecl) -> String {
    let reference = product.external_ref.clone();
    if source == SOURCE_OWN {
        svc.upsert_own_products(vec![product]).await.unwrap();
    } else {
        svc.upsert_products(source.into(), vec![product]).await.unwrap();
    }
    id_of(&svc.pool, source, &reference).await
}

pub(crate) async fn category_id(svc: &Service, reference: &str) -> String {
    sqlx::query_scalar("SELECT id FROM store.categories WHERE reference = $1")
        .bind(reference)
        .fetch_one(&svc.pool)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn every_offer_needs_an_erp_product_while_the_shop_sells_goods_of_an_erp() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let own = fed(&svc, SOURCE_OWN, decl("own-1", 100)).await;
    let nameless = ExtraSettings {
        erp_ref: None,
        ..on(AppliesTo::All)
    };
    put(&svc, "wrap", None, &nameless).await;
    assert_eq!(keys_for(&svc, &own).await, ["wrap"], "no ERP, no reference needed");

    let knife = fed(&svc, ERP, decl("knife", 100)).await;
    assert_eq!(
        keys_for(&svc, &knife).await,
        Vec::<String>::new(),
        "its order could not name the extra"
    );
    assert_eq!(keys_for(&svc, &own).await, ["wrap"]);
    for (price, active) in [(100, true), (0, true), (0, false)] {
        let refused = ExtraSettings {
            price,
            active,
            ..nameless.clone()
        };
        for (key, expected) in [("card", None), ("wrap", Some(1))] {
            let saved = svc.write_extra_offer(key, expected, &refused, BY).await.unwrap();
            assert_eq!(saved, ExtraSaved::NoErpProduct, "{key} {price} {active}");
        }
    }
    put(&svc, "wrap", Some(1), &on(AppliesTo::All)).await;
    assert_eq!(keys_for(&svc, &knife).await, ["wrap"]);

    svc.retire(ERP.into(), "knife".into()).await.unwrap();
    put(&svc, "wrap", Some(2), &nameless).await;
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_is_for_its_category_or_its_products_in_its_currency_while_it_is_on() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let knife = fed(&svc, ERP, in_category(decl("knife", 100), "knives")).await;
    let pan = fed(&svc, ERP, in_category(decl("pan", 100), "pans")).await;
    let loose = fed(&svc, ERP, decl("loose", 100)).await;
    let euro = fed(&svc, ERP, in_category(in_euro(decl("euro", 100)), "knives")).await;
    let knives = category_id(&svc, "knives").await;

    put(
        &svc,
        "engraving",
        None,
        &on(AppliesTo::Categories(vec![knives.clone()])),
    )
    .await;
    let engraving = FamilyExtra {
        key: "engraving".into(),
        names: LocalText {
            pl: Some("Grawer".into()),
            en: Some("Engraving".into()),
        },
        description: LocalText {
            pl: Some("Do 40 znaków na ostrzu".into()),
            en: Some("Up to 40 characters on the blade".into()),
        },
        price: 4_900,
        currency: "PLN".into(),
        vat_rate_bp: 2_300,
        text_max: Some(40),
        no_return: true,
        product_ids: vec![knife.clone()],
    };
    assert_eq!(offered(&svc, &knife).await, [engraving]);
    for other in [&pan, &loose, &euro] {
        assert_eq!(offered(&svc, other).await, []);
    }
    let later = fed(&svc, ERP, in_category(decl("later", 100), "knives")).await;
    assert_eq!(
        keys_for(&svc, &later).await,
        ["engraving"],
        "it joined the category later"
    );

    let named = AppliesTo::Products(vec![pan.clone(), loose.clone()]);
    put(&svc, "engraving", Some(1), &on(named.clone())).await;
    assert_eq!(keys_for(&svc, &knife).await, Vec::<String>::new());
    assert_eq!(keys_for(&svc, &pan).await, ["engraving"]);
    put(
        &svc,
        "engraving",
        Some(2),
        &on(AppliesTo::Products(vec![loose.clone()])),
    )
    .await;
    assert_eq!(keys_for(&svc, &pan).await, Vec::<String>::new());

    let cheaper = ExtraSettings {
        price: 900,
        ..on(AppliesTo::All)
    };
    put(&svc, "wrap", None, &cheaper).await;
    assert_eq!(
        keys_for(&svc, &loose).await,
        ["wrap", "engraving"],
        "the cheapest first"
    );
    let off = ExtraSettings {
        active: false,
        ..cheaper
    };
    put(&svc, "wrap", Some(1), &off).await;
    assert_eq!(keys_for(&svc, &loose).await, ["engraving"]);
    put(&svc, "engraving", Some(3), &on(AppliesTo::All)).await;
    let children: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM store.extra_offer_products) + (SELECT count(*) FROM store.extra_offer_categories)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(children, 0, "an offer for every product names none");

    for applies_to in [
        AppliesTo::Categories(vec![knives, "nobody".into()]),
        AppliesTo::Products(vec!["nobody".into()]),
    ] {
        let e = svc.write_extra_offer("engraving", Some(4), &on(applies_to), BY).await;
        assert_eq!(e.unwrap_err().status, Status::Invalid);
    }
    assert_eq!(
        keys_for(&svc, &knife).await,
        ["engraving"],
        "a refused save changes nothing"
    );
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_family_tells_each_extra_once_with_the_variants_on_sale_it_is_for() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let mut off_sale = in_group("large", "g", "l");
    off_sale.offer.active = false;
    let family = vec![in_group("small", "g", "s"), in_group("medium", "g", "m"), off_sale];
    let currency = family[0].offer.currency.clone();
    svc.upsert_products(ERP.into(), family).await.unwrap();
    let small = id_of(&pool, ERP, "small").await;
    let mut both = vec![small.clone(), id_of(&pool, ERP, "medium").await];
    both.sort();
    let in_currency = |e: ExtraSettings| ExtraSettings {
        currency: currency.clone(),
        ..e
    };
    let named = on(AppliesTo::Products(vec![small.clone()]));
    put(&svc, "engraving", None, &in_currency(named)).await;
    let wrap = ExtraSettings {
        price: 0,
        text_max: None,
        ..on(AppliesTo::All)
    };
    put(&svc, "wrap", None, &in_currency(wrap)).await;
    let found = offered(&svc, &small).await;
    let told: Vec<_> = found
        .iter()
        .map(|e| (e.key.as_str(), e.text_max, &e.product_ids))
        .collect();
    assert_eq!(told, [("wrap", None, &both), ("engraving", Some(40), &vec![small])]);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offer_is_added_once_and_of_two_edits_of_one_state_the_second_is_refused() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    let one = fed(&svc, ERP, decl("one", 100)).await;
    let two = fed(&svc, ERP, decl("two", 100)).await;
    let (first, second) = (
        on(AppliesTo::Products(vec![one.clone()])),
        on(AppliesTo::Products(vec![two.clone()])),
    );
    for expected in [None, Some(1), Some(2)] {
        let (a, b) = tokio::join!(
            svc.write_extra_offer("engraving", expected, &first, BY),
            svc.write_extra_offer("engraving", expected, &second, BY)
        );
        let (kept, refused) = match (a.unwrap(), b.unwrap()) {
            (ExtraSaved::Saved, other) => (&one, other),
            (other, ExtraSaved::Saved) => (&two, other),
            both => panic!("neither was saved: {both:?}"),
        };
        let want = expected.map_or(ExtraSaved::Taken, |at| ExtraSaved::Stale(at + 1));
        assert_eq!(refused, want);
        let other = if kept == &one { &two } else { &one };
        assert_eq!(keys_for(&svc, kept).await, ["engraving"]);
        assert_eq!(
            keys_for(&svc, other).await.len(),
            0,
            "the products are those of the save that won"
        );
    }
    let e = svc.write_extra_offer("nobody", Some(1), &first, BY).await.unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setting_outside_its_rule_a_closed_switch_and_an_offer_past_the_most_are_refused() {
    type Change = fn(&mut ExtraSettings);
    let cases: [(&str, Change); 14] = [
        ("name_pl", |e| e.name_pl = "ż".repeat(41)),
        ("name_en", |e| e.name_en.clear()),
        ("text_pl", |e| e.text_pl = "a\nb".into()),
        ("text_en", |e| e.text_en = "x".repeat(301)),
        ("price", |e| e.price = -1),
        ("price", |e| e.price = MAX_PRICE + 1),
        ("currency", |e| e.currency = "pln".into()),
        ("vat_rate_bp", |e| e.vat_rate_bp = 10_001),
        ("erp_ref", |e| e.erp_ref = Some("x".repeat(129))),
        ("text_max", |e| e.text_max = Some(0)),
        ("text_max", |e| e.text_max = Some(101)),
        ("categories", |e| e.applies_to = AppliesTo::Categories(Vec::new())),
        ("add_products", |e| e.applies_to = AppliesTo::Products(Vec::new())),
        ("add_products", |e| {
            e.applies_to = AppliesTo::Products(vec!["p".into(); MAX_EXTRA_PRODUCTS + 1])
        }),
    ];
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let svc = service(&pool).await;
    for (field, change) in cases {
        let mut e = settings(100);
        change(&mut e);
        assert_eq!(e.problems().into_keys().collect::<Vec<_>>(), [field]);
        let refused = svc.write_extra_offer("wrap", None, &e, BY).await.unwrap_err();
        assert_eq!(refused.status, Status::Invalid, "{field}");
    }
    let refused = svc.save_extra_offer("wrap", None, &on(AppliesTo::All), BY).await;
    assert_eq!(refused.unwrap_err().status, Status::Conflict, "the switch is closed");
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM store.extra_offers")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, 0, "nothing was written");

    let edge = ExtraSettings {
        name_pl: "ż".repeat(40),
        text_en: "x".repeat(300),
        price: MAX_PRICE,
        vat_rate_bp: 10_000,
        erp_ref: Some("x".repeat(128)),
        text_max: Some(MAX_ENGRAVED_CHARS),
        ..settings(0)
    };
    let saved = svc.save_extra_offer(&"a".repeat(32), None, &edge, BY).await.unwrap();
    assert_eq!(saved, ExtraSaved::Saved, "the table takes what the module takes");
    for n in 1..MAX_EXTRA_OFFERS {
        put(&svc, &format!("extra-{n}"), None, &settings(0)).await;
    }
    let full = svc.save_extra_offer("one-more", None, &settings(0), BY).await;
    assert_eq!(full.unwrap_err().status, Status::Conflict);
    drop_database(&shared, &database, pool).await;
}

/// `decl` in a category that has names.
pub(crate) fn in_named_category(mut d: ProductDecl, reference: &str, pl: &str, en: &str) -> ProductDecl {
    d.category = Some(Category {
        reference: reference.into(),
        name: LocalText {
            pl: Some(pl.into()),
            en: Some(en.into()),
        },
    });
    d
}
