use serde_json::json;

use super::*;

#[test]
fn a_price_list_and_the_answers_on_the_wire() {
    let list = PriceListDecl {
        reference: "7".into(),
        name: "Restaurants".into(),
        currency: "PLN".into(),
        rows: vec![PriceRowDecl {
            external_ref: "pan-28".into(),
            least_quantity: 10,
            price: 11_070,
        }],
    };
    let wire = json!({
        "reference": "7", "name": "Restaurants", "currency": "PLN",
        "rows": [{"external_ref": "pan-28", "least_quantity": 10, "price": 11_070}],
    });
    assert_eq!(serde_json::to_value(&list).unwrap(), wire);
    assert_eq!(serde_json::from_value::<PriceListDecl>(wire).unwrap(), list);
    for (answer, wire) in [
        (PriceRunAnswer::Accepted, "accepted"),
        (PriceRunAnswer::Closed, "closed"),
    ] {
        assert_eq!(serde_json::to_value(answer).unwrap(), json!(wire));
    }
}
