use serde_json::json;

use super::*;

#[test]
fn what_is_not_known_is_absent_on_the_wire() {
    let line = CompanyQuoteLine {
        product_id: "p".into(),
        quantity: 2,
        public_price: 1_230,
        unit_price: 984,
        total: 1_968,
        net_price: None,
        net_total: None,
    };
    let quote = CompanyQuote {
        currency: "PLN".into(),
        lines: vec![line],
        left_out: vec![1],
        products_total: 1_968,
        delivery: None,
        delivery_net: None,
        total: 1_968,
        refusal: None,
        obstacle: Some(CompanyObstacle {
            reason: COMPANY_VAT_UNKNOWN.into(),
            lines: vec![0],
            delivery: false,
        }),
        vat: None,
    };
    let wire = json!({
        "currency": "PLN",
        "lines": [{"product_id": "p", "quantity": 2, "public_price": 1_230, "unit_price": 984, "total": 1_968}],
        "left_out": [1], "products_total": 1_968, "total": 1_968,
        "obstacle": {"reason": "company_vat_unknown", "lines": [0], "delivery": false},
    });
    assert_eq!(serde_json::to_value(&quote).unwrap(), wire);
    assert_eq!(serde_json::from_value::<CompanyQuote>(wire).unwrap(), quote);

    let price = PriceBreak {
        least_quantity: 1,
        price: 984,
        net_price: None,
    };
    let wire = json!({"least_quantity": 1, "price": 984});
    assert_eq!(serde_json::to_value(&price).unwrap(), wire);
    assert_eq!(serde_json::from_value::<PriceBreak>(wire).unwrap(), price);
}
