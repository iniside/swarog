use std::time::{Duration, UNIX_EPOCH};

use tokio::time::Instant;

use outbound::Allowlist;
use reqwest::Url;
use serde_json::json;
use shippingapi::Address;

use super::double::{OdooDouble, KEY};
use super::{odoo_datetime, ApiKey, Json2, OdooErp};
use crate::adapter::{ErpAdapter, ErpError, NewSalesOrder, OrderLine, SalesOrder, SalesOrderState, ANONYMIZED_NAME};

fn address() -> Address {
    Address {
        recipient: "Jan Kowalski".into(),
        line1: "ul. Prosta 1".into(),
        line2: String::new(),
        postal_code: "00-001".into(),
        city: "Warszawa".into(),
        country: "PL".into(),
        phone: "+48 600 000 000".into(),
    }
}

fn order(currency: &str) -> NewSalesOrder {
    NewSalesOrder {
        reference: "order-1".into(),
        customer: "user-1".into(),
        address: address(),
        email: Some("jan@x.io".into()),
        currency: currency.into(),
        lines: vec![
            OrderLine {
                external_ref: "FURN_0001".into(),
                quantity: 2,
                unit_price: 4_500,
                description: None,
            },
            OrderLine {
                external_ref: "odoo-31".into(),
                quantity: 1,
                unit_price: 1_999,
                description: None,
            },
        ],
        company: None,
    }
}

fn assert_clean(message: &str) {
    assert!(!message.contains(KEY), "the API key leaked: {message}");
    assert!(!message.contains("http://"), "a URL leaked: {message}");
    assert!(!message.contains("/json/2/"), "a URL path leaked: {message}");
}

#[tokio::test]
async fn every_call_posts_json2_with_the_bearer_key_and_the_database() {
    let odoo = OdooDouble::start().await;
    odoo.reply("sale.order", "search_read", 200, json!([]));
    odoo.odoo().find_sales_order("order-1").await.unwrap();
    let seen = odoo.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/json/2/sale.order/search_read");
    assert_eq!(seen[0].headers["authorization"], format!("bearer {KEY}"));
    assert_eq!(seen[0].headers["x-odoo-database"], "shop");
    assert_eq!(seen[0].headers["content-type"], "application/json");
}

#[tokio::test]
async fn products_carry_the_level_as_free_qty_capped_by_virtual_available_never_below_zero() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([
            {"id": 11, "default_code": "FURN_0001", "name": "Large Desk", "description_sale": false, "lst_price": 450.0,
             "free_qty": 18.0, "virtual_available": 7.0, "currency_id": [1, "PLN"], "sale_ok": true},
            {"id": 12, "default_code": "FURN_0002", "name": "Cabinet", "description_sale": "Oak", "lst_price": 120.5,
             "free_qty": 0.0, "virtual_available": -11.0, "currency_id": [1, "PLN"], "sale_ok": true},
            {"id": 31, "default_code": false, "name": "Storage Box", "description_sale": false, "lst_price": 19.99,
             "free_qty": 3.0, "virtual_available": 10.5, "currency_id": [1, "PLN"], "sale_ok": false},
        ]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
    );
    let products = odoo.odoo().list_products().await.unwrap();
    let got: Vec<(&str, i64, Option<i64>, bool)> = products
        .iter()
        .map(|p| (p.external_ref.as_str(), p.level, p.price, p.active))
        .collect();
    assert_eq!(
        got,
        vec![
            ("FURN_0001", 7, Some(45_000), true),
            ("FURN_0002", 0, Some(12_050), true),
            ("odoo-31", 3, Some(1_999), false),
        ]
    );
    assert_eq!(products[1].description, "Oak");
    assert!(products.iter().all(|p| p.currency == "PLN"));
    let seen = odoo.seen();
    assert_eq!(seen[0].body["domain"], json!([["is_storable", "=", true]]));
    assert_eq!(seen[1].body["domain"], json!([["id", "in", [1]]]));
}

#[tokio::test]
async fn a_product_is_priced_at_its_variant_price_and_listed_in_id_order() {
    let odoo = OdooDouble::start().await;
    let row = |id: i64, price: serde_json::Value| {
        let mut row = json!({"id": id, "default_code": false, "name": "Shirt", "list_price": 100.0,
                             "free_qty": 1.0, "virtual_available": 1.0, "currency_id": [1, "PLN"], "sale_ok": true});
        if !price.is_null() {
            row["lst_price"] = price;
        }
        row
    };
    let mut no_price = row(3, json!(null));
    no_price.as_object_mut().unwrap().remove("lst_price");
    let mut null_price = row(4, json!(null));
    null_price["lst_price"] = json!(null);
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([
            row(1, json!(120.5)),
            row(2, json!(100.0)),
            no_price,
            null_price,
            row(5, json!(false)),
            row(6, json!("120.5")),
            row(7, json!(0.0)),
        ]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
    );
    let products = odoo.odoo().list_products().await.unwrap();
    let prices: Vec<Option<i64>> = products.iter().map(|p| p.price).collect();
    assert_eq!(prices, [Some(12_050), Some(10_000), None, None, None, None, Some(0)]);
    let asked = &odoo.seen()[0].body;
    assert_eq!(asked["order"], "id");
    let fields = asked["fields"].as_array().unwrap();
    assert!(fields.contains(&json!("lst_price")), "{fields:?}");
    assert!(!fields.contains(&json!("list_price")), "{fields:?}");
}

#[tokio::test]
async fn a_sales_order_is_searched_by_the_order_id_and_shipped_once_its_outgoing_picking_is_done() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 6, "name": "S00006", "state": "cancel"}, {"id": 7, "name": "S00007", "state": "sale"}]),
    );
    odoo.reply("stock.picking", "search_read", 200, json!([{"id": 3}]));
    let found = odoo.odoo().find_sales_order("order-1").await.unwrap();
    assert_eq!(
        found,
        Some(SalesOrder {
            id: "7".into(),
            state: SalesOrderState::Confirmed,
            shipped: true,
            currency: None,
        })
    );
    let seen = odoo.seen();
    assert_eq!(seen[0].body["domain"], json!([["client_order_ref", "=", "order-1"]]));
    assert_eq!(
        seen[1].body["domain"],
        json!([
            ["origin", "=", "S00007"],
            ["picking_type_code", "=", "outgoing"],
            ["state", "=", "done"]
        ])
    );

    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 8, "name": "S00008", "state": "draft"}]),
    );
    let draft = odoo.odoo().find_sales_order("order-2").await.unwrap().unwrap();
    assert_eq!((draft.state, draft.shipped), (SalesOrderState::Draft, false));
    odoo.reply("sale.order", "search_read", 200, json!([]));
    assert_eq!(odoo.odoo().find_sales_order("order-3").await.unwrap(), None);
    assert_eq!(
        odoo.paths().len(),
        4,
        "no picking lookup for a draft or a missing order"
    );
}

#[tokio::test]
async fn creating_a_sales_order_sends_the_order_id_the_lines_at_the_paid_price_and_a_partner() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([
            {"id": 21, "default_code": "FURN_0001", "currency_id": [1, "PLN"]},
            {"id": 31, "default_code": false, "currency_id": [1, "PLN"]},
        ]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
    );
    odoo.reply(
        "product.pricelist",
        "search_read",
        200,
        json!([{"id": 7, "currency_id": [1, "PLN"]}]),
    );
    odoo.reply("res.country", "search_read", 200, json!([{"id": 166}]));
    odoo.reply("res.partner", "search_read", 200, json!([]));
    odoo.reply("res.partner", "create", 200, json!([55]));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 42, "currency_id": [1, "PLN"]}]),
    );
    let id = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap();
    assert_eq!(id, "42");
    assert_eq!(
        odoo.paths(),
        vec![
            "/json/2/product.product/search_read",
            "/json/2/res.currency/search_read",
            "/json/2/product.pricelist/search_read",
            "/json/2/res.country/search_read",
            "/json/2/res.partner/search_read",
            "/json/2/res.partner/create",
            "/json/2/sale.order/create",
            "/json/2/sale.order/search_read",
        ]
    );
    let seen = odoo.seen();
    assert_eq!(
        seen[0].body["domain"],
        json!(["|", ["default_code", "in", ["FURN_0001"]], ["id", "in", [31]]])
    );
    assert_eq!(seen[2].body["domain"], json!([["currency_id.name", "=", "PLN"]]));
    assert_eq!(
        (&seen[2].body["order"], &seen[2].body["limit"]),
        (&json!("sequence, id"), &json!(1))
    );
    assert_eq!(seen[3].body["domain"], json!([["code", "=", "PL"]]));
    assert_eq!(seen[4].body["domain"], json!([["ref", "=", "swarog:user-1/order-1"]]));
    assert_eq!(seen[4].body["context"], json!({"active_test": false}));
    let partner = &seen[5].body["vals_list"][0];
    assert_eq!(partner["ref"], "swarog:user-1/order-1");
    assert_eq!(partner["country_id"], 166);
    assert_eq!(partner["street2"], false);
    assert_eq!(partner["email"], "jan@x.io");
    assert_eq!(seen[7].body["domain"], json!([["id", "=", 42]]));
    assert_eq!(
        seen[6].body["vals_list"][0],
        json!({
            "partner_id": 55,
            "pricelist_id": 7,
            "client_order_ref": "order-1",
            "order_line": [
                [0, 0, {"product_id": 21, "product_uom_qty": 2, "price_unit": 45.0}],
                [0, 0, {"product_id": 31, "product_uom_qty": 1, "price_unit": 19.99}],
            ],
        })
    );
}

fn queue_catalog(odoo: &OdooDouble) {
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([
            {"id": 21, "default_code": "FURN_0001", "currency_id": [1, "PLN"]},
            {"id": 31, "default_code": false, "currency_id": [1, "PLN"]},
        ]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
    );
    odoo.reply(
        "product.pricelist",
        "search_read",
        200,
        json!([{"id": 7, "currency_id": [1, "PLN"]}]),
    );
    odoo.reply("res.country", "search_read", 200, json!([{"id": 166}]));
}

#[tokio::test]
async fn one_product_at_two_prices_is_two_lines_and_a_description_is_the_name_of_its_line() {
    let odoo = OdooDouble::start().await;
    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([{"id": 55}]));
    odoo.reply("res.partner", "write", 200, json!(true));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 42, "currency_id": [1, "PLN"]}]),
    );
    let mut split = order("PLN");
    split.lines[1] = OrderLine {
        external_ref: "FURN_0001".into(),
        quantity: 1,
        unit_price: 4_050,
        description: Some("Grawerunek: Ala".into()),
    };
    odoo.odoo().create_sales_order(&split).await.unwrap();
    let seen = odoo.seen();
    let create = seen.iter().find(|r| r.path == "/json/2/sale.order/create").unwrap();
    assert_eq!(
        create.body["vals_list"][0]["order_line"],
        json!([
            [0, 0, {"product_id": 21, "product_uom_qty": 2, "price_unit": 45.0}],
            [0, 0, {"product_id": 21, "product_uom_qty": 1, "price_unit": 40.5, "name": "Grawerunek: Ala"}],
        ])
    );
}

#[tokio::test]
async fn a_retried_create_reuses_the_order_partner_and_writes_the_current_address() {
    let odoo = OdooDouble::start().await;
    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([]));
    odoo.reply("res.partner", "create", 200, json!([55]));
    odoo.reply("sale.order", "create", 503, json!({}));
    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([{"id": 55}]));
    odoo.reply("res.partner", "write", 200, json!(true));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 42, "currency_id": [1, "PLN"]}]),
    );
    let adapter = odoo.odoo();
    let first = adapter.create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&first, ErpError::Unavailable(m) if m.contains("HTTP 503")),
        "{first:?}"
    );
    let mut moved = order("PLN");
    moved.address.city = "Krakow".into();
    moved.email = None;
    assert_eq!(adapter.create_sales_order(&moved).await.unwrap(), "42");
    let seen = odoo.seen();
    let creates = seen.iter().filter(|r| r.path == "/json/2/res.partner/create").count();
    assert_eq!(creates, 1, "{:?}", odoo.paths());
    let write = seen.iter().find(|r| r.path == "/json/2/res.partner/write").unwrap();
    assert_eq!(write.body["ids"], json!([55]));
    assert_eq!(write.body["vals"]["city"], "Krakow");
    assert_eq!(write.body["vals"]["email"], false, "an email taken back is cleared");
    assert_eq!(write.body["vals"]["ref"], "swarog:user-1/order-1");
    let create = seen.iter().rfind(|r| r.path == "/json/2/sale.order/create").unwrap();
    assert_eq!(create.body["vals_list"][0]["partner_id"], 55);
}

#[tokio::test]
async fn a_slow_odoo_fails_the_whole_call_within_its_budget() {
    let odoo = OdooDouble::start().await;
    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([]));
    odoo.reply("res.partner", "create", 200, json!([55]));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.delay_each(Duration::from_millis(300));
    let budget = Duration::from_millis(1_000);
    let adapter = odoo.odoo().with_budget(budget);
    let started = Instant::now();
    let err = adapter.create_sales_order(&order("PLN")).await.unwrap_err();
    let took = started.elapsed();
    assert!(
        matches!(&err, ErpError::Unavailable(m) if m.contains("ran out of time")),
        "{err:?}"
    );
    assert!(took < budget + Duration::from_millis(250), "{took:?}");
    assert!(
        !odoo.paths().contains(&"/json/2/sale.order/create".to_owned()),
        "{:?}",
        odoo.paths()
    );
}

#[tokio::test]
async fn an_order_in_another_currency_or_with_an_unknown_product_creates_nothing() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([{"id": 21, "default_code": "FURN_0001", "currency_id": [2, "USD"]}]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 2, "name": "USD", "decimal_places": 2}]),
    );
    let err = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Rejected(m) if m.contains("sells in USD")),
        "{err:?}"
    );

    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([{"id": 21, "default_code": "FURN_0001", "currency_id": [1, "PLN"]}]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
    );
    odoo.reply(
        "product.pricelist",
        "search_read",
        200,
        json!([{"id": 7, "currency_id": [1, "PLN"]}]),
    );
    let err = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Rejected(m) if m.contains("odoo-31")),
        "{err:?}"
    );
    assert!(
        odoo.paths().iter().all(|p| !p.ends_with("/create")),
        "{:?}",
        odoo.paths()
    );
}

#[tokio::test]
async fn without_a_pricelist_in_the_paid_currency_no_order_is_created() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([
            {"id": 21, "default_code": "FURN_0001", "currency_id": [1, "PLN"]},
            {"id": 31, "default_code": false, "currency_id": [1, "PLN"]},
        ]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 1, "name": "PLN", "decimal_places": 2}]),
    );
    odoo.reply("product.pricelist", "search_read", 200, json!([]));
    let err = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Rejected(m) if m.contains("no active pricelist in PLN")),
        "{err:?}"
    );
    assert!(
        odoo.paths()
            .iter()
            .all(|p| !p.ends_with("/create") && !p.ends_with("/write")),
        "{:?}",
        odoo.paths()
    );
}

#[tokio::test]
async fn a_lost_currency_read_back_leaves_a_draft_that_names_its_currency_to_the_retry() {
    let odoo = OdooDouble::start().await;
    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([{"id": 55}]));
    odoo.reply("res.partner", "write", 200, json!(true));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.reply("sale.order", "search_read", 503, json!({}));
    let err = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Unavailable(m) if m.contains("HTTP 503")),
        "{err:?}"
    );

    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 42, "name": "S00042", "state": "draft", "currency_id": [2, "USD"]}]),
    );
    odoo.reply(
        "res.currency",
        "search_read",
        200,
        json!([{"id": 2, "name": "USD", "decimal_places": 2}]),
    );
    let draft = odoo.odoo().find_sales_order("order-1").await.unwrap().unwrap();
    assert_eq!((draft.id.as_str(), draft.currency.as_deref()), ("42", Some("USD")));
    let seen = odoo.seen();
    let last = seen.last().unwrap();
    assert_eq!(last.path, "/json/2/res.currency/search_read");
    assert_eq!(last.body["domain"], json!([["id", "in", [2]]]));
}

#[tokio::test]
async fn an_order_odoo_created_in_another_currency_is_cancelled_and_rejected() {
    let odoo = OdooDouble::start().await;
    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([{"id": 55}]));
    odoo.reply("res.partner", "write", 200, json!(true));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 42, "currency_id": [2, "USD"]}]),
    );
    odoo.reply("sale.order", "action_cancel", 200, json!(true));
    let err = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Rejected(m) if m.contains("sales order 42 was not created in PLN and was cancelled")),
        "{err:?}"
    );
    let cancel = odoo
        .seen()
        .into_iter()
        .find(|r| r.path == "/json/2/sale.order/action_cancel")
        .unwrap();
    assert_eq!(cancel.body["ids"], json!([42]));

    queue_catalog(&odoo);
    odoo.reply("res.partner", "search_read", 200, json!([{"id": 55}]));
    odoo.reply("res.partner", "write", 200, json!(true));
    odoo.reply("sale.order", "create", 200, json!([43]));
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"id": 43, "currency_id": [2, "USD"]}]),
    );
    odoo.reply("sale.order", "action_cancel", 503, json!({}));
    let err = odoo.odoo().create_sales_order(&order("PLN")).await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Rejected(m) if m.contains("sales order 43") && m.contains("cancel it in the ERP")),
        "{err:?}"
    );
}

#[tokio::test]
async fn confirm_and_cancel_call_the_actions_and_refuse_a_wizard_answer() {
    let odoo = OdooDouble::start().await;
    odoo.reply("sale.order", "action_confirm", 200, json!(true));
    odoo.reply("sale.order", "action_cancel", 200, json!(true));
    odoo.reply(
        "sale.order",
        "action_cancel",
        200,
        json!({"type": "ir.actions.act_window", "res_model": "sale.order.cancel"}),
    );
    let adapter = odoo.odoo();
    adapter.confirm_sales_order("42").await.unwrap();
    adapter.cancel_sales_order("42").await.unwrap();
    assert!(matches!(
        adapter.cancel_sales_order("42").await,
        Err(ErpError::Rejected(_))
    ));
    assert!(matches!(
        adapter.confirm_sales_order("S00042").await,
        Err(ErpError::Rejected(_))
    ));
    let seen = odoo.seen();
    assert_eq!(seen.len(), 3, "an id that is not an Odoo id makes no call");
    assert_eq!(seen[0].body, json!({"ids": [42]}));
    assert_eq!(seen[1].path, "/json/2/sale.order/action_cancel");
    assert_eq!(
        seen[1].body,
        json!({"ids": [42], "context": {"disable_cancel_warning": true}})
    );
}

#[tokio::test]
async fn done_outgoing_pickings_map_to_the_order_ids_of_their_sales_orders() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "stock.picking",
        "search_read",
        200,
        json!([{"id": 3, "origin": "S00007"}, {"id": 4, "origin": "S00099"}, {"id": 5, "origin": false}]),
    );
    odoo.reply(
        "sale.order",
        "search_read",
        200,
        json!([{"name": "S00007", "client_order_ref": "order-1"}]),
    );
    let done = odoo.odoo().done_pickings().await.unwrap();
    assert_eq!(done.len(), 1);
    assert_eq!(
        (done[0].picking_id.as_str(), done[0].reference.as_str()),
        ("3", "order-1")
    );
    let seen = odoo.seen();
    let domain = seen[0].body["domain"].as_array().unwrap().clone();
    assert_eq!(domain[0], json!(["picking_type_code", "=", "outgoing"]));
    assert_eq!(domain[1], json!(["state", "=", "done"]));
    assert_eq!(domain[2][0], "date_done");
    assert_eq!(
        seen[1].body["domain"],
        json!([["name", "in", ["S00007", "S00099"]], ["client_order_ref", "!=", false]])
    );
}

#[tokio::test]
async fn anonymize_overwrites_the_partners_made_for_the_user_and_skips_a_user_with_none() {
    let odoo = OdooDouble::start().await;
    odoo.reply("res.partner", "search_read", 200, json!([{"id": 55}, {"id": 56}]));
    odoo.reply("res.partner", "write", 200, json!(true));
    odoo.reply("res.partner", "search_read", 200, json!([]));
    let adapter = odoo.odoo();
    adapter.anonymize_customer("user-1").await.unwrap();
    adapter.anonymize_customer("user_2%").await.unwrap();
    let seen = odoo.seen();
    assert_eq!(seen.len(), 3);
    assert_eq!(seen[0].body["domain"], json!([["ref", "=like", "swarog:user-1/%"]]));
    assert_eq!(seen[0].body["context"], json!({"active_test": false}));
    assert_eq!(seen[1].body["ids"], json!([55, 56]));
    assert_eq!(seen[1].body["vals"]["name"], ANONYMIZED_NAME);
    assert_eq!(seen[1].body["vals"]["street"], false);
    assert_eq!(seen[1].body["vals"]["phone"], false);
    assert_eq!(
        seen[2].body["domain"],
        json!([["ref", "=like", "swarog:user\\_2\\%/%"]])
    );
}

#[tokio::test]
async fn errors_carry_the_odoo_error_type_but_never_its_message_the_key_the_url_or_the_traceback() {
    let odoo = OdooDouble::start().await;
    odoo.reply(
        "sale.order",
        "search_read",
        401,
        json!({"name": "werkzeug.exceptions.Unauthorized", "message": "Invalid apikey", "debug": "Traceback SECRET-TRACE"}),
    );
    odoo.reply(
        "sale.order",
        "action_confirm",
        422,
        json!({"name": "odoo.exceptions.UserError", "message": "No lines", "debug": "Traceback SECRET-TRACE"}),
    );
    odoo.reply("sale.order", "action_cancel", 503, json!({}));
    let adapter = odoo.odoo();
    let unauthorized = adapter.find_sales_order("order-1").await.unwrap_err();
    let rejected = adapter.confirm_sales_order("42").await.unwrap_err();
    let down = adapter.cancel_sales_order("42").await.unwrap_err();
    assert!(
        matches!(&unauthorized, ErpError::Unavailable(m) if m.contains("HTTP 401: werkzeug.exceptions.Unauthorized")),
        "{unauthorized:?}"
    );
    assert!(
        matches!(&rejected, ErpError::Rejected(m) if m.contains("HTTP 422: odoo.exceptions.UserError")),
        "{rejected:?}"
    );
    assert!(
        matches!(&down, ErpError::Unavailable(m) if m.contains("HTTP 503")),
        "{down:?}"
    );
    for e in [unauthorized, rejected, down] {
        let (ErpError::Unavailable(m) | ErpError::Rejected(m)) = e;
        assert_clean(&m);
        assert!(!m.contains("SECRET-TRACE"), "{m}");
        assert!(!m.contains("Invalid apikey") && !m.contains("No lines"), "{m}");
    }
    assert_eq!(format!("{:?}", ApiKey::new(KEY.into())), "ApiKey(..)");
}

#[tokio::test]
async fn plain_http_goes_only_to_an_allowlisted_address() {
    let public = OdooErp::new(Json2::new(
        Url::parse("http://93.184.215.14:8069/").unwrap(),
        "shop".into(),
        Allowlist::default(),
        ApiKey::new(KEY.into()),
    ));
    let err = public.find_sales_order("order-1").await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Unavailable(m) if m.contains("plain http")),
        "{err:?}"
    );
    let start = public.check().await.unwrap_err().to_string();
    assert!(start.contains("ERP_ODOO_URL is refused"), "{start}");
    assert_clean(&start);

    let odoo = OdooDouble::start().await;
    let unlisted = OdooErp::new(Json2::new(
        odoo.url(),
        "shop".into(),
        Allowlist::default(),
        ApiKey::new(KEY.into()),
    ));
    let err = unlisted.find_sales_order("order-1").await.unwrap_err();
    assert!(
        matches!(&err, ErpError::Unavailable(m) if m.contains("loopback")),
        "{err:?}"
    );
    assert!(unlisted.check().await.is_err());
    assert!(odoo.seen().is_empty(), "a refused target gets no request");
    odoo.odoo().check().await.unwrap();
}

#[test]
fn odoo_datetimes_are_utc_civil_times() {
    assert_eq!(odoo_datetime(UNIX_EPOCH), "1970-01-01 00:00:00");
    assert_eq!(
        odoo_datetime(UNIX_EPOCH + Duration::from_secs(951_782_400)),
        "2000-02-29 00:00:00"
    );
    assert_eq!(
        odoo_datetime(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
        "2023-11-14 22:13:20"
    );
}

/// Runs the adapter against the `scripts/odoo-demo` container: `ODOO_TEST_URL` (for example
/// `http://127.0.0.1:8069/`), `ODOO_TEST_KEY` and `ODOO_TEST_DB` (default `shop`).
#[tokio::test]
#[ignore = "needs the scripts/odoo-demo container and ODOO_TEST_URL, ODOO_TEST_KEY"]
async fn the_demo_odoo_takes_an_order_through_confirm_and_cancel() {
    let (Ok(url), Ok(key)) = (std::env::var("ODOO_TEST_URL"), std::env::var("ODOO_TEST_KEY")) else {
        panic!("set ODOO_TEST_URL and ODOO_TEST_KEY");
    };
    let mut base = Url::parse(&url).unwrap();
    if !base.path().ends_with('/') {
        let path = format!("{}/", base.path());
        base.set_path(&path);
    }
    let database = std::env::var("ODOO_TEST_DB").unwrap_or_else(|_| "shop".into());
    let adapter = OdooErp::new(Json2::new(
        base,
        database,
        Allowlist::parse("127.0.0.1, ::1").unwrap(),
        ApiKey::new(key),
    ));
    adapter.check().await.unwrap();
    let products = adapter.list_products().await.unwrap();
    let product = products
        .iter()
        .find(|p| p.active && p.level > 0 && p.price.is_some())
        .expect("a demo product in stock");
    let reference = format!(
        "swarog-test-{}",
        std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    assert_eq!(adapter.find_sales_order(&reference).await.unwrap(), None);
    let mut order = order(&product.currency);
    order.reference = reference.clone();
    order.address.country = "US".into();
    order.lines = vec![OrderLine {
        external_ref: product.external_ref.clone(),
        quantity: 1,
        unit_price: product.price.unwrap(),
        description: None,
    }];
    let id = adapter.create_sales_order(&order).await.unwrap();
    let found = adapter.find_sales_order(&reference).await.unwrap().unwrap();
    assert_eq!((found.id.as_str(), found.state), (id.as_str(), SalesOrderState::Draft));
    adapter.confirm_sales_order(&id).await.unwrap();
    let confirmed = adapter.find_sales_order(&reference).await.unwrap().unwrap();
    assert_eq!(
        (confirmed.state, confirmed.shipped),
        (SalesOrderState::Confirmed, false)
    );
    adapter.cancel_sales_order(&id).await.unwrap();
    let cancelled = adapter.find_sales_order(&reference).await.unwrap().unwrap();
    assert_eq!(cancelled.state, SalesOrderState::Cancelled);
    adapter.done_pickings().await.unwrap();
    adapter.anonymize_customer(&order.customer).await.unwrap();
}
