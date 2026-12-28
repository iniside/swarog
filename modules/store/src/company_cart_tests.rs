use std::collections::HashMap;

use super::{breaks, price_company_cart, CompanyCart, QuantityPrice};
use crate::promo_rule::{ListLine, Refusal};
use crate::set_rule::tests::line;

fn rows(rows: &[(i64, i64)]) -> Vec<QuantityPrice> {
    let row = |&(least_quantity, price)| QuantityPrice { least_quantity, price };
    rows.iter().map(row).collect()
}

/// `delivery` is what a method costs and the sum it is free from.
fn price(
    lines: &[ListLine<'_>],
    listed: &[(&'static str, &[(i64, i64)])],
    delivery: Option<(i64, i64)>,
) -> CompanyCart {
    let listed: HashMap<&str, Vec<QuantityPrice>> = listed.iter().map(|(id, of)| (*id, rows(of))).collect();
    let cost = |sum| delivery.map(|(price, free_from)| if sum >= free_from { 0 } else { price });
    price_company_cart(lines, "PLN", &listed, cost, 200, false)
}

fn unit_prices(cart: &CompanyCart) -> Vec<i64> {
    cart.lines.iter().map(|paid| paid.unit_price).collect()
}

const FREE: Option<(i64, i64)> = Some((0, 0));

#[test]
fn a_break_counts_from_its_quantity_on_with_all_pieces_of_the_product() {
    let listed: [(&str, &[(i64, i64)]); 1] = [("a", &[(5, 900), (10, 800)])];
    for (pieces, unit) in [(1, 1_000), (4, 1_000), (5, 900), (9, 900), (10, 800), (1_000, 800)] {
        let cart = price(&[line("a", pieces, 1_000)], &listed, FREE);
        assert_eq!(
            (unit_prices(&cart), cart.products_total),
            (vec![unit], unit * pieces),
            "{pieces}"
        );
    }
    let parted = [line("a", 3, 1_000), line("b", 9, 500), line("a", 2, 1_000)];
    let cart = price(&parted, &listed, FREE);
    assert_eq!(
        unit_prices(&cart),
        [900, 500, 900],
        "the two lines of a have five pieces"
    );
    assert_eq!(cart.products_total, 9_000);
}

#[test]
fn a_company_never_pays_more_than_the_public_price_or_than_for_fewer_pieces() {
    let listed: [(&str, &[(i64, i64)]); 1] = [("a", &[(1, 1_100), (5, 900), (10, 950)])];
    for (pieces, unit) in [(1, 1_000), (5, 900), (10, 900)] {
        assert_eq!(unit_prices(&price(&[line("a", pieces, 1_000)], &listed, FREE)), [unit]);
    }
    assert_eq!(breaks(1_000, &rows(listed[0].1)), rows(&[(1, 1_000), (5, 900)]));
    assert_eq!(breaks(1_000, &rows(&[(1, 700), (2, 600)])), rows(&[(1, 700), (2, 600)]));
    assert_eq!(breaks(1_000, &[]), rows(&[(1, 1_000)]));
}

#[test]
fn below_the_smallest_payable_total_the_public_prices_count_for_the_whole_cart() {
    let listed: [(&str, &[(i64, i64)]); 2] = [("a", &[(1, 50)]), ("b", &[(1, 149)])];
    let cart = [line("a", 1, 300), line("b", 1, 400)];
    let priced = price(&cart, &listed, FREE);
    assert_eq!((unit_prices(&priced), priced.products_total), (vec![300, 400], 700));
    // One more reaches it, and so does a delivery that is paid; without a chosen one it is not judged.
    let enough: [(&str, &[(i64, i64)]); 2] = [("a", &[(1, 50)]), ("b", &[(1, 150)])];
    assert_eq!(price(&cart, &enough, FREE).products_total, 200);
    assert_eq!(price(&cart, &listed, Some((1, 1_000))).products_total, 199);
    assert_eq!(price(&cart, &listed, None).products_total, 199);
    // The delivery is that of the prices that count.
    let priced = price(&cart, &[("a", &[(1, 0)]), ("b", &[(1, 0)])], Some((100, 700)));
    assert_eq!((priced.products_total, priced.delivery), (700, Some(0)));
}

#[test]
fn the_delivery_is_free_from_the_threshold_on_the_companys_prices() {
    let listed: [(&str, &[(i64, i64)]); 1] = [("a", &[(1, 900)])];
    for (pieces, delivery) in [(11, 100), (12, 0)] {
        let cart = price(&[line("a", pieces, 1_000)], &listed, Some((100, 10_800)));
        assert_eq!(cart.delivery, Some(delivery), "{pieces}");
    }
}

#[test]
fn a_code_never_applies() {
    let cart = price_company_cart(&[line("a", 1, 1_000)], "PLN", &HashMap::new(), |_| None, 200, true);
    assert_eq!((cart.refusal, cart.products_total), (Some(Refusal::ForCompany), 1_000));
}
