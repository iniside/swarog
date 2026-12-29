use storeapi::{
    AxisValue, FamilyVariant, FamilyView, LocalText, Offer, PriceSource, Product, ProductCheck, ProductKind,
    ProductTexts, ProductView, StockView,
};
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
    alert_mail(kind, &shop, language, &lamp(), None, "t0k")
}

fn words(pl: Option<&str>, en: Option<&str>) -> LocalText {
    LocalText {
        pl: pl.map(str::to_owned),
        en: en.map(str::to_owned),
    }
}

/// The family `id` that names `names` and holds the lamp with `axes`.
fn family(id: &str, names: LocalText, axes: &[(&str, LocalText)]) -> FamilyView {
    let product = Product {
        id: "p-1".into(),
        source: "own".into(),
        external_ref: "r-1".into(),
        kind: ProductKind::Physical,
        title: "Lampa Żuraw".into(),
        description: String::new(),
    };
    let offer = Offer {
        price: 27_350,
        price_source: PriceSource::Fiat,
        currency: "PLN".into(),
        available_from: None,
        available_until: None,
        active: true,
    };
    let axes = axes.iter().map(|(value, value_label)| AxisValue {
        axis: (*value).into(),
        value: (*value).into(),
        axis_label: LocalText::default(),
        value_label: value_label.clone(),
    });
    let variant = FamilyVariant {
        product: ProductView {
            product,
            offer,
            stock: StockView { available: 3 },
            reduction: None,
        },
        axes: axes.collect(),
        texts: ProductTexts::default(),
        vat_rate_bp: None,
        media: Vec::new(),
    };
    FamilyView {
        id: id.into(),
        source: "own".into(),
        name: "Lampa".into(),
        names,
        tagline: LocalText::default(),
        description: LocalText::default(),
        care: LocalText::default(),
        badge: LocalText::default(),
        tags: Vec::new(),
        specs: Vec::new(),
        category: None,
        variants: vec![variant],
        sets: Vec::new(),
        extras: Vec::new(),
    }
}

/// What the subject and the body call the lamp.
fn named(language: &str, family: &FamilyView) -> String {
    let shop: Url = "https://shop.example/".parse().unwrap();
    let mail = alert_mail(AlertKind::Stock, &shop, language, &lamp(), Some(family), "t0k");
    let name = mail.subject.split_once(": ").unwrap().1.to_owned();
    assert_eq!(mail.body.lines().nth(1), Some(name.as_str()));
    name
}

#[test]
fn a_product_is_named_as_its_page_names_it_in_the_readers_language() {
    let both = family("p-1", words(Some("Lampa żurawiowa"), Some("Crane lamp")), &[]);
    assert_eq!(named("en", &both), "Crane lamp");
    assert_eq!(named("", &both), "Crane lamp");
    assert_eq!(named("pl", &both), "Lampa żurawiowa");

    let polish_only = family("p-1", words(Some("Lampa żurawiowa"), None), &[]);
    assert_eq!(named("en", &polish_only), "Lampa Żuraw");
    let english_only = family("p-1", words(None, Some("Crane lamp")), &[]);
    assert_eq!(named("pl", &english_only), "Lampa Żuraw");
}

#[test]
fn a_variant_of_a_family_is_told_apart() {
    let names = words(Some("Żuraw"), Some("Crane"));
    let axes = [("oak", words(Some("dąb"), Some("oak"))), ("75", LocalText::default())];
    let grouped = family("f-1", names.clone(), &axes);
    assert_eq!(named("en", &grouped), "Crane (oak, 75)");
    assert_eq!(named("pl", &grouped), "Żuraw (dąb, 75)");

    let one_language = family("f-1", names.clone(), &[("oak", words(Some("dąb"), None))]);
    assert_eq!(named("en", &one_language), "Crane (dąb)");

    let no_axes = family("f-1", names.clone(), &[]);
    assert_eq!(named("en", &no_axes), "Crane (Lampa Żuraw)");

    let unnamed = family("f-1", LocalText::default(), &axes);
    assert_eq!(named("en", &unnamed), "Lampa Żuraw");

    let mut gone = family("f-1", names, &axes);
    gone.variants.clear();
    assert_eq!(named("en", &gone), "Lampa Żuraw");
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
            let mail = alert_mail(kind, &shop, language, &product, None, "t0k");
            assert!(!mail.subject.chars().any(char::is_control), "{:?}", mail.subject);
            assert_eq!(mail.body.lines().count(), written(kind, language).body.lines().count());
            assert!(!mail.body.contains('\r'));

            (product.title, product.currency, product.price) = (long.clone(), long.clone(), i64::MIN);
            let mail = alert_mail(kind, &shop, language, &product, None, &"t".repeat(43));
            assert!(
                mail.subject.len() <= mailevents::MAX_SUBJECT_BYTES,
                "{}",
                mail.subject.len()
            );
            assert!(mail.body.len() <= mailevents::MAX_BODY_BYTES, "{}", mail.body.len());
        }
    }
}
