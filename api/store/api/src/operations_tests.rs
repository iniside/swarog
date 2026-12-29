//! Names, routes and retry modes of the operations.

use std::collections::{BTreeMap, BTreeSet};

use opsapi::{ArgSource, AuthReq, RetryMode};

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
        recurring_orders_rpc::wire_ops(),
    ]
    .into_iter()
    .flatten()
    .map(|op| (op.method, op.retry_mode))
    .collect()
}

#[test]
fn method_names_are_distinct_across_the_eight_traits() {
    // These methods are asserted here and left out of the count below.
    const UNCOUNTED: [&str; 25] = [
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
        "store.reviseCompanyApproval",
        "store.withdrawCompanyApproval",
        "store.companyApprovals",
        "store.waitingCompanyApprovals",
        "store.companyApproval",
        "store.decideCompanyApproval",
        "store.listPaymentProviders",
        "store.putCardOnOrder",
        "store.takeCardOffOrder",
        "store.payOrderWithCard",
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
        recurring_orders_rpc::wire_ops().len(),
    ]
    .iter()
    .sum();
    assert_eq!(wire_modes().len(), count);
    assert_eq!(count, 26);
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
        "store.recurringPrice",
        "store.openRecurringOrder",
        "store.chargeRecurringOrder",
        "store.giveUpRecurringOrder",
    ] {
        assert_eq!(modes[method], RetryMode::OnceAfterReconnect, "{method}");
    }
    assert_eq!(modes["store.startCheckout"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.beginPayment"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.cancelOrder"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.putCardOnOrder"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.takeCardOffOrder"], RetryMode::OnceAfterReconnect);
    assert_eq!(modes["store.payOrderWithCard"], RetryMode::OnceAfterReconnect);
}

#[test]
fn wire_only_traits_have_no_routes() {
    assert!(catalog_feed_rpc::describe().ops.is_empty());
    assert!(price_lists_rpc::describe().ops.is_empty());
    assert!(orders_rpc::describe().ops.is_empty());
    assert!(fulfillment_rpc::describe().ops.is_empty());
    assert!(partial_refunds_rpc::describe().ops.is_empty());
    assert!(order_problems_rpc::describe().ops.is_empty());
    assert!(recurring_orders_rpc::describe().ops.is_empty());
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
        (
            "store.reviseCompanyApproval",
            "POST",
            "/store/companies/{company_id}/my-approvals/{id}/revise",
            AuthReq::User,
        ),
        (
            "store.withdrawCompanyApproval",
            "POST",
            "/store/companies/{company_id}/my-approvals/{id}/withdraw",
            AuthReq::User,
        ),
        (
            "store.companyApprovals",
            "POST",
            "/store/companies/{company_id}/approvals/list",
            AuthReq::User,
        ),
        (
            "store.waitingCompanyApprovals",
            "GET",
            "/store/companies/{company_id}/waiting-approvals",
            AuthReq::User,
        ),
        (
            "store.companyApproval",
            "GET",
            "/store/companies/{company_id}/approvals/{id}",
            AuthReq::User,
        ),
        (
            "store.decideCompanyApproval",
            "POST",
            "/store/companies/{company_id}/approvals/{id}/decide",
            AuthReq::User,
        ),
        (
            "store.putCardOnOrder",
            "POST",
            "/store/orders/{id}/gift-card",
            AuthReq::User,
        ),
        (
            "store.takeCardOffOrder",
            "POST",
            "/store/orders/{id}/gift-card/remove",
            AuthReq::User,
        ),
        (
            "store.payOrderWithCard",
            "POST",
            "/store/orders/{id}/gift-card/pay",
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
fn paged_reads_take_cursor_and_limit_from_the_body() {
    for (method, own) in [
        ("store.listProducts", &[][..]),
        ("store.listFamilies", &["filter", "sort", "query", "facets"][..]),
        ("store.myOrders", &[][..]),
        ("store.companyOrders", &["company_id"][..]),
        ("store.myCompanyApprovals", &["company_id"][..]),
        ("store.companyApprovals", &["company_id", "state"][..]),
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

#[test]
fn a_change_of_a_request_takes_the_company_and_the_request_from_the_path() {
    let ops = storefront_rpc::describe().ops;
    for (method, own) in [
        ("store.reviseCompanyApproval", ["seen_state", "seen_revision"]),
        ("store.withdrawCompanyApproval", ["seen_state", "seen_revision"]),
        ("store.decideCompanyApproval", ["verdict", "seen_revision"]),
    ] {
        let op = ops.iter().find(|o| o.method == method).expect("routed");
        let source = |param: &str| &op.args.iter().find(|a| a.param == param).expect("an argument").source;
        for (param, wildcard) in [("company_id", "company_id"), ("approval_id", "id")] {
            let wildcard = wildcard.into();
            assert_eq!(source(param), &ArgSource::Path { wildcard }, "{method} {param}");
        }
        for param in own {
            assert!(!matches!(source(param), ArgSource::Path { .. }), "{method} {param}");
        }
    }
}
