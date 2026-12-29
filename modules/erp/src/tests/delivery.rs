use controlplane::{InvokeCall, InvokeOutcome, Provider};
use opsapi::Status;
use serde_json::{json, Value};
use storeevents::Delivery;

use super::sync::{product, SYNC_SERIAL};
use super::*;
use crate::admin::{ErpAdmin, RETRY_JOB};
use crate::odoo::double::OdooDouble;

const EMAIL: &str = "jan@x.io";

fn delivery(price: i64, erp_ref: Option<&str>) -> Option<Delivery> {
    Some(Delivery {
        key: "courier".into(),
        title: "Kurier".into(),
        price,
        erp_ref: erp_ref.map(str::to_owned),
    })
}

impl Kit {
    /// Two desks at 49.99 and `delivery`, paid `total`.
    async fn paid_with_delivery(&self, order_id: &str, total: i64, delivery: Option<Delivery>) {
        self.paid_for_sku(order_id, "DESK-1", total, delivery).await;
    }

    async fn paid_for_sku(&self, order_id: &str, sku: &str, total: i64, delivery: Option<Delivery>) {
        let mut lines = lines(projection::SOURCE);
        lines[0].external_ref = sku.into();
        let mut conn = self.pool.acquire().await.unwrap();
        let e = OrderPaid {
            order_id: order_id.into(),
            user_id: uuid(),
            currency: "PLN".into(),
            total,
            lines,
            delivery,
            company_id: None,
        };
        for _ in 0..2 {
            projection::on_order_paid(&mut conn, &e).await.unwrap();
        }
    }

    async fn sold(&self, order_id: &str) -> (Value, Value) {
        let (lines, address): (String, String) =
            sqlx::query_as("SELECT lines::text, address::text FROM erp.fake_sales_orders WHERE reference = $1")
                .bind(order_id)
                .fetch_one(&self.pool)
                .await
                .unwrap();
        (
            serde_json::from_str(&lines).unwrap(),
            serde_json::from_str(&address).unwrap(),
        )
    }

    pub(super) async fn retry(&self, order_id: &str) -> Result<InvokeOutcome, Error> {
        let admin = ErpAdmin::new(self.svc.clone(), Arc::default());
        let call = InvokeCall {
            module: "erp".into(),
            action: RETRY_JOB.into(),
            entity: None,
            input: Default::default(),
            expected_revision: None,
            reason: None,
            operator: "tester".into(),
            item: Some(order_id.into()),
            items: Vec::new(),
            request_id: Some("r1".into()),
        };
        admin.invoke(call).await
    }

    /// Runs the job and answers why it parked, after checking that the ERP got nothing.
    pub(super) async fn parks(&self, order_id: &str) -> String {
        assert!(self.run(order_id).await);
        let (state, _, error) = self.job(order_id).await;
        assert_eq!(state, "parked");
        assert!(self.sales_orders(order_id).await.is_empty(), "nothing reaches the ERP");
        error.unwrap()
    }
}

#[tokio::test]
async fn the_delivery_is_one_more_line_and_a_retry_adds_no_second_one() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_with_delivery(&order, 11_898, delivery(1_900, Some("DELIVERY")))
        .await;
    k.set_contact(&order, Some(EMAIL));

    let lost = LoseCreateAnswer(FakeErp::new(pool.clone()));
    assert!(k.run_with(&lost, &order).await);
    assert_eq!(k.job(&order).await.0, "pending");
    k.make_due(&order).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(k.sales_orders(&order).await.len(), 1);
    let (lines, address) = k.sold(&order).await;
    assert_eq!(
        lines,
        json!([
            {"external_ref": "DESK-1", "quantity": 2, "unit_price": 4_999},
            {"external_ref": "DELIVERY", "quantity": 1, "unit_price": 1_900},
        ])
    );
    assert_eq!(
        (&address["email"], &address["city"]),
        (&json!(EMAIL), &json!("Warszawa"))
    );
}

/// Store's event says what was paid: 15 % off 49.99 is 42.49 for a desk.
#[tokio::test]
async fn an_order_with_a_promo_code_is_sold_at_the_prices_that_were_paid() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    let mut paid = lines(projection::SOURCE);
    paid[0].unit_price = 4_249;
    let e = OrderPaid {
        order_id: order.clone(),
        user_id: uuid(),
        currency: "PLN".into(),
        total: 2 * 4_249 + 1_900,
        lines: paid,
        delivery: delivery(1_900, Some("DELIVERY")),
        company_id: None,
    };
    projection::on_order_paid(&mut pool.acquire().await.unwrap(), &e)
        .await
        .unwrap();
    k.set_address(&order);
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(
        k.sold(&order).await.0,
        json!([
            {"external_ref": "DESK-1", "quantity": 2, "unit_price": 4_249},
            {"external_ref": "DELIVERY", "quantity": 1, "unit_price": 1_900},
        ])
    );
}

#[tokio::test]
async fn a_free_delivery_adds_no_line_and_needs_no_erp_product() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    for erp_ref in [None, Some("DELIVERY")] {
        let order = uuid();
        k.paid_with_delivery(&order, 9_998, delivery(0, erp_ref)).await;
        k.set_address(&order);
        assert!(k.run(&order).await);
        assert_eq!(k.job(&order).await.0, "confirmed");
        let (lines, address) = k.sold(&order).await;
        assert_eq!(lines.as_array().unwrap().len(), 1);
        assert_eq!(address.get("email"), None);
    }
}

#[tokio::test]
async fn an_order_whose_lines_do_not_add_up_to_the_amount_paid_parks_before_the_erp_hears_of_it() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let cases = [
        (11_898, None),
        (9_997, None),
        (11_899, delivery(1_900, Some("DELIVERY"))),
        (9_998, delivery(1_900, Some("DELIVERY"))),
        (9_997, delivery(-1, Some("DELIVERY"))),
    ];
    for (total, delivery) in cases {
        let order = uuid();
        k.paid_with_delivery(&order, total, delivery).await;
        k.set_contact(&order, Some(EMAIL));
        let why = k.parks(&order).await;
        assert!(why.contains(&total.to_string()) && why.contains("add up to"), "{why}");
        assert!(!why.contains(EMAIL), "{why}");
    }
}

#[tokio::test]
async fn a_paid_delivery_without_an_erp_product_parks_until_the_order_is_made_by_hand() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_with_delivery(&order, 11_898, delivery(1_900, None)).await;
    k.set_address(&order);
    let why = k.parks(&order).await;
    assert!(why.contains("courier") && why.contains("no ERP product"), "{why}");

    k.retry(&order).await.unwrap();
    assert_eq!(k.parks(&order).await, why, "trying again changes nothing by itself");
    let by_hand = k
        .fake
        .create_sales_order(&NewSalesOrder {
            reference: order.clone(),
            customer: "by hand".into(),
            address: address(),
            email: None,
            currency: "PLN".into(),
            lines: Vec::new(),
            company: None,
        })
        .await
        .unwrap();
    k.retry(&order).await.unwrap();
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await, ("confirmed".into(), by_hand, None));
    let e = k.retry(&order).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict, "only a parked job is tried again");
}

#[tokio::test]
async fn an_order_with_a_delivery_is_reflected_though_the_erp_lists_no_level_for_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let sku = unique_ref();
    k.fake.put_product(&product(&sku, 10)).await.unwrap();
    let order = uuid();
    k.paid_for_sku(&order, &sku, 11_898, delivery(1_900, Some("DELIVERY")))
        .await;
    k.set_address(&order);
    assert!(k.run(&order).await);
    k.sync().await;
    assert!(k.reflected(&order).await);
}

#[tokio::test]
async fn odoo_gets_the_delivery_and_the_email_once_the_operator_made_the_missing_product() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_with_delivery(&order, 11_898, delivery(1_900, Some("DELIVERY")))
        .await;
    k.set_contact(&order, Some(EMAIL));

    let odoo = OdooDouble::start().await;
    let row = |id: i64, code: &str| json!({"id": id, "default_code": code, "currency_id": [1, "PLN"]});
    odoo.reply("product.product", "search_read", 200, json!([row(21, "DESK-1")]));
    odoo.reply(
        "product.product",
        "search_read",
        200,
        json!([row(21, "DESK-1"), row(90, "DELIVERY")]),
    );
    odoo.answer("sale.order", |body| {
        let by_id = body["domain"][0][0] == "id";
        Some((
            200,
            if by_id {
                json!([{"id": 42, "currency_id": [1, "PLN"]}])
            } else {
                json!([])
            },
        ))
    });
    odoo.answer("res.currency", |_| {
        Some((200, json!([{"id": 1, "name": "PLN", "decimal_places": 2}])))
    });
    odoo.answer("product.pricelist", |_| {
        Some((200, json!([{"id": 7, "currency_id": [1, "PLN"]}])))
    });
    odoo.answer("res.country", |_| Some((200, json!([{"id": 166}]))));
    odoo.answer("res.partner", |_| Some((200, json!([]))));
    odoo.reply("res.partner", "create", 200, json!([55]));
    odoo.reply("sale.order", "create", 200, json!([42]));
    odoo.reply("sale.order", "action_confirm", 200, json!(true));
    let adapter = odoo.odoo();

    assert!(k.run_with(&adapter, &order).await);
    let (state, _, error) = k.job(&order).await;
    assert_eq!(state, "parked");
    let error = error.unwrap();
    assert!(error.contains("\"DELIVERY\" is not in the ERP"), "{error}");
    let posted = |path: &str| -> Vec<Value> {
        let seen = odoo.seen();
        let of_path = seen.into_iter().filter(|r| r.path == path);
        of_path.map(|r| r.body["vals_list"][0].clone()).collect()
    };
    assert!(posted("/json/2/sale.order/create").is_empty());

    k.retry(&order).await.unwrap();
    assert!(k.run_with(&adapter, &order).await);
    assert_eq!(k.job(&order).await, ("confirmed".into(), "42".into(), None));
    assert_eq!(posted("/json/2/res.partner/create")[0]["email"], EMAIL);
    let created = posted("/json/2/sale.order/create");
    assert_eq!(created.len(), 1);
    assert_eq!(
        created[0]["order_line"],
        json!([
            [0, 0, {"product_id": 21, "product_uom_qty": 2, "price_unit": 49.99}],
            [0, 0, {"product_id": 90, "product_uom_qty": 1, "price_unit": 19.0}],
        ])
    );
}
