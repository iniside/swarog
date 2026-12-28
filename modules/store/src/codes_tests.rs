use opsapi::Status;
use storeapi::*;
use testdb::test_pool;

use super::*;
use crate::families_tests::{both, family_id, in_group};
use crate::order_tests::level;
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

async fn ask(svc: &Service, codes: &[&str]) -> Vec<CodeMatch> {
    let codes = codes.iter().map(|code| code.to_string()).collect();
    Storefront::products_by_code(svc, codes).await.unwrap()
}

/// The codes of an answer as the feeders wrote them.
fn told(found: &CodeMatch) -> Vec<&str> {
    found.products.iter().map(|p| p.code.as_str()).collect()
}

#[tokio::test]
async fn a_code_brings_what_a_line_of_the_cart_needs() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let (source, own) = (unique("f"), unique("Kod-"));
    let sized = format!("{own} S/1");
    let mut small = in_group(&sized, "g", "s");
    small.axes[0].axis_label = both("Size");
    small.axes[0].value_label = both("Small");
    small.vat_rate_bp = Some(2300);
    small.texts.title = both("Small knife");
    let mut alone = decl(&own, 700);
    alone.texts.title.pl = Some("Deska".into());
    svc.upsert_products(source.clone(), vec![small, alone]).await.unwrap();
    svc.set_stock(source.clone(), vec![level(&sized, 4, 1)], Vec::new())
        .await
        .unwrap();

    let typed = [format!("  {}\t", sized.to_ascii_uppercase()), own.to_ascii_lowercase()];
    let found = ask(&svc, &[&typed[0], &typed[1]]).await;

    let group = CodeProduct {
        product_id: id_of(&pool, &source, &sized).await,
        source: source.clone(),
        code: sized.clone(),
        family_id: family_id(&pool, &source, "g").await,
        name: "Group g".into(),
        names: LocalText::default(),
        title: format!("Product {sized}"),
        titles: both("Small knife"),
        axes: vec![CardAxis {
            axis: "size".into(),
            value: "s".into(),
            axis_label: both("Size"),
            value_label: both("Small"),
        }],
        price: 100,
        currency: "PLN".into(),
        available: 4,
        vat_rate_bp: Some(2300),
    };
    let id = id_of(&pool, &source, &own).await;
    let deska = LocalText {
        pl: Some("Deska".into()),
        en: None,
    };
    let single = CodeProduct {
        product_id: id.clone(),
        source,
        code: own.clone(),
        family_id: id,
        name: format!("Product {own}"),
        names: deska.clone(),
        title: format!("Product {own}"),
        titles: deska,
        axes: Vec::new(),
        price: 700,
        currency: "PLN".into(),
        available: 0,
        vat_rate_bp: None,
    };
    let only = |product| CodeMatch {
        products: vec![product],
        more: false,
    };
    assert_eq!(found, [only(group), only(single)]);
}

#[tokio::test]
async fn one_code_of_several_products_is_answered_in_a_fixed_order_and_cut_at_five() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let code = unique("abc");
    let [title, upper, padded] = [
        format!("Abc{}", &code[3..]),
        code.to_ascii_uppercase(),
        format!(" {code} "),
    ];
    let (first, second) = (unique("fa"), unique("fb"));
    let feed =
        |source: &str, refs: &[&String]| svc.upsert_products(source.into(), refs.iter().map(|r| decl(r, 1)).collect());
    feed(&second, &[&upper]).await.unwrap();
    feed(&first, &[&code, &title]).await.unwrap();
    let found = ask(&svc, &[&upper]).await.remove(0);
    assert_eq!((told(&found), found.more), (vec![title.as_str(), &code, &upper], false));
    let sources: Vec<&str> = found.products.iter().map(|p| p.source.as_str()).collect();
    assert_eq!(sources, [&first, &first, &second]);

    feed(&second, &[&code, &padded]).await.unwrap();
    let five = ask(&svc, &[&code]).await.remove(0);
    assert_eq!((told(&five).len(), five.more), (5, false));
    feed(&second, &[&title]).await.unwrap();
    let cut = ask(&svc, &[&code]).await.remove(0);
    let want = vec![title.as_str(), &code, &padded, &upper, &title];
    assert_eq!((told(&cut), cut.more), (want, true));

    svc.retire(second, padded).await.unwrap();
    let again = ask(&svc, &[&code]).await.remove(0);
    assert_eq!((told(&again).len(), again.more), (5, false), "one off sale is no more");
}

#[tokio::test]
async fn a_code_of_nothing_on_sale_is_answered_as_one_nobody_ever_had() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let names = ["retired", "inactive", "future", "past"].map(unique);
    let [retired, mut inactive, mut future, mut past] = names.each_ref().map(|n| decl(n, 1));
    inactive.offer.active = false;
    future.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    past.offer.available_until = Some("2000-01-01T00:00:00Z".into());
    svc.upsert_products(source.clone(), vec![retired, inactive, future, past])
        .await
        .unwrap();
    assert_eq!(told(&ask(&svc, &[&names[0]]).await[0]), [&names[0]]);
    svc.retire(source, names[0].clone()).await.unwrap();

    let [retired, inactive, future, past] = names.each_ref().map(String::as_str);
    let found = ask(&svc, &[retired, inactive, future, past, &unique("never")]).await;
    assert_eq!(found, vec![CodeMatch::default(); 5]);
}

#[tokio::test]
async fn every_asked_code_has_its_answer_and_a_list_over_the_cap_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let longest = format!("{:x<1$}", unique("long"), MAX_EXTERNAL_REF_BYTES);
    let accented = unique("ż");
    svc.upsert_products(source, vec![decl(&longest, 1), decl(&accented, 1)])
        .await
        .unwrap();

    let over = format!("{longest}x");
    let nul = format!("{longest}\0");
    let other_case = accented.replace('ż', "Ż");
    let asked = [&longest, "", &over, " \t ", &nul, &longest, &other_case, &accented];
    let found = ask(&svc, &asked).await;
    let told: Vec<Vec<&str>> = found.iter().map(told).collect();
    let (long, accented): (&[&str], &[&str]) = (&[&longest], &[&accented]);
    assert_eq!(told, [long, &[], &[], &[], &[], long, &[], accented]);

    assert_eq!(ask(&svc, &[]).await, []);
    assert_eq!(ask(&svc, &["", " "]).await, vec![CodeMatch::default(); 2]);
    let many = |count: usize| vec![longest.clone(); count];
    let full = svc.products_by_code(many(MAX_ASKED_CODES)).await.unwrap();
    assert_eq!((full.len(), full[49].products.len()), (MAX_ASKED_CODES, 1));
    let refused = svc.products_by_code(many(MAX_ASKED_CODES + 1)).await.unwrap_err();
    assert_eq!(refused.status, Status::Invalid);
}

#[tokio::test]
async fn the_lookup_finds_its_products_through_the_index() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    service(&pool).await;
    let source = unique("f");
    let mut tx = pool.begin().await.unwrap();
    // The plan follows the statistics other tests leave behind, so the test analyses rows of its own.
    for sql in [
        "INSERT INTO store.products (source, external_ref, kind, title, description) \
         SELECT $1, 'Plan-' || n, 'physical', 'Plan', '' FROM generate_series(1, 20000) n",
        "INSERT INTO store.offers (product_id, price, price_source, currency, active) \
         SELECT p.id, 1, 'fiat', 'PLN', true FROM store.products p WHERE p.source = $1",
    ] {
        sqlx::query(sql).bind(&source).execute(&mut *tx).await.unwrap();
    }
    // A generic plan is what a kept statement gets.
    for sql in [
        "ANALYZE store.products",
        "ANALYZE store.offers",
        "SET LOCAL plan_cache_mode = force_generic_plan",
    ] {
        sqlx::query(sql).execute(&mut *tx).await.unwrap();
    }
    let plan: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("EXPLAIN {FIND_SQL}")))
        .bind(vec!["plan-7"])
        .bind(MAX_PRODUCTS_PER_CODE as i64 + 1)
        .fetch_all(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let plan = plan.join("\n");
    assert!(plan.contains("products_code_idx"), "{plan}");
    assert!(!plan.contains("Seq Scan on products"), "{plan}");
    assert!(!plan.contains("Seq Scan on offers"), "{plan}");
}
