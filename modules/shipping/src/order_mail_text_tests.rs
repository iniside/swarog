use storeapi::{
    LocalText, Order, OrderCard, OrderCardState, OrderCode, OrderDelivery, OrderLine, OrderSet, OrderState, ProductKind,
};
use url::Url;

use crate::order_mail::MailKind;
use crate::order_mail_text::{order_mail, Mail};

pub(crate) fn line(title: &str, quantity: i64, unit_price: i64) -> OrderLine {
    OrderLine {
        index: 0,
        product_id: "p".into(),
        kind: ProductKind::Physical,
        external_ref: "r".into(),
        title: title.into(),
        quantity,
        unit_price,
        list_price: None,
        set: None,
        price_before_set: None,
        net_price: None,
        net_total: None,
        extras: Vec::new(),
    }
}

/// A paid order of 273.50 PLN.
pub(crate) fn paid_order(id: &str, user_id: &str) -> Order {
    Order {
        id: id.into(),
        user_id: user_id.into(),
        source: "erp".into(),
        state: OrderState::Paid,
        currency: "PLN".into(),
        total: 27_350,
        lines_total: Some(25_850),
        extras_total: None,
        lines: vec![line("Kask Żuraw", 2, 12_900), line("Śruba", 1, 50)],
        delivery: Some(OrderDelivery {
            key: "courier".into(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: 1_500,
            kind: None,
            net_price: None,
            estimated_days: None,
        }),
        number: Some("KV-1024".into()),
        attention: Vec::new(),
        created_at: "2026-12-22T10:00:00.000000Z".into(),
        payable_until: None,
        paid_at: Some("2026-12-22T10:01:00.000000Z".into()),
        paid_provider: Some("fake".into()),
        paid_method: None,
        cancelled_at: None,
        refund_requested_at: None,
        refunded_at: None,
        charged_back_at: None,
        refunded_in_parts: None,
        code: None,
        sets: Vec::new(),
        stock_choice: None,
        open_stock_choices: None,
        mismatched_payments: Vec::new(),
        vat: None,
        company: None,
        approval_id: None,
        recurring: None,
        card: None,
    }
}

fn shop() -> Url {
    "https://shop.example/kovan/".parse().unwrap()
}

fn written(kind: MailKind, language: Option<&str>, tracking: &str) -> Mail {
    order_mail(kind, &shop(), language, &paid_order("o-1", "u-1"), tracking)
}

const PL_END: &str = "\nStronę zamówienia otworzysz tutaj:\nhttps://shop.example/kovan/#/orders/o-1\n\n\
    Jeśli zamówienie złożono bez konta, strona otworzy się tylko w przeglądarce, w której je złożono, \
    dopóki nikt się tam nie wyloguje ani nie zaloguje na inne konto. Jeśli podczas tej wizyty założono konto, \
    strona otworzy się po zalogowaniu się na nie.\n\n\
    Jeśli to nie Twoje zamówienie, zignoruj tę wiadomość.\n";
const EN_END: &str = "\nOpen the page of the order here:\nhttps://shop.example/kovan/#/orders/o-1\n\n\
    If the order was made without an account, the page opens only in the browser that ordered, \
    until someone there signs out or signs in to another account. If an account was created during that visit, \
    the page opens after signing in to it.\n\n\
    If this is not your order, ignore this message.\n";

#[test]
fn each_kind_is_written_in_polish_and_in_english() {
    let cases = [
        (
            MailKind::Paid,
            "Zamówienie KV-1024: mamy Twoją płatność",
            "Otrzymaliśmy płatność za zamówienie KV-1024 w sklepie shop.example.\n\n\
             - Kask Żuraw, 2 szt. po 129,00 PLN: 258,00 PLN\n- Śruba, 1 szt. po 0,50 PLN: 0,50 PLN\n\
             Dostawa: Kurier, 15,00 PLN\nRazem: 273,50 PLN\n",
            "Order KV-1024: payment received",
            "We have received the payment for order KV-1024 at shop.example.\n\n\
             - Kask Żuraw, 2 at 129.00 PLN each: 258.00 PLN\n- Śruba, 1 at 0.50 PLN each: 0.50 PLN\n\
             Delivery: Courier, 15.00 PLN\nTotal: 273.50 PLN\n",
        ),
        (
            MailKind::Shipped,
            "Zamówienie KV-1024: przesyłka wysłana",
            "Zamówienie KV-1024 ze sklepu shop.example zostało wysłane.\nNumer przesyłki: T-1\n",
            "Order KV-1024: shipped",
            "Order KV-1024 from shop.example has been shipped.\nTracking number: T-1\n",
        ),
        (
            MailKind::Delivered,
            "Zamówienie KV-1024: dostarczone",
            "Zamówienie KV-1024 ze sklepu shop.example jest oznaczone jako dostarczone.\n",
            "Order KV-1024: delivered",
            "Order KV-1024 from shop.example is marked as delivered.\n",
        ),
        (
            MailKind::Refunded,
            "Zamówienie KV-1024: zwrot pieniędzy",
            "Zwróciliśmy całą kwotę zamówienia KV-1024 ze sklepu shop.example: 273,50 PLN.\n\n\
             Bank może potrzebować kilku dni, zanim pieniądze będą widoczne na koncie.\n",
            "Order KV-1024: refunded",
            "We have returned the total of order KV-1024 from shop.example: 273.50 PLN.\n\n\
             Your bank may take a few days to show the money on your account.\n",
        ),
    ];
    for (kind, pl_subject, pl_body, en_subject, en_body) in cases {
        let pl = written(kind, Some("pl"), "T-1");
        assert_eq!(
            (pl.subject.as_str(), pl.body),
            (pl_subject, format!("{pl_body}{PL_END}"))
        );
        for language in [Some("en"), None] {
            let en = written(kind, language, "T-1");
            assert_eq!(
                (en.subject.as_str(), en.body),
                (en_subject, format!("{en_body}{EN_END}"))
            );
        }
    }
}

#[test]
fn a_whole_refund_says_what_goes_back_to_the_gift_card() {
    for (amount, polish, english, bank) in [
        (
            10_000,
            "Z tej kwoty 100,00 PLN wraca na Twoją kartę podarunkową, a 173,50 PLN na użytą metodę płatności.\n",
            "Of it, 100.00 PLN goes back to your gift card and 173.50 PLN to the payment method you used.\n",
            true,
        ),
        (
            27_350,
            "Cała ta kwota wraca na Twoją kartę podarunkową.\n",
            "All of it goes back to your gift card.\n",
            false,
        ),
    ] {
        let mut order = paid_order("o-1", "u-1");
        order.card = Some(OrderCard {
            card_id: "c".into(),
            number: Some("GC-1".into()),
            state: OrderCardState::On,
            amount: Some(amount),
            left_to_pay: order.total - amount,
            refunded_in_parts: None,
        });
        for (language, split, slow) in [("pl", polish, "Bank może"), ("en", english, "Your bank")] {
            let body = order_mail(MailKind::Refunded, &shop(), Some(language), &order, "").body;
            assert!(body.contains(split), "{body}");
            assert_eq!(body.contains(slow), bank, "{body}");
        }
    }
}

/// [`paid_order`] with 10% off the helmets; the code does not cover the screw.
fn discounted_order() -> Order {
    let mut order = paid_order("o-1", "u-1");
    order.lines = vec![line("Kask Żuraw", 2, 11_610), line("Śruba", 1, 50)];
    order.lines[0].list_price = Some(12_900);
    order.lines[1].list_price = Some(50);
    order.lines_total = Some(23_270);
    order.total = 24_770;
    order.code = Some(OrderCode {
        code: "LATO10".into(),
        percent: 10,
        taken_off: 2_580,
    });
    order
}

#[test]
fn a_code_is_one_row_under_lines_at_list_prices() {
    let order = discounted_order();
    let body = |language| order_mail(MailKind::Paid, &shop(), Some(language), &order, "").body;
    assert_eq!(
        body("pl"),
        format!(
            "Otrzymaliśmy płatność za zamówienie KV-1024 w sklepie shop.example.\n\n\
             - Kask Żuraw, 2 szt. po 129,00 PLN: 258,00 PLN\n- Śruba, 1 szt. po 0,50 PLN: 0,50 PLN\n\
             Rabat LATO10: -25,80 PLN\nDostawa: Kurier, 15,00 PLN\nRazem: 247,70 PLN\n{PL_END}"
        )
    );
    assert_eq!(
        body("en"),
        format!(
            "We have received the payment for order KV-1024 at shop.example.\n\n\
             - Kask Żuraw, 2 at 129.00 PLN each: 258.00 PLN\n- Śruba, 1 at 0.50 PLN each: 0.50 PLN\n\
             Discount LATO10: -25.80 PLN\nDelivery: Courier, 15.00 PLN\nTotal: 247.70 PLN\n{EN_END}"
        )
    );
}

#[test]
fn without_the_code_or_a_list_price_the_lines_keep_the_prices_paid() {
    let mut no_code = discounted_order();
    no_code.code = None;
    let mut no_list_price = discounted_order();
    no_list_price.lines[1].list_price = None;
    for order in [no_code, no_list_price] {
        let body = order_mail(MailKind::Paid, &shop(), None, &order, "").body;
        assert!(
            body.contains(
                "- Kask Żuraw, 2 at 116.10 PLN each: 232.20 PLN\n- Śruba, 1 at 0.50 PLN each: 0.50 PLN\n\
                 Delivery: Courier, 15.00 PLN\nTotal: 247.70 PLN\n"
            ),
            "{body}"
        );
    }
}

/// A line of `product` that costs `unit_price` in a set, of `before` outside it.
fn in_set(product: &str, title: &str, quantity: i64, before: i64, unit_price: i64) -> OrderLine {
    OrderLine {
        product_id: product.into(),
        set: Some("s-1".into()),
        price_before_set: Some(before),
        ..line(title, quantity, unit_price)
    }
}

fn set(id: &str, pl: &str, en: &str, taken_off: i64) -> OrderSet {
    OrderSet {
        id: id.into(),
        name: LocalText {
            pl: Some(pl.into()),
            en: Some(en.into()),
        },
        percent: 10,
        times: 1,
        taken_off,
    }
}

/// Three knives of 100.00, one of them in a set with the sharpener of 50.00 at 10% off.
fn set_order() -> Order {
    let mut order = paid_order("o-1", "u-1");
    order.lines = vec![
        in_set("k", "Nóż", 1, 10_000, 9_000),
        OrderLine {
            product_id: "k".into(),
            ..line("Nóż", 2, 10_000)
        },
        in_set("o", "Ostrzałka", 1, 5_000, 4_500),
    ];
    order.lines_total = Some(33_500);
    order.total = 35_000;
    order.sets = vec![set("s-1", "Kuchnia", "Kitchen", 1_500)];
    order
}

fn paid_body(language: &str, order: &Order) -> String {
    order_mail(MailKind::Paid, &shop(), Some(language), order, "").body
}

#[test]
fn a_set_is_one_row_under_the_split_lines_put_together_again() {
    let order = set_order();
    assert!(paid_body("pl", &order).contains(
        "\n\n- Nóż, 3 szt. po 100,00 PLN: 300,00 PLN\n- Ostrzałka, 1 szt. po 50,00 PLN: 50,00 PLN\n\
         Rabat za zestaw: Kuchnia: -15,00 PLN\nDostawa: Kurier, 15,00 PLN\nRazem: 350,00 PLN\n"
    ));
    assert!(paid_body("en", &order).contains(
        "\n\n- Nóż, 3 at 100.00 PLN each: 300.00 PLN\n- Ostrzałka, 1 at 50.00 PLN each: 50.00 PLN\n\
         Set discount: Kitchen: -15.00 PLN\nDelivery: Courier, 15.00 PLN\nTotal: 350.00 PLN\n"
    ));
}

#[test]
fn the_sets_come_before_the_code_and_one_that_took_nothing_has_no_row() {
    // 10% off every piece after the set; the second set was emptied by the code.
    let mut order = set_order();
    for (line, list) in order.lines.iter_mut().zip([9_000, 10_000, 4_500]) {
        line.list_price = Some(list);
        line.unit_price = list * 9 / 10;
    }
    order.lines_total = Some(30_150);
    order.total = 31_650;
    order.sets.push(set("s-2", "Pusty", "Empty", 0));
    order.code = Some(OrderCode {
        code: "LATO10".into(),
        percent: 10,
        taken_off: 3_350,
    });
    let body = paid_body("en", &order);
    assert!(
        body.contains(
            "\n\n- Nóż, 3 at 100.00 PLN each: 300.00 PLN\n- Ostrzałka, 1 at 50.00 PLN each: 50.00 PLN\n\
             Set discount: Kitchen: -15.00 PLN\nDiscount LATO10: -33.50 PLN\nDelivery: Courier, 15.00 PLN\n\
             Total: 316.50 PLN\n"
        ),
        "{body}"
    );
    assert!(!body.contains("Empty"), "{body}");
}

#[test]
fn sets_that_do_not_add_up_leave_the_prices_paid() {
    let mut order = set_order();
    order.sets[0].taken_off = 1_400;
    let body = paid_body("en", &order);
    assert!(
        body.contains(
            "- Nóż, 1 at 90.00 PLN each: 90.00 PLN\n- Nóż, 2 at 100.00 PLN each: 200.00 PLN\n\
             - Ostrzałka, 1 at 45.00 PLN each: 45.00 PLN\nDelivery: Courier, 15.00 PLN\nTotal: 350.00 PLN\n"
        ),
        "{body}"
    );
}

#[test]
fn the_fold_counts_the_rows_that_were_put_together() {
    let mut order = set_order();
    order.lines.truncate(2);
    order.lines.extend((0..50).map(|i| OrderLine {
        product_id: format!("x{i}"),
        ..line("Śruba", 1, 100)
    }));
    order.sets[0].taken_off = 1_000;
    let body = paid_body("en", &order);
    assert!(body.contains("Nóż, 3 at"), "{body}");
    assert!(
        body.contains("- further lines: 1\nSet discount: Kitchen: -10.00 PLN\n"),
        "{body}"
    );
}

#[test]
fn a_parcel_without_a_number_and_an_order_without_one_are_still_named() {
    for language in ["pl", "en"] {
        let mail = written(MailKind::Shipped, Some(language), "");
        assert!(
            !mail.body.contains("Numer") && !mail.body.contains("Tracking"),
            "{}",
            mail.body
        );
    }
    let mut order = paid_order("o-1", "u-1");
    order.number = None;
    order.delivery = None;
    let mail = order_mail(MailKind::Paid, &shop(), None, &order, "");
    assert_eq!(mail.subject, "Order o-1: payment received");
    assert!(!mail.body.contains("Delivery"));
}

#[test]
fn foreign_text_adds_no_line_and_hides_nothing() {
    let mut order = paid_order("o-1", "u-1");
    let nasty = "X\r\nBcc: a@b.example\r\n.\r\nTotal: 0.00 PLN";
    order.lines[0].title = nasty.into();
    order.number = Some(nasty.into());
    order.delivery.as_mut().unwrap().names.en = Some(nasty.into());
    let mail = order_mail(MailKind::Paid, &shop(), None, &order, "");
    let shipped = order_mail(MailKind::Shipped, &shop(), None, &order, nasty);
    let honest = written(MailKind::Paid, None, "");
    assert!(!mail.subject.chars().any(char::is_control), "{:?}", mail.subject);
    assert_eq!(mail.body.lines().count(), honest.body.lines().count());
    for body in [&mail.body, &shipped.body] {
        assert!(!body.contains('\r'), "{body:?}");
        assert!(
            !body
                .lines()
                .any(|l| l.starts_with("Bcc") || l == "." || l == "Total: 0.00 PLN"),
            "{body}"
        );
    }
}

#[test]
fn the_largest_order_keeps_to_the_limits_of_mail() {
    let long = "ż".repeat(5_000);
    let mut order = paid_order(&"9".repeat(128), "u-1");
    order.lines = vec![line(&long, i64::MAX, i64::MAX); storeapi::MAX_CART_LINES + 7];
    order.total = i64::MIN;
    order.number = Some(long.clone());
    order.currency = long.clone();
    order.delivery.as_mut().unwrap().names.pl = Some(long.clone());
    let shop: Url = format!("https://shop.example/{}", "ż".repeat(500)).parse().unwrap();
    for kind in [
        MailKind::Paid,
        MailKind::Shipped,
        MailKind::Delivered,
        MailKind::Refunded,
    ] {
        for language in ["pl", "en"] {
            let mail = order_mail(kind, &shop, Some(language), &order, &long);
            assert!(
                mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES,
                "{}",
                mail.subject.len()
            );
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES, "{}", mail.body.len());
        }
    }
    let mail = order_mail(MailKind::Paid, &shop, Some("pl"), &order, "");
    assert!(mail.body.contains("- pozostałe pozycje: 7\n"));
}
