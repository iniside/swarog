use serde_json::json;

use super::*;
use crate::{CartQuote, Order};

fn breakdown() -> VatBreakdown {
    VatBreakdown {
        net: 1_000,
        vat: 230,
        gross: 1_230,
        rates: vec![VatOfRate {
            rate_bp: 2_300,
            net: 1_000,
            vat: 230,
            gross: 1_230,
        }],
    }
}

#[test]
fn a_breakdown_is_additive_on_the_wire() {
    let wire = json!({
        "net": 1_000, "vat": 230, "gross": 1_230,
        "rates": [{"rate_bp": 2_300, "net": 1_000, "vat": 230, "gross": 1_230}],
    });
    let quoted = json!({
        "currency": "PLN", "lines": [], "left_out": [], "list_total": 1_230, "taken_off": 0,
        "products_total": 1_230, "total": 1_230,
    });
    let mut quote: CartQuote = serde_json::from_value(quoted.clone()).unwrap();
    assert_eq!(quote.vat, None);
    assert_eq!(serde_json::to_value(&quote).unwrap(), quoted);
    quote.vat = Some(breakdown());
    let told = serde_json::to_value(&quote).unwrap();
    assert_eq!(told["vat"], wire);
    assert_eq!(serde_json::from_value::<CartQuote>(told).unwrap(), quote);

    let ordered = json!({
        "id": "o1", "user_id": "u1", "source": "erp", "state": "paid", "currency": "PLN", "total": 1_230,
        "lines": [], "attention": [], "created_at": "2026-12-20T00:00:00Z",
    });
    let mut order: Order = serde_json::from_value(ordered.clone()).unwrap();
    assert_eq!(order.vat, None);
    assert_eq!(serde_json::to_value(&order).unwrap(), ordered);
    order.vat = Some(breakdown());
    let told = serde_json::to_value(&order).unwrap();
    assert_eq!(told["vat"], wire);
    assert_eq!(serde_json::from_value::<Order>(told).unwrap(), order);
}
