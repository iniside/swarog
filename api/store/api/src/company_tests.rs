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
            limit: None,
        }),
        approval: None,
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

    let over = CompanyObstacle {
        reason: COMPANY_OVER_LIMIT.into(),
        lines: Vec::new(),
        delivery: false,
        limit: Some(CompanyOrderLimit {
            amount: 50_000,
            currency: "PLN".into(),
        }),
    };
    let wire = json!({
        "reason": "company_over_limit", "lines": [], "delivery": false, "limit": {"amount": 50_000, "currency": "PLN"},
    });
    assert_eq!(serde_json::to_value(&over).unwrap(), wire);
    assert_eq!(serde_json::from_value::<CompanyObstacle>(wire).unwrap(), over);

    let fits = json!({});
    assert_eq!(serde_json::to_value(ApprovalFit::default()).unwrap(), fits);
    assert_eq!(
        serde_json::from_value::<ApprovalFit>(fits).unwrap(),
        ApprovalFit::default()
    );

    let price = PriceBreak {
        least_quantity: 1,
        price: 984,
        net_price: None,
    };
    let wire = json!({"least_quantity": 1, "price": 984});
    assert_eq!(serde_json::to_value(&price).unwrap(), wire);
    assert_eq!(serde_json::from_value::<PriceBreak>(wire).unwrap(), price);
}

#[test]
fn an_order_of_an_older_store_has_no_company_and_one_with_it_names_it() {
    let mut wire = json!({
        "id": "o1", "user_id": "u1", "source": "erp", "state": "paid", "currency": "PLN", "total": 1_230,
        "lines": [{"index": 0, "product_id": "p", "kind": "physical", "external_ref": "r", "title": "Pan",
                   "quantity": 1, "unit_price": 1_230}],
        "delivery": {"key": "courier", "names": {}, "price": 0},
        "attention": [], "created_at": "2026-12-20T00:00:00Z",
    });
    let mut order: crate::Order = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(order.company, None);
    assert_eq!(serde_json::to_value(&order).unwrap(), wire);

    order.company = Some(OrderCompany {
        id: "c1".into(),
        name: "Bistro".into(),
        tax_number: "5260250274".into(),
        address: OrderCompanyAddress {
            line1: "Prosta 1".into(),
            city: "Warszawa".into(),
            ..OrderCompanyAddress::default()
        },
    });
    order.lines[0].net_price = Some(1_000);
    order.lines[0].net_total = Some(1_000);
    order.delivery.as_mut().unwrap().net_price = Some(0);
    wire["company"] = json!({
        "id": "c1", "name": "Bistro", "tax_number": "5260250274",
        "address": {"line1": "Prosta 1", "line2": "", "postal_code": "", "city": "Warszawa", "country": ""},
    });
    wire["lines"][0]["net_price"] = json!(1_000);
    wire["lines"][0]["net_total"] = json!(1_000);
    wire["delivery"]["net_price"] = json!(0);
    assert_eq!(serde_json::to_value(&order).unwrap(), wire);
    assert_eq!(serde_json::from_value::<crate::Order>(wire).unwrap(), order);
}

#[test]
fn a_checkout_names_a_company_only_when_it_is_for_one() {
    let mut wire = json!({"lines": [], "idempotency_key": "k", "shown_total": 900});
    let private: crate::storefront_rpc::StartCheckoutRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(private.company_id, None);
    wire["company_id"] = json!("c1");
    let company: crate::storefront_rpc::StartCheckoutRequest = serde_json::from_value(wire).unwrap();
    assert_eq!(company.company_id.as_deref(), Some("c1"));
}
