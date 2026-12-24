use opsapi::Status;
use sqlx::PgPool;
use storeapi::{DeliveryMethod, LocalText, MAX_DELIVERY_METHODS, MAX_PRICE};
use testdb::test_pool;

use super::{check_key, MethodSaved, MethodSettings};
use crate::tests::{service, unique, DB_LOCK};
use crate::Service;

const BY: &str = "tester";

/// ISO 4217's code for tests: no order of another test is in it.
pub(crate) const CURRENCY: &str = "XTS";

/// Deletes what a test, or an earlier one that failed, left on: an active method of the shared
/// database changes what every checkout asks for.
pub(crate) async fn forget(pool: &PgPool) {
    sqlx::query("DELETE FROM store.delivery_methods WHERE currency = 'XTS' OR key LIKE 't-%'")
        .execute(pool)
        .await
        .unwrap();
}

pub(crate) fn settings(price: i64) -> MethodSettings {
    MethodSettings {
        name_pl: "Kurier".into(),
        name_en: "Courier".into(),
        price,
        currency: CURRENCY.into(),
        free_from: Some(20_000),
        estimated_days: 2,
        erp_ref: Some("DELIVERY-SECRET-REF".into()),
        active: true,
        vat_rate_bp: None,
    }
}

pub(crate) async fn listed(svc: &Service) -> Vec<DeliveryMethod> {
    let mut all = svc.list_delivery_methods().await.unwrap();
    all.retain(|m| m.currency == CURRENCY);
    all
}

async fn add(svc: &Service, key: &str, settings: &MethodSettings) {
    let saved = svc.save_delivery_method(key, None, settings, BY).await.unwrap();
    assert_eq!(saved, MethodSaved::Saved);
}

#[tokio::test]
async fn the_public_read_lists_the_methods_that_are_on_and_never_the_erp_product() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let (dear, cheap, off) = (unique("t-a"), unique("t-b"), unique("t-c"));
    add(&svc, &dear, &settings(1_900)).await;
    let never_free = MethodSettings {
        free_from: None,
        ..settings(900)
    };
    add(&svc, &cheap, &never_free).await;
    let inactive = MethodSettings {
        active: false,
        ..settings(100)
    };
    add(&svc, &off, &inactive).await;

    let method = |key: &str, price: i64, free_from: Option<i64>| DeliveryMethod {
        key: key.into(),
        names: LocalText {
            pl: Some("Kurier".into()),
            en: Some("Courier".into()),
        },
        price,
        currency: CURRENCY.into(),
        free_from,
        estimated_days: 2,
        kind: None,
    };
    let shown = listed(&svc).await;
    assert_eq!(
        shown,
        [method(&cheap, 900, None), method(&dear, 1_900, Some(20_000))],
        "the cheapest first, without the one that is off"
    );
    let wire = serde_json::to_string(&svc.list_delivery_methods().await.unwrap()).unwrap();
    assert!(!wire.contains("DELIVERY-SECRET-REF") && !wire.contains("erp"), "{wire}");

    let on = MethodSettings {
        active: true,
        ..inactive
    };
    let saved = svc.save_delivery_method(&off, Some(1), &on, BY).await.unwrap();
    assert_eq!(saved, MethodSaved::Saved);
    assert_eq!(listed(&svc).await[0].key, off, "switched on, it shows");
    let gone = MethodSettings {
        active: false,
        ..settings(1_900)
    };
    svc.save_delivery_method(&dear, Some(1), &gone, BY).await.unwrap();
    assert!(
        listed(&svc).await.iter().all(|m| m.key != dear),
        "switched off, it is gone"
    );
    forget(&pool).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_method_is_added_once_and_of_two_edits_of_one_state_the_second_is_refused() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let key = unique("t-");
    let (first, second) = (settings(100), settings(200));
    for expected in [None, Some(1), Some(2)] {
        let (a, b) = tokio::join!(
            svc.save_delivery_method(&key, expected, &first, BY),
            svc.save_delivery_method(&key, expected, &second, BY)
        );
        let (kept, refused) = match (a.unwrap(), b.unwrap()) {
            (MethodSaved::Saved, other) => (100, other),
            (other, MethodSaved::Saved) => (200, other),
            both => panic!("neither was saved: {both:?}"),
        };
        let want = expected.map_or(MethodSaved::Taken, |at| MethodSaved::Stale(at + 1));
        assert_eq!(refused, want);
        assert_eq!(listed(&svc).await[0].price, kept);
    }
    let unknown = unique("t-");
    let e = svc
        .save_delivery_method(&unknown, Some(1), &first, BY)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::NotFound);
    forget(&pool).await;
}

#[tokio::test]
async fn the_store_refuses_a_method_past_the_most_it_holds() {
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    let prefix = unique("t-");
    sqlx::query(
        "INSERT INTO store.delivery_methods (key, name_pl, name_en, price, currency, estimated_days, active, updated_by) \
         SELECT $1 || '-' || n, 'a', 'a', 0, 'XTS', 0, false, 'tester' \
           FROM generate_series(1, $2 - (SELECT count(*) FROM store.delivery_methods)) n",
    )
    .bind(&prefix)
    .bind(MAX_DELIVERY_METHODS as i64 - 1)
    .execute(&pool)
    .await
    .unwrap();
    add(&svc, &unique("t-"), &settings(1)).await;
    let e = svc
        .save_delivery_method(&unique("t-"), None, &settings(1), BY)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    forget(&pool).await;
}

#[tokio::test]
async fn a_setting_outside_its_rule_is_refused_by_the_module() {
    type Change = fn(&mut MethodSettings);
    let cases: [(&str, Change); 16] = [
        ("name_pl", |m| m.name_pl.clear()),
        ("name_pl", |m| m.name_pl = "ż".repeat(41)),
        ("name_en", |m| m.name_en.clear()),
        ("name_en", |m| m.name_en = "a\nb".into()),
        ("price", |m| m.price = -1),
        ("price", |m| m.price = MAX_PRICE + 1),
        ("currency", |m| m.currency.clear()),
        ("currency", |m| m.currency = "pln".into()),
        ("currency", |m| m.currency = "PLNX".into()),
        ("currency", |m| m.currency = "zł".into()),
        ("free_from", |m| m.free_from = Some(0)),
        ("free_from", |m| m.free_from = Some(MAX_PRICE + 1)),
        ("estimated_days", |m| m.estimated_days = -1),
        ("estimated_days", |m| m.estimated_days = 91),
        ("erp_ref", |m| m.erp_ref = Some(String::new())),
        ("erp_ref", |m| m.erp_ref = Some("x".repeat(129))),
    ];
    let Some(pool) = test_pool().await else { return };
    let _serial = DB_LOCK.lock().await;
    let svc = service(&pool).await;
    forget(&pool).await;
    for (column, change) in cases {
        let mut m = settings(100);
        change(&mut m);
        assert_eq!(m.problems().into_keys().collect::<Vec<_>>(), [column], "{m:?}");
        let e = svc.save_delivery_method(&unique("t-"), None, &m, BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{m:?}");
    }
    let unsold = |price, active| MethodSettings {
        erp_ref: None,
        active,
        ..settings(price)
    };
    let nameless = unsold(100, true);
    assert_eq!(nameless.problems().into_keys().collect::<Vec<_>>(), ["erp_ref"]);
    let priced = unique("t-");
    let e = svc
        .save_delivery_method(&priced, None, &nameless, BY)
        .await
        .unwrap_err();
    assert_eq!(
        e.status,
        Status::Invalid,
        "a priced method without an ERP product is not switched on"
    );
    add(&svc, &priced, &unsold(100, false)).await;
    let e = svc
        .save_delivery_method(&priced, Some(1), &nameless, BY)
        .await
        .unwrap_err();
    assert_eq!(e.status, Status::Invalid, "nor by an edit");
    for key in ["", "-a", "Courier", "a b", "a_b", "kurier-ż", &"a".repeat(33)] {
        let e = svc.save_delivery_method(key, None, &settings(1), BY).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{key:?}");
    }
    assert!(listed(&svc).await.is_empty(), "nothing was written");

    let longest = "a".repeat(32);
    check_key(&longest).unwrap();
    let edge = MethodSettings {
        name_pl: "ż".repeat(40),
        name_en: "x".repeat(80),
        price: MAX_PRICE,
        free_from: Some(MAX_PRICE),
        estimated_days: 90,
        erp_ref: Some("x".repeat(128)),
        ..settings(0)
    };
    add(&svc, &longest, &edge).await;
    let lowest = MethodSettings {
        erp_ref: None,
        free_from: Some(1),
        estimated_days: 0,
        ..settings(0)
    };
    add(&svc, &unique("t-"), &lowest).await;
    assert_eq!(listed(&svc).await.len(), 2, "the table takes what the module takes");
    forget(&pool).await;
}
