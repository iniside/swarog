use serde_json::{json, Value};
use storeapi::{LocalText, MAX_LOCAL_TITLE_BYTES, MAX_TITLE_BYTES};

use super::shop::{kept, pl, sent, service, shirts, unique, words, Fault, Shop};
use super::sync::SYNC_SERIAL;
use super::*;
use crate::odoo::double::OdooDouble;

const ENGLISH: &[(&str, &str)] = &[
    ("Koszulka", "Shirt"),
    ("Miękka", "Soft"),
    ("Kolor", "Colour"),
    ("Czerwony", "Red"),
    ("Niebieski", "Blue"),
];

/// A family in two colours, and a product named the same in both languages.
fn coloured(languages: &[&'static str], english: &[(&str, &str)]) -> Shop {
    let mut shop = Shop::new()
        .attribute(1, "Kolor", "always")
        .value(101, 1, 11, "Czerwony")
        .value(102, 1, 11, "Niebieski")
        .variant(1, 10, "Koszulka", &[], &[101])
        .variant(2, 10, "Koszulka", &[], &[102])
        .variant(3, 20, "KOVAN", &[], &[])
        .speaking(languages, english);
    shop.at(1).description = "Miękka".into();
    shop.at(3).description = "KOVAN 1".into();
    shop
}

#[tokio::test]
async fn polish_fills_the_plain_texts_and_equal_texts_are_sent_once_as_english() {
    let (decls, _) = sent(&coloured(&["en_US", "pl_PL"], ENGLISH).read().await);
    let d = &decls["P1"];
    assert_eq!(
        (d.title.as_str(), d.description.as_str()),
        ("Koszulka, Czerwony", "Miękka")
    );
    assert_eq!(d.group.as_ref().unwrap().name, "Koszulka");
    assert_eq!(d.texts.title, words(Some("Koszulka, Czerwony"), Some("Shirt, Red")));
    assert_eq!(d.texts.description, words(Some("Miękka"), Some("Soft")));
    assert_eq!(d.axes[0].axis_label, words(Some("Kolor"), Some("Colour")));
    assert_eq!(d.axes[0].value_label, words(Some("Czerwony"), Some("Red")));
    let same = &decls["P3"];
    assert_eq!((same.title.as_str(), same.description.as_str()), ("KOVAN", "KOVAN 1"));
    assert_eq!(same.texts.title, words(None, Some("KOVAN")));
    assert_eq!(same.texts.description, words(None, Some("KOVAN 1")));
}

#[tokio::test]
async fn a_title_with_one_part_translated_is_whole_in_both_languages() {
    // Odoo answers the untranslated name with the same text in both languages.
    let (decls, _) = sent(&coloured(&["en_US", "pl_PL"], &[("Czerwony", "Red")]).read().await);
    assert_eq!(
        decls["P1"].texts.title,
        words(Some("Koszulka, Czerwony"), Some("Koszulka, Red"))
    );
    assert_eq!(decls["P2"].texts.title, words(None, Some("Koszulka, Niebieski")));
}

#[tokio::test]
async fn a_language_that_is_not_installed_is_neither_asked_for_nor_sent() {
    let cases: [(&[&'static str], Option<&str>, &str, LocalText); 5] = [
        (
            &["de_DE", "pl_PL"],
            Some("pl_PL"),
            "Koszulka, Czerwony",
            pl("Koszulka, Czerwony"),
        ),
        (
            &["en_US", "en_GB"],
            Some("en_US"),
            "Shirt, Red",
            words(None, Some("Shirt, Red")),
        ),
        (
            &["en_AU", "en_GB"],
            Some("en_GB"),
            "Shirt, Red",
            words(None, Some("Shirt, Red")),
        ),
        (
            &["en_IN", "en_AU"],
            Some("en_AU"),
            "Shirt, Red",
            words(None, Some("Shirt, Red")),
        ),
        (&["de_DE"], None, "Koszulka, Czerwony", LocalText::default()),
    ];
    for (languages, asked, title, local) in cases {
        let shop = coloured(languages, ENGLISH);
        let odoo = OdooDouble::start().await;
        shop.reply_list(&odoo);
        shop.reply_details(&odoo, None);
        let adapter = odoo.odoo();
        let mut products = adapter.list_products().await.unwrap();
        let details = adapter.product_details(&products).await.unwrap();
        for p in &mut products {
            p.details = details[&p.id].clone();
        }
        let langs: Vec<Value> = odoo
            .seen()
            .iter()
            .filter(|r| r.body["fields"].as_array().unwrap().contains(&json!("create_variant")))
            .map(|r| r.body["context"]["lang"].clone())
            .collect();
        assert_eq!(langs, [json!(asked)], "{languages:?}");
        let (decls, _) = sent(&products);
        let d = &decls["P1"];
        assert_eq!((d.title.as_str(), &d.texts.title), (title, &local), "{languages:?}");
        assert!(
            !d.axes[0].value_label.is_empty(),
            "{languages:?}: a value always has a label"
        );
    }
}

#[tokio::test]
async fn a_long_name_is_shortened_in_each_language_and_the_values_stay() {
    let long = "ż".repeat(MAX_TITLE_BYTES);
    let mut shop = coloured(&["en_US", "pl_PL"], ENGLISH);
    shop.english.insert(long.clone(), "x".repeat(MAX_TITLE_BYTES + 1));
    shop.at(1).name = long.clone();
    shop.at(2).name = long;
    let (decls, notes) = sent(&shop.read().await);
    let d = &decls["P1"];
    let (local_pl, local_en) = (d.texts.title.pl.as_ref().unwrap(), d.texts.title.en.as_ref().unwrap());
    assert!(d.title.ends_with("ż, Czerwony") && local_pl.ends_with("ż, Czerwony"));
    assert!(local_en.ends_with("x, Red") && local_en.len() == MAX_LOCAL_TITLE_BYTES);
    for says in ["title shortened", "title (pl) shortened", "title (en) shortened"] {
        assert!(notes["P1"].contains(says), "{}", notes["P1"]);
    }
}

#[tokio::test]
async fn a_blank_name_costs_only_its_own_template_or_category() {
    let mut shop = shirts()
        .attribute(3, " ", "always")
        .value(301, 3, 31, "Red")
        .value(302, 3, 31, "Blue")
        .value(104, 1, 41, "S")
        .value(105, 1, 41, "")
        .value(202, 2, 42, "\u{1}")
        .variant(4, 30, "Cap", &[], &[301])
        .variant(5, 30, "Cap", &[], &[302])
        .variant(6, 40, "Coat", &[], &[104])
        .variant(7, 40, "Coat", &[], &[105])
        .variant(8, 50, "Belt", &[202], &[103])
        .category(7, "Tops")
        .category(8, "  ");
    shop.at(1).category = Some(7);
    shop.at(8).category = Some(8);
    let (decls, notes) = sent(&shop.read().await);
    for (code, title, says) in [
        ("P4", "Cap, Red", "attribute 3 has no name"),
        ("P5", "Cap, Blue", "attribute 3 has no name"),
        ("P6", "Coat, S", "a value of attribute Size has no name"),
        ("P7", "Coat", "a value of attribute Size has no name"),
    ] {
        assert_eq!(
            (decls[code].title.as_str(), &decls[code].group),
            (title, &None),
            "{code}"
        );
        assert!(notes[code].contains(says), "{code}: {}", notes[code]);
    }
    assert!(decls["P1"].group.is_some() && decls["P2"].group.is_some());
    assert_eq!(decls["P1"].category.as_ref().unwrap().name, pl("Tops"));
    assert!(
        decls["P8"].group.is_some(),
        "a nameless value that is no axis costs nothing"
    );
    assert_eq!(decls["P8"].category, None);
    assert!(notes["P8"].contains("category 8 has no name"), "{}", notes["P8"]);
    assert_eq!(notes.len(), 5, "{notes:?}");
}

#[tokio::test]
async fn a_rate_is_sent_only_for_one_active_percentage_included_in_the_price() {
    const ADDS: &str = "Odoo adds it on top";
    let mut shop = Shop::new()
        .tax(1, "percent", json!(23.0), true)
        .tax(2, "percent", json!(0.0), true)
        .tax(3, "percent", json!(8.25), true)
        .tax(4, "percent", json!(8.125), true)
        .tax(5, "percent", json!(23.0), false)
        .tax(6, "fixed", json!(2.0), true)
        .tax(7, "group", json!(0.0), false)
        .tax(8, "division", json!(19.0), true)
        .tax(9, "percent", json!(0.0), false)
        .tax(10, "percent", json!(false), true)
        .tax(11, "percent", json!(-5.0), true)
        .tax(12, "percent", json!(0.07), true)
        .tax(13, "percent", json!(8.0), false)
        .tax(14, "percent", json!(100.01), true)
        .tax(15, "percent", json!(-5.0), false);
    // An archived tax is not one Odoo applies.
    shop.taxes[12].4 = false;
    let cases: [(&[i64], Option<u32>, &str); 17] = [
        (&[], None, ""),
        (&[1], Some(2_300), ""),
        (&[2], Some(0), ""),
        (&[3], Some(825), ""),
        (&[12], Some(7), ""),
        (&[4], None, "whole number of basis points"),
        (&[10], None, "whole number of basis points"),
        (&[11], None, "whole number of basis points"),
        (&[14], None, "over 10000 basis points"),
        (&[5], None, ADDS),
        (&[15], None, "Odoo takes it off"),
        (&[6], None, ""),
        (&[7], None, "is a group"),
        (&[8], None, ""),
        (&[9], None, ""),
        (&[1, 5], None, ADDS),
        (&[1, 13], Some(2_300), ""),
    ];
    for (n, (taxes, ..)) in cases.iter().enumerate() {
        let n = n as i64;
        shop = shop.variant(100 + n, 200 + n, "Mug", &[], &[]);
        shop.at(100 + n).taxes = taxes.to_vec();
    }
    let (decls, notes) = sent(&shop.read().await);
    for (n, (taxes, rate, says)) in cases.into_iter().enumerate() {
        let code = format!("P{}", 100 + n);
        let d = &decls[&code];
        assert_eq!((d.vat_rate_bp, d.offer.active), (rate, true), "{taxes:?}");
        match notes.get(&code) {
            None => assert_eq!(says, "", "{taxes:?}"),
            Some(note) => assert!(!says.is_empty() && note.contains(says), "{taxes:?}: {note}"),
        }
    }
}

#[tokio::test]
async fn details_kept_before_languages_were_read_still_apply() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let shop = shirts().tagged(&unique());
    let before = k.synced().await;
    let old = r#"{"group":{"reference":"10","name":"Shirt"},"axes":[{"axis":"1","value":"1101","axis_label":{"pl":"Size"},"value_label":{"pl":"M"}}],"title_values":["M"],"category":null,"vat_rate_bp":null,"texts":{},"notes":["old"]}"#;
    sqlx::query(
        "INSERT INTO erp.product_details (source, erp_id, details) VALUES ($1, '1', $2::json) \
         ON CONFLICT (source, erp_id) DO UPDATE SET details = EXCLUDED.details",
    )
    .bind(projection::SOURCE)
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    let odoo = OdooDouble::start().await;
    shop.reply_list(&odoo);
    shop.reply_details(&odoo, Some((0, Fault::Down)));
    odoo.reply("stock.picking", "search_read", 200, json!([]));
    k.make_sync_due().await;
    let pass = service(&k, Arc::new(odoo.odoo())).run_sync().await;
    k.restore_synced(before).await;
    assert!(pass.unwrap_err().msg.contains("res.lang"));
    let first = k.sent(&shop.variants[0].code);
    assert_eq!((first.title.as_str(), first.offer.price), ("Shirt, M", 1_000));
    assert_eq!(first.group.unwrap().reference, "10");
    assert_eq!(first.axes[0].value_label, pl("M"));
    assert_eq!(kept(&pool, "1").await.unwrap().notes, ["old"]);
}
