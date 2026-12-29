use opsapi::{Error, Status};
use storeapi::{
    ApprovalState, CartLine, CartQuote, LineExtra, LocalText, QuotedExtra, VatOfRate, CODE_TOTAL_TOO_SMALL,
    EXTRAS_NOT_TAKEN, EXTRA_NOT_FOR_PRODUCT, EXTRA_NOT_OFFERED, EXTRA_OTHER_CURRENCY, EXTRA_TEXT_WRONG, EXTRA_TWICE,
    MAX_LINE_EXTRAS,
};

use crate::checkout_code_tests::quote;
use crate::company_checkout::tests::{anna, setup};
use crate::company_prices::tests::COMPANY;
use crate::delivery::tests::{settings as method_settings, CURRENCY};
use crate::extra_offers::tests::{put, settings};
use crate::extra_offers::{AppliesTo, ExtraSettings};
use crate::order_delivery::tests::PRICE;
use crate::order_tests::line;
use crate::product_sets::tests as sets;
use crate::promo_codes::tests::{add, settings as code_settings};
use crate::vat::tests::Kit;

/// An extra that is on, for every product.
fn on(price: i64) -> ExtraSettings {
    ExtraSettings {
        currency: CURRENCY.into(),
        active: true,
        ..settings(price)
    }
}

fn extra(key: &str, text: Option<&str>) -> LineExtra {
    LineExtra {
        key: key.into(),
        text: text.map(Into::into),
    }
}

fn with(product_id: &str, quantity: i64, extras: &[LineExtra]) -> CartLine {
    CartLine {
        extras: extras.to_vec(),
        ..line(product_id, quantity)
    }
}

/// The quote as it would be without what it says of extras.
fn goods_only(quote: &CartQuote) -> CartQuote {
    let mut quote = quote.clone();
    quote.total -= quote.extras_total;
    quote.extras_total = 0;
    quote.vat = None;
    for line in &mut quote.lines {
        line.extras.clear();
        line.refused_extras.clear();
    }
    quote
}

#[tokio::test(flavor = "multi_thread")]
async fn extras_stand_beside_the_goods_their_set_their_code_and_the_free_delivery() {
    let Some(k) = Kit::new().await else { return };
    k.courier_rate(1, Some(2_300)).await;
    let knife = k.product("knife", 4_000, Some(2_300)).await;
    let book = k.product("book", 1_000, Some(500)).await;
    let svc = k.s.svc();
    sets::add(svc, &sets::settings(10, &[&[&knife], &[&book]])).await;
    add(svc, "TENTH", &code_settings(10)).await;
    put(svc, "engraving", None, &on(4_900)).await;
    let wrap = ExtraSettings {
        vat_rate_bp: 800,
        text_max: None,
        no_return: false,
        ..on(900)
    };
    put(svc, "wrap", None, &wrap).await;
    let free = ExtraSettings {
        vat_rate_bp: 0,
        ..on(0)
    };
    put(svc, "card", None, &free).await;

    let plain = [line(&knife, 1), line(&knife, 2), line(&book, 1)];
    let asked = [
        with(&knife, 1, &[extra("wrap", None), extra("engraving", Some("Ala"))]),
        with(&knife, 2, &[extra("engraving", Some("Ola"))]),
        with(&book, 1, &[extra("card", None)]),
    ];
    for code in [None, Some("TENTH")] {
        let method = Some(k.s.courier.as_str());
        let without = quote(&k.s, &plain, code, method).await.unwrap();
        let quoted = quote(&k.s, &asked, code, method).await.unwrap();
        assert_eq!((without.sets.len(), without.code.is_some()), (1, code.is_some()));
        assert_eq!(
            without.delivery,
            Some(PRICE),
            "the goods with their extras would be past the free delivery"
        );
        assert_eq!(quoted.extras_total, 900 + 3 * 4_900);
        assert_eq!(
            goods_only(&quoted),
            CartQuote {
                vat: None,
                ..without.clone()
            }
        );
        assert!(quoted.lines.iter().all(|l| l.refused_extras.is_empty()));

        let (before, vat) = (without.vat.unwrap(), quoted.vat.unwrap());
        assert_eq!((vat.gross, vat.net + vat.vat), (quoted.total, quoted.total));
        let gross = |rates: &[VatOfRate]| -> Vec<(u32, i64)> { rates.iter().map(|r| (r.rate_bp, r.gross)).collect() };
        let goods = gross(&before.rates);
        assert_eq!(
            gross(&vat.rates),
            [(2_300, goods[0].1 + 3 * 4_900), (800, 900), goods[1]],
            "a free extra is in no rate"
        );
    }

    let quoted = quote(&k.s, &asked, None, None).await.unwrap();
    let names = |e: &ExtraSettings| LocalText {
        pl: Some(e.name_pl.clone()),
        en: Some(e.name_en.clone()),
    };
    let told = |key: &str, price, pieces, no_return| QuotedExtra {
        key: key.into(),
        names: names(&wrap),
        price,
        total: price * pieces,
        no_return,
    };
    assert_eq!(
        quoted.lines[0].extras,
        [told("wrap", 900, 1, false), told("engraving", 4_900, 1, true)]
    );
    assert_eq!(quoted.lines[1].extras, [told("engraving", 4_900, 2, true)]);
    assert_eq!(quoted.lines[2].extras, [told("card", 0, 1, true)]);
    assert_eq!(quoted.total, quoted.products_total + quoted.extras_total);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_smallest_payable_amount_is_judged_with_the_extras_that_count() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    k.s.save(&k.s.courier, Some(1), &method_settings(0)).await;
    let (pin, clip) = (k.product("pin", 100, None).await, k.product("clip", 100, None).await);
    let dear = k.product("dear", 1_000, None).await;
    sets::add(svc, &sets::settings(10, &[&[&pin], &[&clip]])).await;
    add(svc, "MOST", &code_settings(90)).await;
    put(svc, "wrap", None, &on(100)).await;
    let method = Some(k.s.courier.as_str());

    let in_set = |extras: &[LineExtra]| [with(&pin, 1, extras), line(&clip, 1)];
    let coded = |extras: &[LineExtra]| [with(&dear, 1, extras)];
    for missing in [vec![], vec![extra("nothing", None)]] {
        let quoted = quote(&k.s, &in_set(&missing), None, method).await.unwrap();
        assert_eq!((quoted.sets.len(), quoted.total), (0, 200), "180 is below 200");
        let quoted = quote(&k.s, &coded(&missing), Some("MOST"), method).await.unwrap();
        assert_eq!(quoted.refusal.unwrap().reason, CODE_TOTAL_TOO_SMALL);
        assert_eq!(quoted.total, 1_000);
    }
    let wrapped = [extra("wrap", None)];
    let quoted = quote(&k.s, &in_set(&wrapped), None, method).await.unwrap();
    assert_eq!((quoted.sets.len(), quoted.total), (1, 280));
    let quoted = quote(&k.s, &coded(&wrapped), Some("MOST"), method).await.unwrap();
    assert_eq!((quoted.refusal, quoted.total), (None, 200));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extra_that_cannot_be_had_is_named_with_its_reason_and_the_rest_counts() {
    let Some(k) = Kit::new().await else { return };
    let svc = k.s.svc();
    let knife = k.product("knife", 1_000, None).await;
    let pan = k.product("pan", 1_000, None).await;
    let off = ExtraSettings {
        active: false,
        ..on(10)
    };
    let for_pans = ExtraSettings {
        applies_to: AppliesTo::Products(vec![pan.clone()]),
        ..on(10)
    };
    let abroad = ExtraSettings {
        currency: "EUR".into(),
        ..on(10)
    };
    let no_text = ExtraSettings {
        text_max: None,
        ..on(300)
    };
    for (key, offer) in [
        ("off", &off),
        ("pans", &for_pans),
        ("abroad", &abroad),
        ("wrap", &no_text),
        ("engraving", &on(500)),
        ("long", &on(10)),
    ] {
        put(svc, key, None, offer).await;
    }
    let asked = [
        extra("nobody", None),
        extra("no\0key", None),
        extra("off", None),
        extra("pans", None),
        extra("abroad", None),
        extra("engraving", None),
        extra("engraving", Some("Ala")),
        extra("wrap", Some("Ala")),
        extra("long", Some(&"x".repeat(41))),
    ];
    let cart = [
        with("00000000-0000-4000-8000-000000000000", 1, &asked[..1]),
        with(&knife, 2, &asked),
        with(&pan, 1, &[extra("pans", None)]),
    ];
    let quoted = quote(&k.s, &cart, None, None).await.unwrap();
    assert_eq!(quoted.left_out, [0]);
    let refused: Vec<(&str, &str)> = quoted.lines[0]
        .refused_extras
        .iter()
        .map(|r| (r.key.as_str(), r.reason.as_str()))
        .collect();
    let want = [
        ("nobody", EXTRA_NOT_OFFERED),
        ("no\0key", EXTRA_NOT_OFFERED),
        ("off", EXTRA_NOT_OFFERED),
        ("pans", EXTRA_NOT_FOR_PRODUCT),
        ("abroad", EXTRA_OTHER_CURRENCY),
        ("engraving", EXTRA_TWICE),
        ("wrap", EXTRA_TEXT_WRONG),
        ("long", EXTRA_TEXT_WRONG),
    ];
    assert_eq!(refused, want);
    let had: Vec<&str> = quoted.lines[0].extras.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(had, ["engraving"], "a quote asks for no text");
    assert_eq!(quoted.lines[1].extras.len(), 1);
    assert_eq!((quoted.extras_total, quoted.total), (1_010, 4_010));

    let many = vec![extra("wrap", None); MAX_LINE_EXTRAS + 1];
    let e = quote(&k.s, &[with(&knife, 1, &many)], None, None).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_other_call_with_cart_lines_refuses_extras_as_a_whole() {
    let Some((k, _)) = setup().await else { return };
    let pan = k.product("pan", 1_230, Some(2_300)).await;
    let svc = k.s.svc();
    put(svc, "wrap", None, &on(100)).await;
    let lines = [line(&pan, 1), with(&pan, 1, &[extra("wrap", None)])];
    let refused = |what: &str, e: Error| {
        assert_eq!(e.status, Status::Invalid, "{what}: {e:?}");
        assert!(e.msg.starts_with(&format!("{EXTRAS_NOT_TAKEN}: ")), "{what}: {e:?}");
    };

    let for_company = k.for_company(&lines, 1);
    let private = crate::orders::CheckoutRequest {
        company_id: None,
        ..for_company.clone()
    };
    refused("a checkout", k.press(&private).await.unwrap_err());
    refused("a company's checkout", k.press(&for_company).await.unwrap_err());
    let quoted = svc.quote_company_cart(anna(), COMPANY.into(), lines.to_vec(), None, None, None);
    refused("a company's quote", quoted.await.unwrap_err());
    let request = crate::company_approvals::ApprovalRequest {
        lines: lines.to_vec(),
        key: "k".into(),
        delivery_method: None,
        shown_total: 1,
        code: None,
        note: None,
    };
    let asked = svc.ask_company_approval(anna(), COMPANY.into(), request.clone());
    refused("a request for approval", asked.await.unwrap_err());
    let (id, seen) = (pan.clone(), Some(ApprovalState::Waiting));
    let revised = svc.revise_company_approval(anna(), COMPANY.into(), id, seen, 1, request);
    refused("a new revision", revised.await.unwrap_err());
    assert_eq!(k.made().await, (0, 0));
    k.close().await;
}
