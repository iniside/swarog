use storeapi::{MAX_CART_LINES, MAX_LINE_QUANTITY, MAX_PRICE};

use super::{smallest_payable, unit_price, ListLine, Priced, PromoCode, Refusal, SmallestSum};
use crate::cart_rule::price_cart;
use crate::code_with_sets::CodeWithSets;
use crate::set_rule::Cart;

fn code(percent: i32) -> PromoCode {
    PromoCode {
        code: "SPRING".into(),
        percent,
        smallest_sum: None,
        covered: None,
    }
}

fn line(product_id: &str, quantity: i64, list_price: i64) -> ListLine<'_> {
    ListLine {
        product_id,
        quantity,
        list_price,
    }
}

/// A cart without a set.
fn price(
    lines: &[ListLine<'_>],
    currency: &str,
    code: &PromoCode,
    delivery: Option<i64>,
    smallest_payable: i64,
) -> Result<Priced, Refusal> {
    let cart = Cart {
        lines,
        sets: &[],
        beside: delivery,
        smallest_payable,
        most_lines: MAX_CART_LINES,
    };
    let priced = price_cart(&cart, currency, CodeWithSets::Both, Some(code));
    match priced.refusal {
        Some(refusal) => Err(refusal),
        None => Ok(Priced {
            unit_prices: priced.lines.iter().flatten().map(|p| p.unit_price).collect(),
            products_total: priced.products_total,
            taken_off: priced.taken_off,
        }),
    }
}

fn pln(amount: i64) -> SmallestSum {
    SmallestSum {
        amount,
        currency: "PLN".into(),
    }
}

#[test]
fn a_discount_rounds_to_the_nearest_minor_unit_halves_up_and_leaves_one() {
    for (list, percent, want) in [
        (1_000, 10, 900),
        (999, 10, 899),
        (994, 10, 895),
        (995, 10, 895),
        (996, 10, 896),
        (49, 1, 49),
        (50, 1, 49),
        (5, 10, 4),
        (4, 10, 4),
        (3, 50, 1),
        (10, 90, 1),
        (6, 90, 1),
        (5, 90, 1),
        (2, 90, 1),
        (1, 90, 1),
        (1, 1, 1),
        (0, 90, 0),
        (MAX_PRICE, 90, MAX_PRICE / 10),
    ] {
        assert_eq!(unit_price(list, percent), want, "{percent}% off {list}");
    }
}

#[test]
fn each_line_has_its_unit_price_and_the_sums_agree() {
    let only = PromoCode {
        covered: Some(vec!["a".into(), "c".into()]),
        ..code(15)
    };
    let lines = [
        line("a", 3, 333),
        line("b", 2, 1_000),
        line("a", 1, 333),
        line("c", 1, 0),
    ];
    let priced = price(&lines, "PLN", &only, Some(990), 200).unwrap();
    assert_eq!(priced.unit_prices, [283, 1_000, 283, 0]);
    assert_eq!((priced.products_total, priced.taken_off), (3_132, 200));
    let listed: i64 = lines.iter().map(|l| l.list_price * l.quantity).sum();
    assert_eq!(listed - priced.taken_off, priced.products_total);
}

#[test]
fn the_dearest_cart_is_priced() {
    let lines = vec![line("a", MAX_LINE_QUANTITY, MAX_PRICE); MAX_CART_LINES];
    let listed = MAX_CART_LINES as i64 * MAX_LINE_QUANTITY * MAX_PRICE;
    let priced = price(&lines, "PLN", &code(90), Some(MAX_PRICE), 200).unwrap();
    assert_eq!(
        (priced.products_total, priced.taken_off),
        (listed / 10, listed / 10 * 9)
    );
}

#[test]
fn a_code_that_takes_nothing_off_does_not_apply() {
    let nothing = |lines: &[ListLine<'_>], percent| price(lines, "PLN", &code(percent), Some(1_000), 200);
    assert_eq!(nothing(&[line("a", 1_000, 49)], 1), Err(Refusal::TakesNothing));
    assert_eq!(nothing(&[line("a", 1_000, 1)], 90), Err(Refusal::TakesNothing));
    assert_eq!(nothing(&[line("a", 1, 0)], 90), Err(Refusal::TakesNothing));
    assert_eq!(
        nothing(&[line("a", 1, 49), line("b", 1, 50)], 1).unwrap().taken_off,
        1,
        "one piece is enough"
    );
}

#[test]
fn the_smallest_payable_amount_is_measured_with_the_delivery() {
    let ask = |list, delivery| price(&[line("a", 1, list)], "PLN", &code(50), delivery, 200);
    assert_eq!(ask(398, Some(0)), Err(Refusal::TotalTooSmall(200)));
    assert_eq!(ask(400, Some(0)).unwrap().products_total, 200);
    assert_eq!(ask(20, Some(189)), Err(Refusal::TotalTooSmall(200)));
    assert_eq!(ask(20, Some(190)).unwrap().products_total, 10);
    assert_eq!(ask(20, None).unwrap().products_total, 10, "no method, no judgement");
}

#[test]
fn the_smallest_sum_counts_the_covered_products_at_list_prices_in_its_currency() {
    let from = |amount| PromoCode {
        smallest_sum: Some(pln(amount)),
        covered: Some(vec!["a".into()]),
        ..code(50)
    };
    let lines = [line("a", 2, 500), line("b", 1, 9_000)];
    assert!(price(&lines, "PLN", &from(1_000), None, 200).is_ok());
    assert_eq!(
        price(&lines, "PLN", &from(1_001), None, 200),
        Err(Refusal::SumTooSmall(pln(1_001)))
    );
    assert_eq!(
        price(&lines, "EUR", &from(1_000), None, 200),
        Err(Refusal::OtherCurrency)
    );
    assert_eq!(price(&lines[1..], "PLN", &from(1), None, 200), Err(Refusal::NoProduct));
    assert!(
        price(&lines, "EUR", &code(50), None, 200).is_ok(),
        "a code without a smallest sum has no currency"
    );
}

#[test]
fn the_smallest_payable_setting_takes_a_whole_number_only() {
    for unset in [None, Some(""), Some("  ")] {
        assert_eq!(smallest_payable(unset).unwrap(), 200);
    }
    assert_eq!(smallest_payable(Some(" 1 ")).unwrap(), 1);
    assert_eq!(smallest_payable(Some("1000000000")).unwrap(), MAX_PRICE);
    for bad in ["0", "-1", "2.00", "1000000001", "two"] {
        let e = smallest_payable(Some(bad)).unwrap_err().to_string();
        assert!(e.contains("STORE_SMALLEST_PAYABLE"), "{bad}: {e}");
    }
}

#[test]
fn a_refusal_that_speaks_of_an_account_has_its_own_word() {
    assert_eq!(Refusal::AlreadyUsed.word(), storeapi::CODE_ALREADY_USED);
    assert_eq!(Refusal::HeldByOwnOrder.word(), storeapi::CODE_HELD_BY_UNPAID_ORDER);
}
