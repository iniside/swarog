use std::sync::Arc;

use opsapi::{Error, Status};
use sqlx::PgPool;
use storeapi::{
    CartLine, CartQuote, CodeRefusal, QuoteLine, QuotedCode, CODE_NOT_VALID, CODE_NO_PRODUCT, CODE_OTHER_CURRENCY,
    CODE_SUM_TOO_SMALL, CODE_TAKES_NOTHING, CODE_TOTAL_TOO_SMALL, MAX_CART_LINES, MAX_LINE_QUANTITY,
};
use testdb::test_pool;

use crate::delivery::tests::settings as method_settings;
use crate::delivery::{MethodSaved, MethodSettings};
use crate::order_tests::line;
use crate::promo_codes::tests::{add, settings};
use crate::promo_codes::CodeSettings;
use crate::promo_rule::SmallestSum;
use crate::tests::{decl, drop_database, id_of, own_database, service};
use crate::Service;

const UNKNOWN: &str = "00000000-0000-4000-8000-000000000000";

pub(super) struct Shop {
    pub(super) svc: Arc<Service>,
    pool: PgPool,
}

impl Shop {
    pub(super) async fn new(pool: &PgPool) -> Shop {
        Shop {
            svc: service(pool).await,
            pool: pool.clone(),
        }
    }

    async fn product_of(&self, source: &str, external_ref: &str, price: i64, currency: &str) -> String {
        let mut product = decl(external_ref, price);
        product.offer.currency = currency.into();
        self.svc.upsert_products(source.into(), vec![product]).await.unwrap();
        id_of(&self.pool, source, external_ref).await
    }

    pub(super) async fn product(&self, external_ref: &str, price: i64) -> String {
        self.product_of("feed", external_ref, price, "PLN").await
    }

    /// A method in PLN, free from a sum of 20000.
    pub(super) async fn method(&self, key: &str, price: i64, active: bool) {
        let settings = MethodSettings {
            currency: "PLN".into(),
            active,
            ..method_settings(price)
        };
        let saved = self.svc.save_delivery_method(key, None, &settings, "tester").await;
        assert_eq!(saved.unwrap(), MethodSaved::Saved);
    }

    pub(super) async fn asked(
        &self,
        lines: Vec<CartLine>,
        code: Option<&str>,
        method: Option<&str>,
    ) -> Result<CartQuote, Error> {
        self.svc
            .quote_cart(lines, code.map(Into::into), method.map(Into::into))
            .await
    }

    pub(super) async fn quote(&self, lines: &[CartLine], code: Option<&str>, method: Option<&str>) -> CartQuote {
        self.asked(lines.to_vec(), code, method).await.unwrap()
    }

    async fn refused(&self, lines: Vec<CartLine>, method: Option<&str>) -> Status {
        self.asked(lines, None, method).await.unwrap_err().status
    }

    /// A paid order with the code.
    async fn use_up(&self, code: &str) {
        sqlx::query(
            "WITH o AS (INSERT INTO store.orders (id, user_id, idempotency_key, source, state, currency, total, expires_at) \
                        VALUES (gen_random_uuid()::text, 'anna', $1, 'feed', 'paid', 'PLN', 900, now()) RETURNING id) \
             INSERT INTO store.order_promo_codes (order_id, code, percent, taken_off) SELECT id, $1, 10, 100 FROM o",
        )
        .bind(code)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn written(&self) -> i64 {
        sqlx::query_scalar("SELECT (SELECT count(*) FROM store.orders) + (SELECT count(*) FROM store.reservations)")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

pub(super) fn refusal(reason: &str, least: Option<i64>) -> Option<CodeRefusal> {
    Some(CodeRefusal {
        reason: reason.into(),
        least,
    })
}

#[tokio::test]
async fn a_quote_prices_the_lines_on_sale_and_tells_which_it_left_out() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let chair = shop.product("chair", 1_000).await;
    let lamp = shop.product("lamp", 999).await;
    let retired = shop.product("retired", 50).await;
    shop.svc.retire("feed".into(), "retired".into()).await.unwrap();
    let no_offer = shop.product("no-offer", 50).await;
    sqlx::query("DELETE FROM store.offers WHERE product_id = $1")
        .bind(&no_offer)
        .execute(&pool)
        .await
        .unwrap();
    // The product the method is sold as.
    let delivery = shop.product_of("erp", "DELIVERY-SECRET-REF", 1_900, "PLN").await;
    shop.method("courier", 1_900, true).await;
    let named = CodeSettings {
        products: Some(vec![chair.clone()]),
        ..settings(15)
    };
    add(&shop.svc, "CHAIRS", &named).await;
    let cart = [
        line(&chair, 2),
        line(&retired, 1),
        line(&lamp, 3),
        line(&no_offer, 1),
        line(&delivery, 1),
        line(UNKNOWN, 1),
        line("nul\0", 1),
        line(&chair, 1),
    ];
    let priced = |product_id: &str, quantity, list_price, unit_price| QuoteLine {
        product_id: product_id.into(),
        quantity,
        list_price,
        unit_price,
        list_total: quantity * list_price,
        total: quantity * unit_price,
        pieces: Vec::new(),
        extras: Vec::new(),
        refused_extras: Vec::new(),
    };
    let plain = CartQuote {
        currency: "PLN".into(),
        lines: vec![
            priced(&chair, 2, 1_000, 1_000),
            priced(&lamp, 3, 999, 999),
            priced(&chair, 1, 1_000, 1_000),
        ],
        left_out: vec![1, 3, 4, 5, 6],
        list_total: 5_997,
        taken_off: 0,
        products_total: 5_997,
        extras_total: 0,
        delivery: Some(1_900),
        total: 7_897,
        code: None,
        refusal: None,
        sets: Vec::new(),
        vat: None,
    };
    assert_eq!(shop.quote(&cart, None, Some("courier")).await, plain);
    let with_code = CartQuote {
        lines: vec![
            priced(&chair, 2, 1_000, 850),
            priced(&lamp, 3, 999, 999),
            priced(&chair, 1, 1_000, 850),
        ],
        taken_off: 450,
        products_total: 5_547,
        total: 7_447,
        code: Some(QuotedCode {
            code: "CHAIRS".into(),
            percent: 15,
        }),
        ..plain.clone()
    };
    assert_eq!(shop.quote(&cart, Some("chairs"), Some("courier")).await, with_code);
    let undelivered = CartQuote {
        delivery: None,
        total: 5_547,
        ..with_code
    };
    assert_eq!(shop.quote(&cart, Some("chairs"), None).await, undelivered);
    assert_eq!(shop.written().await, 0, "a quote holds and writes nothing");
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn every_code_that_is_not_valid_gets_one_answer() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let cart = [line(&shop.product("chair", 1_000).await, 1)];
    let (past, future) = ("2000-01-01T00:00:00Z", "2999-01-01T00:00:00Z");
    let off = CodeSettings {
        active: false,
        ..settings(10)
    };
    let early = CodeSettings {
        starts_at: Some(future.into()),
        ..settings(10)
    };
    let ended = CodeSettings {
        ends_at: Some(past.into()),
        // Nothing of the code's settings shows through.
        smallest_sum: Some(SmallestSum {
            amount: 5_000,
            currency: "EUR".into(),
        }),
        ..settings(10)
    };
    let used_up = CodeSettings {
        max_uses: Some(1),
        ..settings(10)
    };
    let once = CodeSettings {
        once_per_account: true,
        ..settings(10)
    };
    for (code, settings) in [
        ("SWITCHED-OFF", &off),
        ("EARLY", &early),
        ("ENDED", &ended),
        ("USED-UP", &used_up),
        ("ONCE", &once),
    ] {
        add(&shop.svc, code, settings).await;
    }
    shop.use_up("USED-UP").await;
    shop.use_up("ONCE").await;
    let want = CartQuote {
        refusal: refusal(CODE_NOT_VALID, None),
        ..shop.quote(&cart, None, None).await
    };
    for code in [
        "UNKNOWN",
        "switched-off",
        "EARLY",
        "ENDED",
        "USED-UP",
        "",
        "no",
        "a b c d",
    ] {
        assert_eq!(shop.quote(&cart, Some(code), None).await, want, "{code:?}");
    }
    let used_by_an_account = shop.quote(&cart, Some("ONCE"), None).await;
    assert_eq!((used_by_an_account.taken_off, used_by_an_account.refusal), (100, None));
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_valid_code_that_does_not_fit_the_cart_says_why_and_takes_nothing_off() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let chair = shop.product("chair", 1_000).await;
    let lamp = shop.product("lamp", 1_000).await;
    let screw = shop.product("screw", 1).await;
    let least = |amount, currency: &str| CodeSettings {
        smallest_sum: Some(SmallestSum {
            amount,
            currency: currency.into(),
        }),
        ..settings(10)
    };
    let chairs = CodeSettings {
        products: Some(vec![chair.clone()]),
        ..settings(10)
    };
    add(&shop.svc, "EUROS", &least(1, "EUR")).await;
    add(&shop.svc, "CHAIRS", &chairs).await;
    add(&shop.svc, "FROM-2000", &least(2_000, "PLN")).await;
    add(&shop.svc, "TENTH", &settings(10)).await;
    for (code, product, quantity, want) in [
        ("EUROS", &lamp, 1, refusal(CODE_OTHER_CURRENCY, None)),
        ("CHAIRS", &lamp, 1, refusal(CODE_NO_PRODUCT, None)),
        ("FROM-2000", &lamp, 1, refusal(CODE_SUM_TOO_SMALL, Some(2_000))),
        ("FROM-2000", &lamp, 2, None),
        ("TENTH", &screw, 1_000, refusal(CODE_TAKES_NOTHING, None)),
    ] {
        let cart = [line(product, quantity)];
        let quote = shop.quote(&cart, Some(code), None).await;
        assert_eq!(quote.refusal, want, "{code}");
        assert_eq!(quote.code.is_some(), want.is_none(), "{code}");
        if want.is_some() {
            let plain = shop.quote(&cart, None, None).await;
            assert_eq!(CartQuote { refusal: None, ..quote }, plain, "{code}");
        }
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn the_smallest_payable_total_is_judged_once_the_delivery_is_known() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    add(&shop.svc, "HALF", &settings(50)).await;
    let cart = [line(&shop.product("pin", 300).await, 1)];
    let too_small = refusal(CODE_TOTAL_TOO_SMALL, Some(200));

    let undeliverable = shop.quote(&cart, Some("HALF"), None).await;
    assert_eq!((undeliverable.delivery, undeliverable.total), (Some(0), 300));
    assert_eq!(undeliverable.refusal, too_small, "no method is on, so 150 is the total");

    shop.method("letter", 49, true).await;
    shop.method("parcel", 50, true).await;
    let open = shop.quote(&cart, Some("HALF"), None).await;
    assert_eq!((open.delivery, open.total, open.refusal), (None, 150, None));
    let letter = shop.quote(&cart, Some("HALF"), Some("letter")).await;
    assert_eq!((letter.delivery, letter.total), (Some(49), 349));
    assert_eq!(letter.refusal, too_small);
    let parcel = shop.quote(&cart, Some("HALF"), Some("parcel")).await;
    assert_eq!((parcel.delivery, parcel.total, parcel.refusal), (Some(50), 200, None));
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn free_delivery_is_measured_before_the_discount() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    add(&shop.svc, "TENTH", &settings(10)).await;
    shop.method("courier", 1_900, true).await;
    let below = shop.product("below", 19_999).await;
    let at = shop.product("at", 20_000).await;
    for (product, delivery, total) in [(&below, 1_900, 17_999 + 1_900), (&at, 0, 18_000)] {
        let quote = shop.quote(&[line(product, 1)], Some("TENTH"), Some("courier")).await;
        assert_eq!((quote.delivery, quote.total), (Some(delivery), total));
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_cart_or_a_method_that_cannot_be_priced_is_refused() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let chair = shop.product("chair", 1_000).await;
    let foreign = shop.product_of("feed", "foreign", 1_000, "EUR").await;
    shop.method("courier", 1_900, true).await;
    shop.method("off", 1_900, false).await;
    for method in ["off", "unknown"] {
        assert_eq!(
            shop.refused(vec![line(&chair, 1)], Some(method)).await,
            Status::Conflict
        );
    }
    let abroad = shop.refused(vec![line(&foreign, 1)], Some("courier")).await;
    assert_eq!(abroad, Status::Conflict, "the method is in another currency");
    assert_eq!(
        shop.refused(vec![line(&chair, 1)], Some("Not a key")).await,
        Status::Invalid
    );
    for (what, cart) in [
        ("two currencies", vec![line(&chair, 1), line(&foreign, 1)]),
        ("nothing on sale", vec![line(UNKNOWN, 1)]),
        ("empty", Vec::new()),
        ("too long", vec![line(&chair, 1); MAX_CART_LINES + 1]),
        ("no piece", vec![line(&chair, 0)]),
        ("too many pieces", vec![line(&chair, MAX_LINE_QUANTITY + 1)]),
    ] {
        assert_eq!(shop.refused(cart, None).await, Status::Invalid, "{what}");
    }
    let full = vec![line(&chair, MAX_LINE_QUANTITY); MAX_CART_LINES];
    assert_eq!(shop.quote(&full, None, None).await.total, 50_000_000);
    drop_database(&shared, &database, pool).await;
}
