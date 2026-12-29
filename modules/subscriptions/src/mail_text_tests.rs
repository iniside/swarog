use serde_json::{json, Value};

use super::*;

fn names(product: Option<&str>) -> Names {
    let courier = LocalText {
        pl: Some("Kurier".into()),
        en: Some("Courier".into()),
    };
    Names {
        product: product.map(str::to_owned),
        deliveries: vec![("courier".into(), courier)],
    }
}

/// What `subscriptions.write_out_mail` answers for the kind.
fn written(kind: &str, facts: Value) -> Written {
    let mut says = json!({"kind": kind, "quantity": 2, "rhythm_months": 3, "delivery_method": "courier",
        "next_day": null, "take_up_day": null, "charging_day": null});
    for (key, value) in facts.as_object().unwrap() {
        says[key] = value.clone();
    }
    serde_json::from_value(says).unwrap()
}

fn mail(language: &str, product: Option<&str>, written: &Written) -> Mail {
    let shop = "https://shop.example/kovan/".parse().unwrap();
    subscription_mail(&shop, language, &names(product), written)
}

/// Facts of every kind, with words its text has to have in Polish and in English.
fn kinds() -> Vec<(&'static str, Value, Vec<&'static str>, Vec<&'static str>)> {
    let page = "https://shop.example/kovan/#/account/subscriptions";
    vec![
        (
            "started",
            json!({"total": 3300, "currency": "PLN", "next_day": "2027-04-30"}),
            vec![
                "Subskrypcja rozpoczęta: Oil",
                "2 szt., co 3 miesiące",
                "30 kwietnia 2027",
                "przed opłatą za każdą następną dostawę",
                "spróbujemy ponownie",
                page,
            ],
            vec![
                "Subscription started: Oil",
                "quantity 2, every 3 months",
                "30 April 2027",
                "before the charge for every later delivery",
                "try again",
                page,
            ],
        ),
        (
            "coming",
            json!({"day": "2027-01-03", "total": 3300, "currency": "PLN"}),
            vec![
                "Nadchodzi dostawa: Oil",
                "3 stycznia 2027",
                "33,00",
                "Dostawa: Kurier",
                "pominąć",
                "wstrzymać",
                "zakończyć",
                page,
            ],
            vec![
                "Your next delivery: Oil",
                "3 January 2027",
                "33.00",
                "Delivery: Courier",
                "skip",
                "pause",
                "end",
                page,
            ],
        ),
        (
            "skipped",
            json!({"day": "2027-02-01", "next_day": "2027-03-01"}),
            vec!["Pomijamy jedną dostawę: Oil", "1 lutego 2027", "1 marca 2027", page],
            vec!["We skip one delivery: Oil", "1 February 2027", "1 March 2027", page],
        ),
        (
            "charge_failed",
            json!({"day": "2027-05-02", "total": 3300, "currency": "PLN", "outcome": "declined_no_funds", "next_day": "2027-05-05"}),
            vec![
                "Płatność się nie udała: Oil",
                "zabrakło środków",
                "Spróbujemy ponownie 5 maja 2027",
                page,
            ],
            vec![
                "The payment failed: Oil",
                "not enough money",
                "try again on 5 May 2027",
                page,
            ],
        ),
        (
            "customer_needed",
            json!({"day": "2027-06-02", "total": 3300, "currency": "PLN", "order_id": "order-7"}),
            vec![
                "Opłać dostawę: Oil",
                "2 czerwca 2027",
                "33,00",
                "/kovan/#/orders/order-7",
            ],
            vec![
                "Pay for your delivery: Oil",
                "2 June 2027",
                "33.00",
                "/kovan/#/orders/order-7",
            ],
        ),
        (
            "cannot_deliver",
            json!({"day": "2027-07-02", "obstacle": NO_ADDRESS}),
            vec![
                "Nie możemy przygotować dostawy: Oil",
                "2 lipca 2027",
                "Wybierz inny adres",
                page,
            ],
            vec![
                "We cannot prepare your delivery: Oil",
                "2 July 2027",
                "Choose another address",
                page,
            ],
        ),
        (
            "card_unusable",
            json!({"next_day": "2027-07-03"}),
            vec!["Wybierz inną kartę: Oil", "3 lipca 2027", "nic nie pobierzemy", page],
            vec!["Choose another card: Oil", "3 July 2027", "charge nothing", page],
        ),
        (
            "not_delivered",
            json!({"day": "2027-07-04", "obstacle": OUT_OF_STOCK, "next_day": "2027-08-04"}),
            vec![
                "Pominęliśmy dostawę: Oil",
                "4 lipca 2027",
                "brakuje teraz w magazynie",
                "4 sierpnia 2027",
                page,
            ],
            vec![
                "We skipped a delivery: Oil",
                "4 July 2027",
                "out of stock",
                "4 August 2027",
                page,
            ],
        ),
        (
            "paused",
            json!({"day": "2027-08-02", "reason": "charge_failed", "charging_day": "2027-08-02"}),
            vec![
                "Subskrypcja wstrzymana: Oil",
                "Trzy razy",
                "2 sierpnia 2027",
                "już w toku",
                page,
            ],
            vec![
                "Subscription paused: Oil",
                "three times",
                "2 August 2027",
                "already on its way",
                page,
            ],
        ),
        (
            "ended",
            json!({"reason": "customer", "take_up_day": "2027-09-02"}),
            vec!["Subskrypcja zakończona: Oil", "do 2 września 2027", page],
            vec!["Subscription ended: Oil", "until 2 September 2027", page],
        ),
    ]
}

#[test]
fn every_kind_has_its_words_in_both_languages_and_keeps_to_the_limits() {
    let kinds = kinds();
    assert_eq!(kinds.iter().map(|k| k.0).collect::<Vec<_>>(), KINDS);
    for (kind, facts, polish, english) in kinds {
        let says = written(kind, facts);
        for (language, words) in [("pl", polish), ("en", english)] {
            let one = mail(language, Some("Oil"), &says);
            let whole = format!("{}\n{}", one.subject, one.body);
            for word in words {
                assert!(whole.contains(word), "{kind} {language}: no {word:?} in\n{whole}");
            }
            assert!(
                !whole.contains("  ") && !whole.contains("\n\n\n"),
                "{kind} {language}:\n{whole}"
            );
            assert!(
                one.body.ends_with('\n') && one.body.contains("shop.example"),
                "{kind} {language}"
            );

            let hostile = format!("Zły\r\nBcc: x@y.example {}", "ż".repeat(5_000));
            let long = mail(language, Some(&hostile), &says);
            assert!(
                long.subject.len() <= mailevents::MAX_SUBJECT_BYTES,
                "{kind} {language}: {}",
                long.subject.len()
            );
            assert!(long.body.len() <= mailevents::MAX_BODY_BYTES, "{kind} {language}");
            assert!(
                !long.subject.contains(['\r', '\n']) && !long.body.contains('\r'),
                "{kind} {language}"
            );
            assert!(
                !mail(language, None, &says).subject.ends_with(": "),
                "{kind} {language}"
            );
        }
    }
}

#[test]
fn every_reason_and_every_rhythm_has_words_of_its_own() {
    let texts = |kind: &str, key: &str, values: &[&str]| {
        for language in ["pl", "en"] {
            let facts = |value: &str| {
                let mut facts = json!({"day": "2027-01-03", "total": 1, "currency": "PLN", "next_day": "2027-01-06"});
                facts[key] = value.into();
                facts
            };
            let mut all: Vec<String> = values
                .iter()
                .map(|v| mail(language, None, &written(kind, facts(v))).body)
                .collect();
            all.sort();
            all.dedup();
            assert_eq!(all.len(), values.len(), "{kind} {language}");
        }
    };
    let outcomes = [
        "declined_no_funds",
        "declined_expired",
        "declined_refused",
        "unpaid_by_hand",
    ];
    texts("charge_failed", "outcome", &outcomes);
    let obstacles = [
        NO_ADDRESS,
        METHOD_UNUSABLE,
        NO_DELIVERY,
        TOTAL_TOO_SMALL,
        OUT_OF_STOCK,
        NOT_OFFERED,
        NOT_CHARGEABLE,
        EMAIL_NOT_VERIFIED,
        "a_later_one",
    ];
    for kind in ["cannot_deliver", "not_delivered"] {
        texts(kind, "obstacle", &obstacles);
    }
    texts("paused", "reason", &["customer", "charge_failed", "not_delivered"]);
    let polish = [1, 2, 4, 5, 12].map(|months| rhythm(months, true));
    assert_eq!(
        polish,
        [
            "co miesiąc",
            "co 2 miesiące",
            "co 4 miesiące",
            "co 5 miesięcy",
            "co 12 miesięcy"
        ]
    );
    assert_eq!(
        [1, 2].map(|months| rhythm(months, false)),
        ["every month", "every 2 months"]
    );
}
