use opsapi::Status;
use storeapi::{ProductCheck, MAX_CART_LINES};
use testdb::test_pool;

use crate::order_tests::{fed_product, line, user};
use crate::tests::{decl, id_of, service, unique, DB_LOCK};

const UNKNOWN: &str = "00000000-0000-4000-8000-000000000000";

#[tokio::test(flavor = "multi_thread")]
async fn the_check_tells_price_stock_and_sale_of_each_known_product() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let source = unique("f");
    let (held, held_ref) = fed_product(&svc, &pool, &source, 5).await;
    let (sold_out, _) = fed_product(&svc, &pool, &source, 1).await;
    let (retired, retired_ref) = fed_product(&svc, &pool, &source, 3).await;
    let mut later = decl(&unique("sku-"), 700);
    later.offer.available_from = Some("2999-01-01T00:00:00Z".into());
    svc.upsert_products(source.clone(), vec![later.clone()]).await.unwrap();
    let later_id = id_of(&pool, &source, &later.external_ref).await;
    svc.start_checkout(user(), vec![line(&held, 2)], unique("k-"))
        .await
        .unwrap();
    svc.start_checkout(user(), vec![line(&sold_out, 1)], unique("k-"))
        .await
        .unwrap();
    svc.retire(source.clone(), retired_ref).await.unwrap();

    let asked = [
        &held,
        &held,
        &sold_out,
        &retired,
        &later_id,
        UNKNOWN,
        "not-an-id",
        "nul\0",
        "",
    ];
    let mut checked = svc
        .check_products(asked.iter().map(|id| id.to_string()).collect())
        .await
        .unwrap();
    assert!(checked.is_sorted_by_key(|c| c.product_id.clone()));
    assert_eq!(checked.len(), 4, "one answer per known product: {checked:?}");
    let mut take = |id: &str| {
        let at = checked.iter().position(|c| c.product_id == id).unwrap();
        checked.remove(at)
    };
    assert_eq!(
        take(&held),
        ProductCheck {
            product_id: held.clone(),
            title: format!("Product {held_ref}"),
            source: source.clone(),
            price: 100,
            currency: "PLN".into(),
            on_sale: true,
            available: 3,
        }
    );
    let c = take(&sold_out);
    assert_eq!((c.on_sale, c.available), (true, 0), "sold out is still on sale");
    let c = take(&retired);
    assert_eq!((c.on_sale, c.available), (false, 3), "retired");
    let c = take(&later_id);
    assert_eq!((c.on_sale, c.price), (false, 700), "not on sale yet");
}

#[tokio::test]
async fn the_check_takes_a_full_cart_and_no_more() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    let ids = |n: usize| vec![UNKNOWN.to_string(); n];
    assert_eq!(svc.check_products(ids(0)).await.unwrap(), []);
    assert_eq!(svc.check_products(ids(MAX_CART_LINES)).await.unwrap(), []);
    let e = svc.check_products(ids(MAX_CART_LINES + 1)).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
}
