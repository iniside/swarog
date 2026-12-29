use serde_json::json;

use crate::{CartLine, CartQuote, FamilyView, QuoteLine};

#[test]
fn what_has_no_extras_is_on_the_wire_as_before_them() {
    let line = CartLine {
        product_id: "p1".into(),
        quantity: 2,
        extras: Vec::new(),
    };
    let wire = r#"{"product_id":"p1","quantity":2}"#;
    assert_eq!(serde_json::to_string(&line).unwrap(), wire);
    assert_eq!(serde_json::from_str::<CartLine>(wire).unwrap(), line);

    let quoted = r#"{"product_id":"p1","quantity":2,"list_price":5,"unit_price":5,"list_total":10,"total":10}"#;
    let read: QuoteLine = serde_json::from_str(quoted).unwrap();
    assert!(read.extras.is_empty() && read.refused_extras.is_empty());
    assert_eq!(serde_json::to_string(&read).unwrap(), quoted);

    let quote =
        r#"{"currency":"PLN","lines":[],"left_out":[],"list_total":10,"taken_off":0,"products_total":10,"total":10}"#;
    let read: CartQuote = serde_json::from_str(quote).unwrap();
    assert_eq!(read.extras_total, 0);
    assert_eq!(serde_json::to_string(&read).unwrap(), quote);

    let family = r#"{"id":"f1","source":"own","name":"Knife","variants":[]}"#;
    let read: FamilyView = serde_json::from_str(family).unwrap();
    assert!(read.extras.is_empty());
    assert_eq!(serde_json::to_string(&read).unwrap(), family);
}

#[test]
fn an_asked_extra_keeps_its_text_on_the_wire_and_out_of_debug() {
    let wire = json!({
        "product_id": "p1", "quantity": 1, "extras": [{"key": "engraving", "text": "For Ala"}, {"key": "wrap"}],
    });
    let line: CartLine = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&line).unwrap(), wire);
    let shown = format!("{line:?}");
    assert!(shown.contains("engraving") && !shown.contains("Ala"), "{shown}");
}
