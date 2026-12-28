use serde_json::json;

use super::*;
use crate::CardVariant;

fn pl(text: &str) -> LocalText {
    LocalText {
        pl: Some(text.into()),
        en: None,
    }
}

#[test]
fn the_code_and_the_words_of_a_card_variant_are_additive_on_the_wire() {
    let old = json!({
        "product_id": "p1", "axes": [{"axis": "size", "value": "s"}], "price": 100, "currency": "PLN", "available": 3,
    });
    let mut variant: CardVariant = serde_json::from_value(old.clone()).unwrap();
    assert_eq!((&variant.code, &variant.title), (&None, &None));
    assert_eq!(serde_json::to_value(&variant).unwrap(), old);

    variant.code = Some("SKU-1".into());
    variant.title = Some("Mug".into());
    variant.titles = pl("Kubek");
    variant.axes[0].axis_label = pl("Rozmiar");
    variant.axes[0].value_label = pl("Mały");
    let new = json!({
        "product_id": "p1", "code": "SKU-1", "title": "Mug", "titles": {"pl": "Kubek"},
        "axes": [{"axis": "size", "value": "s", "axis_label": {"pl": "Rozmiar"}, "value_label": {"pl": "Mały"}}],
        "price": 100, "currency": "PLN", "available": 3,
    });
    assert_eq!(serde_json::to_value(&variant).unwrap(), new);
    assert_eq!(serde_json::from_value::<CardVariant>(new).unwrap(), variant);
}

#[test]
fn a_product_found_by_code_leaves_out_what_is_not_known() {
    let wire = json!({
        "products": [{
            "product_id": "p1", "source": "erp", "code": "SKU-1", "family_id": "p1", "name": "Mug", "title": "Mug",
            "price": 100, "currency": "PLN", "available": 0,
        }],
    });
    let found: CodeMatch = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((found.more, found.products[0].vat_rate_bp), (false, None));
    assert_eq!(serde_json::to_value(&found).unwrap(), wire);
    assert_eq!(
        serde_json::to_value(CodeMatch::default()).unwrap(),
        json!({"products": []})
    );
}
