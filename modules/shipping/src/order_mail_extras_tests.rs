use storeapi::{LocalText, Order, OrderCode, OrderLine, OrderLineExtra, OrderSet, MAX_CART_LINES, MAX_LINE_EXTRAS};
use url::Url;

use super::MAX_EXTRA_ROWS;
use crate::order_mail::MailKind;
use crate::order_mail_text::order_mail;
use crate::order_mail_text_tests::{line, paid_order};

fn names(pl: &str, en: &str) -> LocalText {
    LocalText {
        pl: Some(pl.into()),
        en: Some(en.into()),
    }
}

fn engraving(text: &str) -> OrderLineExtra {
    OrderLineExtra {
        key: "engraving".into(),
        names: names("Grawer", "Engraving"),
        unit_price: 2_500,
        text: Some(text.into()),
        no_return: true,
    }
}

fn wrap() -> OrderLineExtra {
    OrderLineExtra {
        key: "wrap".into(),
        names: names("Pakowanie", "Gift wrap"),
        unit_price: 0,
        text: None,
        no_return: false,
    }
}

/// Pieces of a knife of 100.00, of 90.00 in the set.
fn knives(quantity: i64, in_set: bool, extras: Vec<OrderLineExtra>) -> OrderLine {
    OrderLine {
        product_id: "k".into(),
        set: in_set.then(|| "s-1".into()),
        price_before_set: in_set.then_some(10_000),
        extras,
        ..line("Nóż", quantity, if in_set { 9_000 } else { 10_000 })
    }
}

/// A set took one of the three knives for Anna and the sharpener; the knife for Jan has another text. The delivery costs 15.00.
fn engraved_order() -> Order {
    let anna = || vec![wrap(), engraving("Anna")];
    let mut order = paid_order("o-1", "u-1");
    order.lines = vec![
        knives(1, true, anna()),
        knives(2, false, anna()),
        knives(1, false, vec![engraving("Jan")]),
        OrderLine {
            product_id: "o".into(),
            set: Some("s-1".into()),
            price_before_set: Some(5_000),
            ..line("Ostrzałka", 1, 4_500)
        },
    ];
    order.sets = vec![OrderSet {
        id: "s-1".into(),
        name: names("Kuchnia", "Kitchen"),
        percent: 10,
        times: 1,
        taken_off: 1_500,
    }];
    order.lines_total = Some(43_500);
    order.extras_total = Some(10_000);
    order.total = 55_000;
    order
}

fn body(language: &str, order: &Order) -> String {
    let shop: Url = "https://shop.example/kovan/".parse().unwrap();
    order_mail(MailKind::Paid, &shop, Some(language), order, "").body
}

/// The amount a row ends with, in minor units.
fn amount(row: &str) -> i64 {
    let (_, amount) = row.strip_suffix(" PLN").unwrap().rsplit_once(' ').unwrap();
    amount.replace([',', '.'], "").parse().unwrap()
}

/// The rows of a mail's order less its total, and that total.
fn sums(body: &str) -> (i64, i64) {
    let block = body.split("\n\n").nth(1).unwrap();
    let (rows, total) = block.trim_end().rsplit_once('\n').unwrap();
    (rows.lines().map(amount).sum(), amount(total))
}

#[test]
fn the_extras_stand_under_their_line_and_the_rows_add_up() {
    let order = engraved_order();
    let pl = body("pl", &order);
    assert!(
        pl.contains(
            "\n\n- Nóż, 3 szt. po 100,00 PLN: 300,00 PLN\n  + Pakowanie, 3 szt. po 0,00 PLN: 0,00 PLN\n  \
             + Grawer, 3 szt. po 25,00 PLN: 75,00 PLN\n- Nóż, 1 szt. po 100,00 PLN: 100,00 PLN\n  \
             + Grawer, 1 szt. po 25,00 PLN: 25,00 PLN\n- Ostrzałka, 1 szt. po 50,00 PLN: 50,00 PLN\n\
             Rabat za zestaw: Kuchnia: -15,00 PLN\nDostawa: Kurier, 15,00 PLN\nRazem: 550,00 PLN\n"
        ),
        "{pl}"
    );
    let en = body("en", &order);
    assert!(
        en.contains(
            "\n\n- Nóż, 3 at 100.00 PLN each: 300.00 PLN\n  + Gift wrap, 3 at 0.00 PLN each: 0.00 PLN\n  \
             + Engraving, 3 at 25.00 PLN each: 75.00 PLN\n- Nóż, 1 at 100.00 PLN each: 100.00 PLN\n  \
             + Engraving, 1 at 25.00 PLN each: 25.00 PLN\n- Ostrzałka, 1 at 50.00 PLN each: 50.00 PLN\n\
             Set discount: Kitchen: -15.00 PLN\nDelivery: Courier, 15.00 PLN\nTotal: 550.00 PLN\n"
        ),
        "{en}"
    );
    for body in [&pl, &en] {
        assert_eq!(sums(body), (55_000, 55_000));
        assert!(!body.contains("Anna") && !body.contains("Jan"), "{body}");
    }
}

/// Neither the prices paid nor the prices before a code change what the extras add.
#[test]
fn the_rows_add_up_with_a_code_and_at_the_prices_paid() {
    let mut paid = engraved_order();
    paid.sets[0].taken_off = 1_400;
    let mut code = engraved_order();
    code.sets.clear();
    for line in &mut code.lines {
        let list = line.price_before_set.take().unwrap_or(line.unit_price);
        line.set = None;
        line.list_price = Some(list);
        line.unit_price = list * 9 / 10;
    }
    code.code = Some(OrderCode {
        code: "LATO10".into(),
        percent: 10,
        taken_off: 4_500,
    });
    code.total = 40_500 + 10_000 + 1_500;
    for language in ["pl", "en"] {
        assert_eq!(sums(&body(language, &paid)), (55_000, 55_000));
        assert_eq!(sums(&body(language, &code)), (52_000, 52_000));
    }
}

#[test]
fn more_extras_than_a_mail_can_list_are_one_row() {
    let long = "ż".repeat(5_000);
    let extras: Vec<OrderLineExtra> = (0..MAX_LINE_EXTRAS)
        .map(|_| OrderLineExtra {
            names: names(&long, &long),
            unit_price: 10,
            ..engraving(&long)
        })
        .collect();
    let mut order = paid_order("o-1", "u-1");
    order.lines = vec![knives(2, false, extras); MAX_CART_LINES];
    order.total = 1_000_000 + 10_000 + 1_500;
    for (language, row) in [
        ("pl", "\nDodatki do produktów: 100,00 PLN\n"),
        ("en", "\nExtras of the products: 100.00 PLN\n"),
    ] {
        let many = body(language, &order);
        assert!(many.contains(row) && !many.contains("  + "), "{many}");
        assert_eq!(sums(&many), (order.total, order.total));
    }

    let mut most = order.clone();
    most.lines = vec![line(&long, i64::MAX, i64::MAX); MAX_CART_LINES];
    for line in most.lines.iter_mut().take(MAX_EXTRA_ROWS / MAX_LINE_EXTRAS) {
        line.extras = order.lines[0].extras.clone();
        line.extras.iter_mut().for_each(|e| e.unit_price = i64::MAX);
    }
    most.currency = long;
    for order in [&order, &most] {
        for language in ["pl", "en"] {
            let len = body(language, order).len();
            assert!(len <= mailevents::MAX_BODY_BYTES, "{len}");
        }
    }
    assert_eq!(body("pl", &most).matches("\n  + ").count(), MAX_EXTRA_ROWS);
}
