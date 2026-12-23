use storeapi::ProductCheck;
use url::Url;
use wishesapi::AlertKind;

use super::{alert_mail, Mail};

fn lamp() -> ProductCheck {
    ProductCheck {
        product_id: "p-1".into(),
        title: "Lampa Żuraw".into(),
        source: "own".into(),
        price: 27_350,
        currency: "PLN".into(),
        on_sale: true,
        available: 3,
    }
}

fn written(kind: AlertKind, language: &str) -> Mail {
    let shop: Url = "https://shop.example/kovan/".parse().unwrap();
    alert_mail(kind, &shop, language, &lamp(), "t0k")
}

const PL_END: &str = "Cena w chwili wysłania tej wiadomości: 273,50 PLN, do wyczerpania zapasów.\n\n\
    Strona produktu:\nhttps://shop.example/kovan/#/product/p-1\n\n\
    Wysyłamy tę wiadomość raz, na Twoją prośbę. Pozostałe powiadomienia o produktach wyłączysz tutaj:\n\
    https://shop.example/kovan/#/stop-alerts?token=t0k\n\nLink działa przez 365 dni.\n";
const EN_END: &str = "Price when this message was sent: 273.50 PLN, while stock lasts.\n\n\
    The page of the product:\nhttps://shop.example/kovan/#/product/p-1\n\n\
    We send this message once, because you asked for it. Stop your other product alerts here:\n\
    https://shop.example/kovan/#/stop-alerts?token=t0k\n\nThe link works for 365 days.\n";

#[test]
fn each_kind_is_written_in_polish_and_in_english() {
    for (kind, pl_subject, pl_news, en_subject, en_news) in [
        (
            AlertKind::Stock,
            "Znów w sprzedaży: Lampa Żuraw",
            "Produkt, na który czekasz w sklepie shop.example, można znów kupić:\nLampa Żuraw",
            "Available again: Lampa Żuraw",
            "The product you are waiting for at shop.example can be bought again:\nLampa Żuraw",
        ),
        (
            AlertKind::Price,
            "Cena, na którą czekasz: Lampa Żuraw",
            "Produkt ze sklepu shop.example ma cenę, na którą czekasz:\nLampa Żuraw",
            "The price you are waiting for: Lampa Żuraw",
            "A product at shop.example has the price you are waiting for:\nLampa Żuraw",
        ),
    ] {
        let pl = written(kind, "pl");
        assert_eq!(
            (pl.subject.as_str(), pl.body),
            (pl_subject, format!("{pl_news}\n\n{PL_END}"))
        );
        for language in ["en", ""] {
            let en = written(kind, language);
            assert_eq!(
                (en.subject.as_str(), en.body),
                (en_subject, format!("{en_news}\n\n{EN_END}"))
            );
        }
    }
}

#[test]
fn a_foreign_title_adds_no_line_and_the_largest_mail_keeps_to_the_limits_of_mail() {
    let shop: Url = format!("https://shop.example/{}", "ż".repeat(160)).parse().unwrap();
    let long = "ż".repeat(5_000);
    for kind in [AlertKind::Stock, AlertKind::Price] {
        for language in ["pl", "en"] {
            let mut product = lamp();
            product.title = "X\r\nBcc: a@b.example\r\n.\r\n".into();
            let mail = alert_mail(kind, &shop, language, &product, "t0k");
            assert!(!mail.subject.chars().any(char::is_control), "{:?}", mail.subject);
            assert_eq!(mail.body.lines().count(), written(kind, language).body.lines().count());
            assert!(!mail.body.contains('\r'));

            (product.title, product.currency, product.price) = (long.clone(), long.clone(), i64::MIN);
            let mail = alert_mail(kind, &shop, language, &product, &"t".repeat(43));
            assert!(
                mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES,
                "{}",
                mail.subject.len()
            );
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES, "{}", mail.body.len());
        }
    }
}
