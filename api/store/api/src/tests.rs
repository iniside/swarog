use std::collections::{BTreeMap, BTreeSet};

use opsapi::{ArgSource, AuthReq, RetryMode};
use serde_json::json;

use crate::*;

fn wire_modes() -> BTreeMap<&'static str, RetryMode> {
    [
        storefront_rpc::wire_ops(),
        catalog_feed_rpc::wire_ops(),
        price_lists_rpc::wire_ops(),
        orders_rpc::wire_ops(),
        fulfillment_rpc::wire_ops(),
        partial_refunds_rpc::wire_ops(),
        order_problems_rpc::wire_ops(),
    ]
    .into_iter()
    .flatten()
    .map(|op| (op.method, op.retry_mode))
    .collect()
}

#[test]
fn method_names_are_distinct_across_the_seven_traits() {
    // These methods are asserted here and left out of the count below.
    const UNCOUNTED: [&str; 16] = [
        "store.listFamilies",
        "store.getFamily",
        "store.familyCards",
        "store.productsByCode",
        "store.listDeliveryMethods",
        "store.checkProducts",
        "store.quoteCart",
        "store.companyPrices",
        "store.quoteCompanyCart",
        "store.companyOrders",
        "store.companyOrder",
        "store.askCompanyApproval",
        "store.myCompanyApprovals",
        "store.myCompanyApproval",
        "store.listPaymentProviders",
        "store.cancelOrder",
    ];
    let wire_modes = || {
        let mut modes = wire_modes();
        for method in UNCOUNTED {
            assert!(modes.remove(method).is_some(), "{method}");
        }
        modes
    };
    let count: usize = [
        storefront_rpc::wire_ops().len() - UNCOUNTED.len(),
        catalog_feed_rpc::wire_ops().len(),
        price_lists_rpc::wire_ops().len(),
        orders_rpc::wire_ops().len(),
        fulfillment_rpc::wire_ops().len(),
        partial_refunds_rpc::wire_ops().len(),
        order_problems_rpc::wire_ops().len(),
    ]
    .iter()
    .sum();
    assert_eq!(wire_modes().len(), count);
    assert_eq!(count, 22);
}

#[test]
fn every_wire_only_method_is_retry_safe() {
    let modes = wire_modes();
    for method in [
        "store.upsertProducts",
        "store.setStock",
        "store.retire",
        "store.uploadMedia",
        "store.replaceMedia",
        "store.putPriceLists",
        "store.finishPriceRun",
        "store.orderOwner",
        "store.findOrder",
        "store.receivedProducts",
        "store.familyProductIds",
        "store.reportFulfilled",
        "store.askPartialRefund",
        "store.findPartialRefund",
        "store.findPartialRefundByKey",
        "store.chooseOnProblem",
    ] {
        assert_eq!(modes[method], RetryMode::OnceAfterReconnect, "{method}");
    }
    assert_eq!(modes["store.startCheckout"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.beginPayment"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.cancelOrder"], RetryMode::OnceAfterReconnect);
}

#[test]
fn wire_only_traits_have_no_routes() {
    assert!(catalog_feed_rpc::describe().ops.is_empty());
    assert!(price_lists_rpc::describe().ops.is_empty());
    assert!(orders_rpc::describe().ops.is_empty());
    assert!(fulfillment_rpc::describe().ops.is_empty());
    assert!(partial_refunds_rpc::describe().ops.is_empty());
    assert!(order_problems_rpc::describe().ops.is_empty());
}

#[test]
fn only_the_reads_before_an_order_are_public() {
    let ops: BTreeMap<String, (String, String, AuthReq)> = storefront_rpc::describe()
        .ops
        .into_iter()
        .map(|op| (op.method, (op.verb, op.path, op.auth)))
        .collect();
    let expected: BTreeMap<String, (String, String, AuthReq)> = [
        ("store.listProducts", "POST", "/store/products/list", AuthReq::None),
        ("store.getProduct", "GET", "/store/products/{id}", AuthReq::None),
        ("store.listFamilies", "POST", "/store/families/list", AuthReq::None),
        ("store.getFamily", "GET", "/store/families/{id}", AuthReq::None),
        ("store.familyCards", "POST", "/store/families/cards", AuthReq::None),
        ("store.productsByCode", "POST", "/store/products/by-code", AuthReq::None),
        (
            "store.listDeliveryMethods",
            "GET",
            "/store/delivery-methods",
            AuthReq::None,
        ),
        ("store.checkProducts", "POST", "/store/products/check", AuthReq::None),
        ("store.quoteCart", "POST", "/store/cart/quote", AuthReq::None),
        (
            "store.listPaymentProviders",
            "GET",
            "/store/payment-providers",
            AuthReq::None,
        ),
        ("store.companyPrices", "POST", "/store/company/prices", AuthReq::User),
        ("store.quoteCompanyCart", "POST", "/store/company/quote", AuthReq::User),
        ("store.startCheckout", "POST", "/store/checkout", AuthReq::User),
        ("store.beginPayment", "POST", "/store/orders/{id}/pay", AuthReq::User),
        ("store.myOrders", "POST", "/store/orders/list", AuthReq::User),
        ("store.getMyOrder", "GET", "/store/orders/{id}", AuthReq::User),
        (
            "store.companyOrders",
            "POST",
            "/store/companies/{company_id}/orders/list",
            AuthReq::User,
        ),
        (
            "store.companyOrder",
            "GET",
            "/store/companies/{company_id}/orders/{id}",
            AuthReq::User,
        ),
        (
            "store.askCompanyApproval",
            "POST",
            "/store/companies/{company_id}/my-approvals",
            AuthReq::User,
        ),
        (
            "store.myCompanyApprovals",
            "POST",
            "/store/companies/{company_id}/my-approvals/list",
            AuthReq::User,
        ),
        (
            "store.myCompanyApproval",
            "GET",
            "/store/companies/{company_id}/my-approvals/{id}",
            AuthReq::User,
        ),
        ("store.cancelOrder", "POST", "/store/orders/{id}/cancel", AuthReq::User),
    ]
    .into_iter()
    .map(|(m, v, p, a)| (m.to_string(), (v.to_string(), p.to_string(), a)))
    .collect();
    assert_eq!(ops, expected);
}

#[test]
fn begin_payment_takes_the_order_from_the_path() {
    let op = storefront_rpc::describe()
        .ops
        .into_iter()
        .find(|o| o.method == "store.beginPayment")
        .expect("beginPayment routed");
    let sources: BTreeMap<String, ArgSource> = op.args.into_iter().map(|a| (a.param, a.source)).collect();
    assert_eq!(sources["order_id"], ArgSource::Path { wildcard: "id".into() });
    assert!(!matches!(sources["provider"], ArgSource::Path { .. }));
}

#[test]
fn begin_payment_without_a_return_url_still_decodes() {
    let old: storefront_rpc::BeginPaymentRequest = serde_json::from_slice(br#"{"provider":"fake"}"#).unwrap();
    assert_eq!(old.provider, "fake");
    assert_eq!(old.return_url, None);
    let new: storefront_rpc::BeginPaymentRequest =
        serde_json::from_value(json!({"provider": "fake", "return_url": "http://shop.test/kovan/#/orders"})).unwrap();
    assert_eq!(new.return_url.as_deref(), Some("http://shop.test/kovan/#/orders"));
}

#[test]
fn a_checkout_without_a_delivery_method_or_a_shown_total_still_decodes() {
    let mut wire = json!({"lines": [{"product_id": "p1", "quantity": 2}], "idempotency_key": "k"});
    let old: storefront_rpc::StartCheckoutRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((old.lines.len(), old.idempotency_key.as_str()), (1, "k"));
    assert_eq!((old.delivery_method, old.shown_total), (None, None));
    wire["delivery_method"] = json!("courier");
    wire["shown_total"] = json!(11_898);
    let new: storefront_rpc::StartCheckoutRequest = serde_json::from_value(wire).unwrap();
    assert_eq!(
        (new.delivery_method.as_deref(), new.shown_total),
        (Some("courier"), Some(11_898))
    );
}

#[test]
fn a_checkout_code_is_optional_and_the_words_of_its_refusals_are_fixed() {
    let mut wire = json!({"lines": [], "idempotency_key": "k", "shown_total": 900});
    let old: storefront_rpc::StartCheckoutRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(old.code, None);
    wire["code"] = json!("Lato-2027");
    let new: storefront_rpc::StartCheckoutRequest = serde_json::from_value(wire).unwrap();
    assert_eq!(new.code.as_deref(), Some("Lato-2027"));
    assert_eq!(CHECKOUT_TOTAL_CHANGED, "total_changed");
    assert_eq!(CHECKOUT_SHOWN_TOTAL_MISSING, "shown_total_missing");
    assert_eq!(CHECKOUT_KEY_USED, "key_used");
}

#[test]
fn a_line_without_a_list_price_is_that_of_an_older_store_or_of_an_order_without_a_code() {
    let wire = json!({
        "index": 0, "product_id": "p1", "kind": "physical", "external_ref": "SKU-1", "title": "Mug",
        "quantity": 2, "unit_price": 4_999,
    });
    let line: OrderLine = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((line.list_price, &line.set, line.price_before_set), (None, &None, None));
    assert_eq!(serde_json::to_value(line).unwrap(), wire);
}

#[test]
fn a_quote_needs_neither_a_code_nor_a_method() {
    let mut wire = json!({"lines": [{"product_id": "p1", "quantity": 2}]});
    let bare: storefront_rpc::QuoteCartRequest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((bare.lines.len(), bare.code, bare.delivery_method), (1, None, None));
    wire["code"] = json!("Lato-2027");
    wire["delivery_method"] = json!("courier");
    let full: storefront_rpc::QuoteCartRequest = serde_json::from_value(wire).unwrap();
    assert_eq!(
        (full.code.as_deref(), full.delivery_method.as_deref()),
        (Some("Lato-2027"), Some("courier"))
    );
}

#[test]
fn the_words_for_a_code_that_does_not_apply_are_fixed() {
    let words = [
        (CODE_NOT_VALID, "code_not_valid"),
        (CODE_ALREADY_USED, "code_already_used"),
        (CODE_HELD_BY_UNPAID_ORDER, "code_held_by_unpaid_order"),
        (CODE_OTHER_CURRENCY, "code_other_currency"),
        (CODE_NO_PRODUCT, "code_no_product"),
        (CODE_SUM_TOO_SMALL, "code_sum_too_small"),
        (CODE_TAKES_NOTHING, "code_takes_nothing"),
        (CODE_TOTAL_TOO_SMALL, "code_total_too_small"),
        (CODE_SETS_CHEAPER, "code_sets_cheaper"),
    ];
    for (word, wire) in words {
        assert_eq!(word, wire);
    }
    let refusal = CodeRefusal {
        reason: CODE_NOT_VALID.into(),
        least: None,
    };
    assert_eq!(
        serde_json::to_value(&refusal).unwrap(),
        json!({"reason": "code_not_valid"})
    );
    round_trip(&refusal);
}

#[test]
fn a_quote_on_the_wire_leaves_out_what_was_not_asked() {
    let quote = CartQuote {
        currency: "PLN".into(),
        lines: Vec::new(),
        left_out: vec![1],
        list_total: 500,
        taken_off: 0,
        products_total: 500,
        delivery: None,
        total: 500,
        code: None,
        refusal: None,
        sets: Vec::new(),
        vat: None,
    };
    let wire = json!({
        "currency": "PLN", "lines": [], "left_out": [1], "list_total": 500, "taken_off": 0,
        "products_total": 500, "total": 500,
    });
    assert_eq!(serde_json::to_value(&quote).unwrap(), wire);
    round_trip(&quote);
}

#[test]
fn a_quoted_line_has_pieces_only_beside_a_set() {
    let plain = json!({
        "product_id": "p1", "quantity": 3, "list_price": 1_000, "unit_price": 1_000,
        "list_total": 3_000, "total": 3_000,
    });
    let mut line: QuoteLine = serde_json::from_value(plain.clone()).unwrap();
    assert!(line.pieces.is_empty());
    assert_eq!(serde_json::to_value(&line).unwrap(), plain);
    let pieces = |quantity, price, set: Option<&str>| QuotedPieces {
        quantity,
        list_price: 1_000,
        set_price: price,
        unit_price: price,
        set: set.map(Into::into),
    };
    line.pieces = vec![pieces(1, 900, Some("s1")), pieces(2, 1_000, None)];
    assert_eq!(
        serde_json::to_value(&line).unwrap()["pieces"],
        json!([
            {"quantity": 1, "list_price": 1_000, "set_price": 900, "unit_price": 900, "set": "s1"},
            {"quantity": 2, "list_price": 1_000, "set_price": 1_000, "unit_price": 1_000},
        ])
    );
    round_trip(&line);
}

#[test]
fn an_order_without_the_fields_added_later_still_decodes() {
    let old: Order = serde_json::from_value(json!({
        "id": "o1", "user_id": "u1", "source": "erp", "state": "pending", "currency": "PLN",
        "total": 100, "lines": [], "attention": [], "created_at": "2026-12-20T00:00:00Z",
    }))
    .unwrap();
    assert_eq!(
        (old.lines_total, old.delivery, old.number, old.payable_until),
        (None, None, None, None)
    );
}

#[test]
fn a_family_listing_without_a_question_still_decodes() {
    let old: storefront_rpc::ListFamiliesRequest = serde_json::from_value(json!({"cursor": "", "limit": 0})).unwrap();
    assert_eq!((old.filter, old.sort), (None, None));
    assert_eq!((old.query, old.facets), (None, None));
    let page = FamilyPage {
        items: Vec::new(),
        next_cursor: String::new(),
        facets: None,
        suggestion: None,
    };
    let plain = json!({"items": [], "next_cursor": ""});
    assert_eq!(
        serde_json::to_value(&page).unwrap(),
        plain,
        "nothing new is told unasked"
    );
    assert_eq!(serde_json::from_value::<FamilyPage>(plain).unwrap(), page);

    let asked = json!({
        "cursor": "",
        "limit": 0,
        "sort": "price_desc",
        "query": "dąb",
        "facets": true,
        "filter": {
            "categories": [{"source": "erp", "reference": "knives"}],
            "currency": "PLN",
            "price_max": 5000,
            "in_stock": true,
            "axes": [{"axis": "wood", "values": ["oak", "ash"]}],
            "stars_min": 4,
        },
    });
    let asked: storefront_rpc::ListFamiliesRequest = serde_json::from_value(asked).unwrap();
    assert_eq!(asked.sort, Some(FamilySort::PriceDesc));
    assert_eq!((asked.query.as_deref(), asked.facets), (Some("dąb"), Some(true)));
    let filter = FamilyFilter {
        categories: vec![CategoryKey {
            source: "erp".into(),
            reference: "knives".into(),
        }],
        currency: Some("PLN".into()),
        price_min: None,
        price_max: Some(5000),
        in_stock: true,
        axes: vec![AxisFilter {
            axis: "wood".into(),
            values: vec!["oak".into(), "ash".into()],
        }],
        stars_min: Some(4),
    };
    assert_eq!(asked.filter, Some(filter));
    let empty: FamilyFilter = serde_json::from_value(json!({})).unwrap();
    assert_eq!(empty, FamilyFilter::default());
}

#[test]
fn the_stars_of_a_listing_are_additive_on_the_wire() {
    for (sort, wire) in [
        (FamilySort::PriceAsc, "price_asc"),
        (FamilySort::PriceDesc, "price_desc"),
        (FamilySort::Rating, "rating"),
    ] {
        assert_eq!(serde_json::to_value(sort).unwrap(), json!(wire));
    }
    let unasked = serde_json::to_value(FamilyFilter::default()).unwrap();
    assert_eq!(unasked, json!({"in_stock": false}));

    let unrated = json!({"id": "f", "source": "erp", "name": "Knife", "variants": []});
    let mut card: FamilyCard = serde_json::from_value(unrated.clone()).unwrap();
    assert_eq!(card.rating, None);
    assert_eq!(serde_json::to_value(&card).unwrap(), unrated);
    card.rating = Some(FamilyRating {
        count: 2,
        average_hundredths: 450,
    });
    let rated = serde_json::to_value(&card).unwrap();
    assert_eq!(rated["rating"], json!({"count": 2, "average_hundredths": 450}));

    let without_sets = json!({"id": "f", "source": "erp", "name": "Knife", "variants": []});
    let mut view: FamilyView = serde_json::from_value(without_sets.clone()).unwrap();
    assert_eq!(serde_json::to_value(&view).unwrap(), without_sets);
    let set = json!({
        "id": "s", "name": {"pl": "Komplet", "en": "Set"}, "text": {"pl": "Taniej", "en": "Cheaper"},
        "percent": 10, "currency": "PLN",
        "parts": [{"products": [{
            "product_id": "p", "family_id": "p", "name": "Stone", "price": 1_000, "set_price": 900, "available": 1,
        }]}],
    });
    view.sets.push(serde_json::from_value(set.clone()).unwrap());
    assert_eq!(serde_json::to_value(&view).unwrap()["sets"], json!([set]));

    let older = json!({"total": 1, "categories": [], "axes": [], "prices": [], "in_stock": 1});
    let mut facets: FamilyFacets = serde_json::from_value(older.clone()).unwrap();
    assert_eq!(serde_json::to_value(&facets).unwrap(), older);
    facets.stars.push(StarsFacet { stars: 4, families: 1 });
    let counted = serde_json::to_value(&facets).unwrap();
    assert_eq!(counted["stars"], json!([{"stars": 4, "families": 1}]));
}

#[test]
fn delivery_costs_its_price_below_the_free_amount_and_nothing_from_it_on() {
    let mut method = DeliveryMethod {
        key: "courier".into(),
        names: both("Kurier", "Courier"),
        price: 1_900,
        currency: "PLN".into(),
        free_from: Some(20_000),
        estimated_days: 1,
        kind: None,
    };
    for (lines_total, price) in [(0, 1_900), (19_999, 1_900), (20_000, 0), (20_001, 0)] {
        assert_eq!(method.price_for(lines_total), price, "{lines_total}");
    }
    round_trip(&method);
    method.free_from = None;
    assert_eq!(method.price_for(i64::MAX), 1_900, "never free without an amount");
    let wire = json!({
        "key": "courier",
        "names": {"pl": "Kurier", "en": "Courier"},
        "price": 1_900,
        "currency": "PLN",
        "estimated_days": 1,
    });
    assert_eq!(serde_json::to_value(&method).unwrap(), wire);
    round_trip(&method);
}

#[test]
fn a_courier_has_no_kind_on_the_wire_and_an_unknown_kind_stays_the_word_it_is() {
    let of_method = json!({"key": "a", "names": {}, "price": 1, "currency": "PLN", "estimated_days": 1});
    let of_order = json!({"key": "a", "names": {}, "price": 1});
    let method: DeliveryMethod = serde_json::from_value(of_method.clone()).unwrap();
    let order: OrderDelivery = serde_json::from_value(of_order.clone()).unwrap();
    assert_eq!((&method.kind, &order.kind), (&None, &None));
    assert_eq!(serde_json::to_value(&method).unwrap(), of_method);
    assert_eq!(serde_json::to_value(&order).unwrap(), of_order);
    assert_eq!(DELIVERY_KIND_LOCKER, "locker");
    for word in [DELIVERY_KIND_LOCKER, "drone"] {
        let (mut of_method, mut of_order) = (of_method.clone(), of_order.clone());
        of_method["kind"] = json!(word);
        of_order["kind"] = json!(word);
        let method: DeliveryMethod = serde_json::from_value(of_method).unwrap();
        let order: OrderDelivery = serde_json::from_value(of_order).unwrap();
        assert_eq!(
            (method.kind.as_deref(), order.kind.as_deref()),
            (Some(word), Some(word))
        );
        round_trip(&method);
        round_trip(&order);
    }
}

#[test]
fn a_media_type_is_its_mime_type_on_the_wire() {
    for (media_type, mime, cap) in [
        (MediaType::Png, "image/png", MAX_IMAGE_BYTES),
        (MediaType::Jpeg, "image/jpeg", MAX_IMAGE_BYTES),
        (MediaType::Webp, "image/webp", MAX_IMAGE_BYTES),
        (MediaType::Glb, "model/gltf-binary", MAX_MODEL_BYTES),
    ] {
        assert_eq!(serde_json::to_value(media_type).unwrap(), json!(mime));
        assert_eq!(media_type.mime(), mime);
        assert_eq!(media_type.max_bytes(), cap);
    }
}

#[test]
fn a_media_list_and_its_outcome_on_the_wire() {
    round_trip(&MediaDecl {
        sha256: "a".repeat(MEDIA_SHA256_BYTES),
        alt: both("Nóż, render", "Knife, render"),
    });
    let bare: MediaDecl = serde_json::from_value(json!({"sha256": "a"})).unwrap();
    assert!(bare.alt.is_empty());
    for (outcome, wire) in [
        (MediaListOutcome::Replaced, json!("replaced")),
        (MediaListOutcome::Missing(vec!["a".into()]), json!({"missing": ["a"]})),
    ] {
        assert_eq!(serde_json::to_value(&outcome).unwrap(), wire);
        round_trip(&outcome);
    }
    let media = ProductMedia {
        path: "/store/media/a".into(),
        kind: MediaKind::Model,
        alt: LocalText::default(),
    };
    round_trip(&media);
    assert_eq!(
        serde_json::to_value(&media).unwrap(),
        json!({"path": "/store/media/a", "kind": "model"})
    );
}

#[test]
fn enums_on_the_wire() {
    assert_eq!(serde_json::to_value(ProductKind::Physical).unwrap(), json!("physical"));
    assert_eq!(serde_json::to_value(PriceSource::Fiat).unwrap(), json!("fiat"));
    let states: Vec<serde_json::Value> = [
        OrderState::Pending,
        OrderState::Paid,
        OrderState::Fulfilled,
        OrderState::Refunded,
        OrderState::Chargeback,
        OrderState::Cancelled,
    ]
    .into_iter()
    .map(|s| serde_json::to_value(s).unwrap())
    .collect();
    assert_eq!(
        states,
        [
            json!("pending"),
            json!("paid"),
            json!("fulfilled"),
            json!("refunded"),
            json!("chargeback"),
            json!("cancelled")
        ]
    );
    let reasons: Vec<serde_json::Value> = [
        AttentionReason::OutOfStock,
        AttentionReason::PaidAfterCancel,
        AttentionReason::RefundFailed,
        AttentionReason::PaymentMismatch,
    ]
    .into_iter()
    .map(|r| serde_json::to_value(r).unwrap())
    .collect();
    assert_eq!(
        reasons,
        [
            json!("out_of_stock"),
            json!("paid_after_cancel"),
            json!("refund_failed"),
            json!("payment_mismatch")
        ]
    );
    assert!(serde_json::from_value::<ProductKind>(json!("virtual")).is_err());
}

fn offer() -> Offer {
    Offer {
        price: 4_999,
        price_source: PriceSource::Fiat,
        currency: "PLN".into(),
        available_from: Some("2026-12-01T00:00:00Z".into()),
        available_until: None,
        active: true,
    }
}

fn round_trip<T>(value: &T)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let json = serde_json::to_value(value).expect("serializes");
    let back: T = serde_json::from_value(json).expect("parses");
    assert_eq!(&back, value);
}

#[test]
fn wire_types_round_trip() {
    let product = Product {
        id: "p1".into(),
        source: "erp".into(),
        external_ref: "SKU-1".into(),
        kind: ProductKind::Physical,
        title: "Mug".into(),
        description: "A mug".into(),
    };
    round_trip(&ProductView {
        product: product.clone(),
        offer: offer(),
        stock: StockView { available: 3 },
        reduction: Some(reduction()),
    });
    round_trip(&ReceivedProduct {
        product_id: "p1".into(),
        received: true,
    });
    round_trip(&CartLine {
        product_id: "p1".into(),
        quantity: 2,
    });
    round_trip(&Order {
        id: "o1".into(),
        user_id: "u1".into(),
        source: "erp".into(),
        state: OrderState::Paid,
        currency: "PLN".into(),
        total: 9_998,
        lines_total: Some(9_998),
        delivery: Some(OrderDelivery {
            key: "courier".into(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: 0,
            kind: None,
            net_price: Some(0),
        }),
        number: Some("7K3M9QXA".into()),
        lines: vec![OrderLine {
            index: 0,
            product_id: "p1".into(),
            kind: ProductKind::Physical,
            external_ref: "SKU-1".into(),
            title: "Mug".into(),
            quantity: 2,
            unit_price: 4_999,
            list_price: Some(5_554),
            set: Some("s1".into()),
            price_before_set: Some(6_171),
            net_price: Some(4_064),
            net_total: Some(8_128),
        }],
        attention: vec![
            Attention {
                reason: AttentionReason::OutOfStock,
                since: "2026-12-20T00:00:00Z".into(),
            },
            Attention {
                reason: AttentionReason::PaidAfterCancel,
                since: "2026-12-20T00:00:00Z".into(),
            },
        ],
        created_at: "2026-12-20T00:00:00Z".into(),
        payable_until: Some("2026-12-20T00:35:00Z".into()),
        paid_at: Some("2026-12-20T00:05:00Z".into()),
        paid_provider: Some("fake".into()),
        paid_method: Some(PAYMENT_METHOD_BLIK.into()),
        cancelled_at: Some("2026-12-20T00:04:00Z".into()),
        refund_requested_at: Some("2026-12-20T00:06:00Z".into()),
        refunded_at: Some("2026-12-20T00:07:00Z".into()),
        charged_back_at: Some("2026-12-20T00:08:00Z".into()),
        refunded_in_parts: Some(4_999),
        code: Some(OrderCode {
            code: "TENTH".into(),
            percent: 10,
            taken_off: 1_110,
        }),
        sets: vec![OrderSet {
            id: "s1".into(),
            name: both("Zestaw", "Set"),
            percent: 10,
            times: 1,
            taken_off: 1_234,
        }],
        stock_choice: Some(StockChoice {
            decision: StockDecision::Wait,
            chosen_at: "2026-12-20T00:09:00Z".into(),
            revision: 1,
        }),
        open_stock_choices: Some(vec![StockDecision::Refund]),
        mismatched_payments: vec![MismatchedPayment {
            amount: 9_000,
            currency: "EUR".into(),
            state: MismatchState::Asked,
        }],
        vat: None,
        company: Some(OrderCompany::default()),
    });
    round_trip(&CheckoutSession {
        order_id: "o1".into(),
        provider: "fake".into(),
        redirect_url: "http://localhost/store/pay/fake/o1".into(),
        expires_at: "2026-12-20T00:30:00Z".into(),
        method: Some(PAYMENT_METHOD_CARD.into()),
    });
    round_trip(&PaymentOption {
        provider: "fake".into(),
        methods: vec![PaymentMethod {
            method: PAYMENT_METHOD_BLIK.into(),
            currency: Some("PLN".into()),
            min_total: Some(200),
            max_total: Some(99_999_999),
        }],
    });
    round_trip(&ProductDecl {
        external_ref: "SKU-1".into(),
        kind: ProductKind::Physical,
        title: "Mug".into(),
        description: String::new(),
        offer: offer(),
        group: None,
        axes: Vec::new(),
        category: None,
        vat_rate_bp: None,
        texts: ProductTexts::default(),
    });
    round_trip(&full_decl());
    round_trip(&StockLevel {
        external_ref: "SKU-1".into(),
        level: 7,
        source_rev: 42,
    });
    round_trip(&ProductPage {
        items: vec![ProductView {
            product: product.clone(),
            offer: offer(),
            stock: StockView { available: 3 },
            reduction: None,
        }],
        next_cursor: "c1".into(),
    });
    round_trip(&OrderPage {
        items: Vec::new(),
        next_cursor: String::new(),
    });
}

fn reduction() -> PriceReduction {
    PriceReduction {
        lowest_price: 5_999,
        starts_at: "2026-12-20T00:00:00.000000Z".into(),
    }
}

#[test]
fn an_order_of_an_older_store_reads_without_the_later_fields() {
    let wire = json!({
        "id": "o1", "user_id": "u1", "source": "erp", "state": "refunded", "currency": "PLN", "total": 100,
        "lines": [], "attention": [], "created_at": "2026-12-20T00:00:00Z",
    });
    let order: Order = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(order.state, OrderState::Refunded);
    assert_eq!((&order.paid_at, &order.paid_provider), (&None, &None));
    assert_eq!(order.paid_method, None);
    assert_eq!((&order.cancelled_at, &order.refund_requested_at), (&None, &None));
    assert_eq!((&order.refunded_at, &order.charged_back_at), (&None, &None));
    assert_eq!((&order.code, order.sets.len()), (&None, 0));
    assert_eq!((&order.stock_choice, order.mismatched_payments.len()), (&None, 0));
    assert_eq!(order.open_stock_choices, None);
    assert_eq!(
        serde_json::to_value(order).unwrap(),
        wire,
        "an absent field is not sent"
    );
}

#[test]
fn a_payment_without_a_choice_of_methods_is_told_as_an_older_store_tells_it() {
    let wire = json!({"provider": "fake"});
    let option: PaymentOption = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(option.methods, []);
    assert_eq!(serde_json::to_value(option).unwrap(), wire);
    let wire = json!({"order_id": "o1", "provider": "fake", "redirect_url": "u", "expires_at": "e"});
    let session: CheckoutSession = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(session.method, None);
    assert_eq!(serde_json::to_value(session).unwrap(), wire);
}

#[test]
fn no_open_choice_is_told_apart_from_a_store_that_does_not_say() {
    let wire = json!({
        "id": "o1", "user_id": "u1", "source": "erp", "state": "paid", "currency": "PLN", "total": 100,
        "lines": [], "attention": [], "created_at": "2026-12-20T00:00:00Z", "open_stock_choices": [],
    });
    let mut order: Order = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(order.open_stock_choices, Some(Vec::new()));
    assert_eq!(serde_json::to_value(&order).unwrap(), wire);
    order.open_stock_choices = Some(vec![StockDecision::Wait, StockDecision::Refund]);
    assert_eq!(
        serde_json::to_value(&order).unwrap()["open_stock_choices"],
        json!(["wait", "refund"])
    );
}

#[test]
fn a_reduction_is_additive_on_the_wire() {
    let product = json!({
        "product": {
            "id": "p1", "source": "erp", "external_ref": "SKU-1", "kind": "physical", "title": "Mug", "description": ""
        },
        "offer": offer(),
        "stock": {"available": 3},
    });
    let card = json!({"product_id": "p1", "price": 4_999, "currency": "PLN", "available": 3});
    let wire = json!({"lowest_price": 5_999, "starts_at": "2026-12-20T00:00:00.000000Z"});

    let mut view: ProductView = serde_json::from_value(product.clone()).unwrap();
    assert_eq!(view.reduction, None);
    assert_eq!(serde_json::to_value(&view).unwrap(), product);
    view.reduction = Some(reduction());
    assert_eq!(serde_json::to_value(&view).unwrap()["reduction"], wire);

    let mut variant: CardVariant = serde_json::from_value(card.clone()).unwrap();
    assert_eq!(variant.reduction, None);
    assert_eq!(serde_json::to_value(&variant).unwrap(), card);
    variant.reduction = Some(reduction());
    assert_eq!(serde_json::to_value(&variant).unwrap()["reduction"], wire);
}

fn both(pl: &str, en: &str) -> LocalText {
    LocalText {
        pl: Some(pl.into()),
        en: Some(en.into()),
    }
}

fn full_decl() -> ProductDecl {
    ProductDecl {
        external_ref: "SKU-1".into(),
        kind: ProductKind::Physical,
        title: "Mug".into(),
        description: String::new(),
        offer: offer(),
        group: Some(ProductGroup {
            reference: "MUG".into(),
            name: "Mug".into(),
        }),
        axes: vec![AxisValue {
            axis: "size".into(),
            value: "s".into(),
            axis_label: both("Rozmiar", "Size"),
            value_label: LocalText::default(),
        }],
        category: Some(Category {
            reference: "kitchen".into(),
            name: both("Kuchnia", "Kitchen"),
        }),
        vat_rate_bp: Some(2300),
        texts: ProductTexts {
            title: both("Kubek", "Mug"),
            description: LocalText::default(),
        },
    }
}

#[test]
fn a_decl_without_family_fields_keeps_its_earlier_wire_shape() {
    let mut wire = serde_json::to_value(full_decl()).unwrap();
    let keys = ["external_ref", "kind", "title", "description", "offer"];
    wire.as_object_mut().unwrap().retain(|k, _| keys.contains(&k.as_str()));
    let old: ProductDecl = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!((&old.group, &old.category, old.vat_rate_bp), (&None, &None, None));
    assert!(old.axes.is_empty() && old.texts.is_empty());
    assert_eq!(serde_json::to_value(&old).unwrap(), wire);
}

#[test]
fn an_absent_text_is_not_on_the_wire() {
    let mut d = full_decl();
    d.texts.title.en = None;
    let wire = serde_json::to_value(&d).unwrap();
    assert_eq!(wire["texts"], json!({"title": {"pl": "Kubek"}}));
    assert!(wire["axes"][0].get("value_label").is_none());
}

#[test]
fn an_order_stored_before_the_partial_refunds_reads_without_a_sum() {
    let wire = json!({
        "id": "o1", "user_id": "u1", "source": "erp", "state": "paid", "currency": "PLN", "total": 100,
        "lines": [], "attention": [], "created_at": "2026-12-20T00:00:00Z"
    });
    let old: Order = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(old.refunded_in_parts, None);
    assert_eq!(
        serde_json::to_value(&old).unwrap(),
        wire,
        "an absent sum is not on the wire"
    );
}

#[test]
fn partial_refund_answers_on_the_wire() {
    for (answer, wire) in [
        (
            PartialRefundAnswer::Accepted {
                refund_id: "r1".into(),
                state: PartialRefundState::WaitingForOperator,
            },
            json!({"accepted": {"refund_id": "r1", "state": "waiting_for_operator"}}),
        ),
        (
            PartialRefundAnswer::Refused(RefundRefusal::DeliveryAmount),
            json!({"refused": "delivery_amount"}),
        ),
        (PartialRefundAnswer::UnknownOrder, json!("unknown_order")),
    ] {
        assert_eq!(serde_json::to_value(&answer).unwrap(), wire);
        assert_eq!(serde_json::from_value::<PartialRefundAnswer>(wire).unwrap(), answer);
    }
    let refund = PartialRefund {
        id: "r1".into(),
        key: "k1".into(),
        order_id: "o1".into(),
        state: PartialRefundState::Made,
        lines_amount: 5,
        delivery_amount: 1,
        currency: "PLN".into(),
    };
    for (kept, wire) in [
        (
            PartialRefundByKey::Accepted(refund),
            json!({"accepted": {
                "id": "r1", "key": "k1", "order_id": "o1", "state": "made", "lines_amount": 5,
                "delivery_amount": 1, "currency": "PLN"
            }}),
        ),
        (
            PartialRefundByKey::Refused(RefundRefusal::NotPaid),
            json!({"refused": "not_paid"}),
        ),
    ] {
        assert_eq!(serde_json::to_value(&kept).unwrap(), wire);
        assert_eq!(serde_json::from_value::<PartialRefundByKey>(wire).unwrap(), kept);
    }
}

#[test]
fn reserved_sources_differ() {
    let sources: BTreeSet<&str> = [SOURCE_OWN, SOURCE_VIRTUAL].into_iter().collect();
    assert_eq!(sources.len(), 2);
    assert!(sources.iter().all(|s| s.len() <= MAX_SOURCE_BYTES));
}

#[test]
fn the_largest_cart_total_fits_in_i64() {
    let lines = i64::try_from(MAX_CART_LINES).unwrap();
    let total = MAX_PRICE
        .checked_mul(MAX_LINE_QUANTITY)
        .and_then(|line| line.checked_mul(lines));
    assert!(total.is_some());
}

#[test]
fn caps_are_positive() {
    for cap in [
        MAX_IDEMPOTENCY_KEY_BYTES,
        MAX_SOURCE_BYTES,
        MAX_EXTERNAL_REF_BYTES,
        MAX_TITLE_BYTES,
        MAX_DESCRIPTION_BYTES,
        MAX_PROVIDER_NAME_BYTES,
        MAX_CART_LINES,
        MAX_FEED_BATCH,
        MAX_PRICE_LIST_NAME_BYTES,
        MAX_CURSOR_BYTES,
        MAX_PRODUCT_IMAGES,
        MAX_PRODUCT_MODELS,
        MAX_MEDIA_ALT_BYTES,
        MAX_FILTER_VALUES,
    ] {
        assert!(cap > 0);
    }
    assert_eq!(CURRENCY_CODE_BYTES, 3);
}

#[test]
fn page_caps_are_pinned() {
    assert_eq!(MAX_PAGE_LIMIT, 100);
    assert_eq!(DEFAULT_PAGE_LIMIT, 50);
    const { assert!(DEFAULT_PAGE_LIMIT > 0 && DEFAULT_PAGE_LIMIT <= MAX_PAGE_LIMIT) };
}

#[test]
fn paged_reads_take_cursor_and_limit_from_the_body() {
    for (method, own) in [
        ("store.listProducts", &[][..]),
        ("store.listFamilies", &["filter", "sort", "query", "facets"][..]),
        ("store.myOrders", &[][..]),
        ("store.companyOrders", &["company_id"][..]),
        ("store.myCompanyApprovals", &["company_id"][..]),
    ] {
        let op = storefront_rpc::describe()
            .ops
            .into_iter()
            .find(|o| o.method == method)
            .expect("paged read routed");
        let params: BTreeSet<String> = op.args.into_iter().map(|a| a.param).collect();
        let expected: BTreeSet<String> = ["cursor", "limit"].iter().chain(own).map(|p| p.to_string()).collect();
        assert_eq!(params, expected, "{method}");
    }
}
