use storeapi::{LocalText, Order, OrderDelivery, OrderLine, OrderState, ProductKind};
use url::Url;

use crate::order_mail::MailKind;
use crate::order_mail_text::{clean, money, order_link, order_mail, Mail};

pub(crate) fn line(title: &str, quantity: i64, unit_price: i64) -> OrderLine {
    OrderLine {
        index: 0,
        product_id: "p".into(),
        kind: ProductKind::Physical,
        external_ref: "r".into(),
        title: title.into(),
        quantity,
        unit_price,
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
        lines: vec![line("Kask Żuraw", 2, 12_900), line("Śruba", 1, 50)],
        delivery: Some(OrderDelivery {
            key: "courier".into(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: 1_500,
        }),
        number: Some("KV-1024".into()),
        attention: Vec::new(),
        created_at: "2026-12-22T10:00:00.000000Z".into(),
        payable_until: None,
        paid_at: Some("2026-12-22T10:01:00.000000Z".into()),
        paid_provider: Some("fake".into()),
        cancelled_at: None,
        refund_requested_at: None,
        refunded_at: None,
        charged_back_at: None,
        refunded_in_parts: None,
    }
}

fn shop() -> Url {
    "https://shop.example/kovan/".parse().unwrap()
}

fn written(kind: MailKind, language: Option<&str>, tracking: &str) -> Mail {
    order_mail(kind, &shop(), language, &paid_order("o-1", "u-1"), tracking)
}

const PL_END: &str = "\nStronę zamówienia otworzysz tutaj:\nhttps://shop.example/kovan/#/orders/o-1\n\n\
    Jeśli zamówienie złożono bez konta, strona otworzy się tylko w przeglądarce, w której je złożono.\n\n\
    Jeśli to nie Twoje zamówienie, zignoruj tę wiadomość.\n";
const EN_END: &str = "\nOpen the page of the order here:\nhttps://shop.example/kovan/#/orders/o-1\n\n\
    If the order was made without an account, the page opens only in the browser that ordered.\n\n\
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
fn the_link_keeps_the_path_of_the_shop() {
    for (base, link) in [
        ("https://shop.example", "https://shop.example/#/orders/o-1"),
        ("https://shop.example/kovan", "https://shop.example/kovan/#/orders/o-1"),
        ("https://shop.example/kovan/", "https://shop.example/kovan/#/orders/o-1"),
        (
            "http://localhost:8080/a%20b/c",
            "http://localhost:8080/a%20b/c/#/orders/o-1",
        ),
    ] {
        assert_eq!(order_link(&base.parse().unwrap(), "o-1"), link, "{base}");
    }
}

#[test]
fn an_amount_has_the_minor_units_of_its_currency() {
    for (minor, currency, polish, text) in [
        (5, "PLN", true, "0,05 PLN"),
        (123_456, "EUR", false, "1234.56 EUR"),
        (500, "JPY", true, "500 JPY"),
        (1_234, "KWD", false, "1.234 KWD"),
        (-150, "PLN", false, "-1.50 PLN"),
    ] {
        assert_eq!(money(minor, currency, polish), text);
    }
}

#[test]
fn foreign_text_adds_no_line_and_hides_nothing() {
    assert_eq!(clean(" a\r\nb\u{2028}c\u{200b}d\u{202e}\te\0 ", 200), "a b cd e");
    assert_eq!(clean("żżżż", 7), "żż…");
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
