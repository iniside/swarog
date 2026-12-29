use opsapi::Status;
use storeapi::{
    CartLine, CartQuote, LocalText, QuoteLine, QuotedCode, QuotedPieces, QuotedSet, CODE_NOT_VALID, CODE_NO_PRODUCT,
    CODE_OTHER_CURRENCY, CODE_SETS_CHEAPER, CODE_SUM_TOO_SMALL, CODE_TAKES_NOTHING, CODE_TOTAL_TOO_SMALL,
};
use testdb::test_pool;

use super::tests::{refusal, Shop};
use crate::code_with_sets::tests::WORDS;
use crate::order_tests::line;
use crate::product_sets::tests as sets;
use crate::product_sets::SetSettings;
use crate::promo_codes::tests::{add, settings};
use crate::promo_codes::CodeSettings;
use crate::promo_rule::SmallestSum;
use crate::tests::{drop_database, own_database};

fn pieces(quantity: i64, prices: [i64; 3], set: Option<&String>) -> QuotedPieces {
    let [list_price, set_price, unit_price] = prices;
    QuotedPieces {
        quantity,
        list_price,
        set_price,
        unit_price,
        set: set.cloned(),
    }
}

fn quoted(product: &str, unit_price: i64, pieces: Vec<QuotedPieces>) -> QuoteLine {
    let quantity = pieces.iter().map(|p| p.quantity).sum();
    QuoteLine {
        product_id: product.to_owned(),
        quantity,
        list_price: pieces[0].list_price,
        unit_price,
        list_total: pieces[0].list_price * quantity,
        total: pieces.iter().map(|p| p.unit_price * p.quantity).sum(),
        pieces,
        extras: Vec::new(),
        refused_extras: Vec::new(),
    }
}

#[tokio::test]
async fn a_line_partly_in_a_set_tells_its_pieces_and_each_setting_its_code() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let knife = shop.product("knife", 40_000).await;
    let sharpener = shop.product("sharpener", 10_000).await;
    let s = sets::add(&shop.svc, &sets::settings(10, &[&[&knife], &[&sharpener]])).await;
    add(&shop.svc, "TWENTY", &settings(20)).await;
    let told = |taken_off| QuotedSet {
        id: s.clone(),
        name: LocalText {
            pl: Some("Nóż i ostrzałka".into()),
            en: Some("Knife and sharpener".into()),
        },
        percent: 10,
        times: 1,
        taken_off,
    };
    let cart = [line(&knife, 3), line(&sharpener, 1)];
    let plain = CartQuote {
        currency: "PLN".into(),
        lines: vec![
            quoted(
                &knife,
                40_000,
                vec![
                    pieces(1, [40_000, 36_000, 36_000], Some(&s)),
                    pieces(2, [40_000, 40_000, 40_000], None),
                ],
            ),
            quoted(&sharpener, 9_000, vec![pieces(1, [10_000, 9_000, 9_000], Some(&s))]),
        ],
        left_out: Vec::new(),
        list_total: 130_000,
        taken_off: 0,
        products_total: 125_000,
        extras_total: 0,
        delivery: Some(0),
        total: 125_000,
        code: None,
        refusal: None,
        sets: vec![told(5_000)],
        vat: None,
    };
    assert_eq!(shop.quote(&cart, None, None).await, plain);

    let code = Some(QuotedCode {
        code: "TWENTY".into(),
        percent: 20,
    });
    let both = CartQuote {
        lines: vec![
            quoted(
                &knife,
                32_000,
                vec![
                    pieces(1, [40_000, 36_000, 28_800], Some(&s)),
                    pieces(2, [40_000, 40_000, 32_000], None),
                ],
            ),
            quoted(&sharpener, 7_200, vec![pieces(1, [10_000, 9_000, 7_200], Some(&s))]),
        ],
        taken_off: 25_000,
        products_total: 100_000,
        total: 100_000,
        code: code.clone(),
        ..plain.clone()
    };
    assert_eq!(shop.quote(&cart, Some("twenty"), None).await, both, "the start value");

    let cart = [line(&knife, 1), line(&sharpener, 1)];
    for (revision, (setting, word)) in (0..).zip(WORDS) {
        let saved = shop.svc.save_code_with_sets(revision, word, "tester").await;
        saved.unwrap();
        let quote = shop.quote(&cart, Some("TWENTY"), None).await;
        let units: Vec<i64> = quote.lines.iter().map(|l| l.unit_price).collect();
        let (want, in_sets, by_code) = match word {
            "both" => ([28_800, 7_200], vec![told(5_000)], 9_000),
            "one_of_them" => ([32_000, 8_000], Vec::new(), 10_000),
            "dearest_piece" => ([32_000, 9_000], vec![told(1_000)], 8_000),
            _ => ([36_000, 8_000], vec![told(4_000)], 2_000),
        };
        assert_eq!((units, quote.taken_off), (want.to_vec(), by_code), "{setting:?}");
        assert_eq!(quote.total, want.iter().sum::<i64>());
        assert_eq!((quote.sets, quote.code), (in_sets, code.clone()), "{setting:?}");
        assert!(quote
            .lines
            .iter()
            .all(|l| l.pieces.is_empty() == (word == "one_of_them")));
    }

    sqlx::query("UPDATE store.code_with_sets SET word = 'a_newer_word'")
        .execute(&pool)
        .await
        .unwrap();
    for code in [None, Some("TWENTY")] {
        let e = shop.asked(cart.to_vec(), code, None).await.unwrap_err();
        assert_eq!(e.status, Status::Internal, "an unknown setting never falls back");
    }
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn a_code_refused_beside_a_set_leaves_the_prices_with_the_set() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let knife = shop.product("knife", 1_000).await;
    let sharpener = shop.product("sharpener", 500).await;
    let screw = shop.product("screw", 1).await;
    let lamp = shop.product("lamp", 1_000).await;
    sets::add(&shop.svc, &sets::settings(50, &[&[&knife], &[&sharpener]])).await;
    let least = |amount, currency: &str| CodeSettings {
        smallest_sum: Some(SmallestSum {
            amount,
            currency: currency.into(),
        }),
        ..settings(10)
    };
    let named = |product: &String| CodeSettings {
        products: Some(vec![product.clone()]),
        ..settings(10)
    };
    add(&shop.svc, "EUROS", &least(1, "EUR")).await;
    add(&shop.svc, "LAMPS", &named(&lamp)).await;
    add(&shop.svc, "SCREWS", &named(&screw)).await;
    add(&shop.svc, "FROM-1502", &least(1_502, "PLN")).await;
    add(&shop.svc, "NINETY", &settings(90)).await;
    let cart = [line(&knife, 1), line(&sharpener, 1), line(&screw, 1)];
    let plain = shop.quote(&cart, None, None).await;
    assert_eq!((plain.products_total, plain.sets.len()), (751, 1));
    // Of 751 the code would leave 76, alone 151.
    for (word, expected) in [("both", 0), ("one_of_them", 1)] {
        shop.svc.save_code_with_sets(expected, word, "tester").await.unwrap();
        for (code, want) in [
            ("UNKNOWN", refusal(CODE_NOT_VALID, None)),
            ("EUROS", refusal(CODE_OTHER_CURRENCY, None)),
            ("LAMPS", refusal(CODE_NO_PRODUCT, None)),
            ("SCREWS", refusal(CODE_TAKES_NOTHING, None)),
            ("FROM-1502", refusal(CODE_SUM_TOO_SMALL, Some(1_502))),
            ("NINETY", refusal(CODE_TOTAL_TOO_SMALL, Some(200))),
        ] {
            let quote = shop.quote(&cart, Some(code), None).await;
            let want = CartQuote {
                refusal: want,
                ..plain.clone()
            };
            assert_eq!(quote, want, "{word} {code}");
        }
    }
    add(&shop.svc, "TENTH", &settings(10)).await;
    let beaten = CartQuote {
        refusal: refusal(CODE_SETS_CHEAPER, None),
        ..plain
    };
    assert_eq!(shop.quote(&cart, Some("TENTH"), None).await, beaten);
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn sets_are_judged_by_the_smallest_payable_total_once_the_delivery_is_known() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let (pin, cap) = (shop.product("pin", 150).await, shop.product("cap", 150).await);
    sets::add(&shop.svc, &sets::settings(50, &[&[&pin], &[&cap]])).await;
    let cart = [line(&pin, 1), line(&cap, 1)];
    let told = |quote: CartQuote| (quote.sets.len(), quote.products_total, quote.delivery);
    assert_eq!(
        told(shop.quote(&cart, None, None).await),
        (0, 300, Some(0)),
        "nothing delivers"
    );
    shop.method("letter", 49, true).await;
    shop.method("parcel", 50, true).await;
    assert_eq!(told(shop.quote(&cart, None, None).await), (1, 150, None));
    assert_eq!(told(shop.quote(&cart, None, Some("letter")).await), (0, 300, Some(49)));
    assert_eq!(told(shop.quote(&cart, None, Some("parcel")).await), (1, 150, Some(50)));
    drop_database(&shared, &database, pool).await;
}

#[tokio::test]
async fn free_delivery_is_measured_before_the_sets_and_a_product_off_sale_completes_none() {
    let Some(shared) = test_pool().await else { return };
    let (database, pool) = own_database(&shared).await;
    let shop = Shop::new(&pool).await;
    let (knife, sharpener) = (
        shop.product("knife", 15_000).await,
        shop.product("sharpener", 5_000).await,
    );
    let good = sets::settings(10, &[&[&knife], &[&sharpener]]);
    let ended = SetSettings {
        ends_at: Some("2000-01-01T00:00:00Z".into()),
        percent: 50,
        ..good.clone()
    };
    sets::add(&shop.svc, &ended).await;
    let cart: Vec<CartLine> = vec![line(&knife, 1), line(&sharpener, 1)];
    shop.method("courier", 1_900, true).await;
    let before = shop.quote(&cart, None, Some("courier")).await;
    assert!(before.sets.is_empty() && before.lines.iter().all(|l| l.pieces.is_empty()));
    sets::add(&shop.svc, &good).await;
    let quote = shop.quote(&cart, None, Some("courier")).await;
    assert_eq!((quote.delivery, quote.total), (Some(0), 18_000));
    shop.svc.retire("feed".into(), "sharpener".into()).await.unwrap();
    let quote = shop.quote(&cart, None, None).await;
    assert_eq!((quote.left_out, quote.sets.len(), quote.total), (vec![1], 0, 15_000));
    drop_database(&shared, &database, pool).await;
}
