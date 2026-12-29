//! The extras of a paid order: the lines the ERP gets for them, and when the order waits for their texts.

use serde_json::{json, Value};
use storeapi::Order;
use storeevents::{Delivery, LineExtra};

use super::company::stored;
use super::sync::{product, SYNC_SERIAL};
use super::*;

const TEXT: &str = "Ala 2026";

fn extra(key: &str, unit_price: i64, has_text: bool) -> LineExtra {
    LineExtra {
        key: key.into(),
        unit_price,
        erp_ref: Some(key.to_uppercase()),
        has_text,
    }
}

/// Two desks at 49.99, as line `index` of the store, with `extras`.
fn desks(index: u32, extras: Vec<LineExtra>) -> Line {
    Line {
        index,
        extras,
        ..lines(projection::SOURCE).remove(0)
    }
}

/// The store's answer: line `index` with the extras of the JSON `extras`.
fn told(order_id: &str, of_lines: &[(u32, Value)]) -> Order {
    let lines = of_lines.iter().map(|(index, extras)| {
        json!({
            "index": index, "product_id": "product-1", "kind": "physical", "external_ref": "DESK-1", "title": "Desk",
            "quantity": 2, "unit_price": 4_999, "extras": extras,
        })
    });
    Order {
        lines: serde_json::from_value(lines.collect()).unwrap(),
        ..stored(order_id, None)
    }
}

fn engraved(text: &str) -> Value {
    json!({"key": "engraving", "names": {"pl": "Grawerunek", "en": "Engraving"}, "unit_price": 2_500, "text": text})
}

fn wrapped() -> Value {
    json!({"key": "wrap", "names": {"en": "Gift wrap"}, "unit_price": 0})
}

/// A paid order whose second line in the ERP is an engraving with a text.
pub(super) async fn engraved_order(k: &Kit, order_id: &str, user_id: &str) {
    let paid = vec![desks(0, vec![extra("engraving", 2_500, true)])];
    k.paid_lines(order_id, user_id, paid, None).await;
    k.store_answers(order_id, Ok(told(order_id, &[(0, json!([engraved(TEXT)]))])));
}

impl Kit {
    /// Pays for `lines` and delivers the event twice; the address is known.
    async fn paid_lines(&self, order_id: &str, user_id: &str, lines: Vec<Line>, delivery: Option<Delivery>) {
        let of_line = |l: &Line| l.quantity * (l.unit_price + l.extras.iter().map(|e| e.unit_price).sum::<i64>());
        let e = OrderPaid {
            order_id: order_id.into(),
            user_id: user_id.into(),
            currency: "PLN".into(),
            total: lines.iter().map(of_line).sum::<i64>() + delivery.as_ref().map_or(0, |d| d.price),
            lines,
            delivery,
            company_id: None,
        };
        let mut conn = self.pool.acquire().await.unwrap();
        for _ in 0..2 {
            projection::on_order_paid(&mut conn, &e).await.unwrap();
        }
        self.set_address(order_id);
    }

    async fn lines_sold(&self, order_id: &str) -> Value {
        let lines: String = sqlx::query_scalar("SELECT lines::text FROM erp.fake_sales_orders WHERE reference = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        serde_json::from_str(&lines).unwrap()
    }

    /// The lines the job keeps, and its extras, both as the tables hold them.
    async fn kept(&self, order_id: &str) -> (Value, Vec<String>) {
        let lines: String = sqlx::query_scalar("SELECT lines::text FROM erp.order_jobs WHERE order_id = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap();
        let extras = "SELECT to_jsonb(e)::text FROM erp.order_job_extras e WHERE order_id = $1 ORDER BY place";
        let extras = sqlx::query_scalar(extras)
            .bind(order_id)
            .fetch_all(&self.pool)
            .await
            .unwrap();
        (serde_json::from_str(&lines).unwrap(), extras)
    }

    /// Runs the job and answers what it waits for, after checking that the ERP got nothing.
    async fn waits(&self, order_id: &str) -> String {
        self.make_due(order_id).await;
        assert!(self.run(order_id).await);
        let (state, _, why) = self.job(order_id).await;
        assert_eq!(state, "pending");
        assert!(self.sales_orders(order_id).await.is_empty(), "nothing reaches the ERP");
        let why = why.unwrap();
        assert!(why.starts_with("waiting for the extras"), "{why}");
        assert!(!why.contains(TEXT), "{why}");
        why
    }
}

#[tokio::test]
async fn an_order_without_extras_keeps_and_sells_what_it_did_and_does_not_ask_the_store() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_lines(&order, &uuid(), vec![desks(0, Vec::new())], None).await;
    let goods = json!([{"external_ref": "DESK-1", "quantity": 2, "unit_price": 4_999}]);
    assert_eq!(k.kept(&order).await, (goods.clone(), Vec::new()));
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(k.lines_sold(&order).await, goods);
    assert_eq!(k.asked(&order), 0);
}

#[tokio::test]
async fn each_extra_is_a_line_after_its_goods_with_the_name_and_the_text() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    let paid = vec![
        desks(0, vec![extra("engraving", 2_500, true), extra("wrap", 0, false)]),
        desks(1, vec![extra("engraving", 2_500, true)]),
        desks(2, Vec::new()),
    ];
    let delivery = Delivery {
        key: "courier".into(),
        title: "Kurier".into(),
        price: 1_900,
        erp_ref: Some("DELIVERY".into()),
    };
    k.paid_lines(&order, &uuid(), paid, Some(delivery)).await;
    let goods = json!({"external_ref": "DESK-1", "quantity": 2, "unit_price": 4_999});
    let (kept, extras) = k.kept(&order).await;
    assert_eq!(kept, json!([goods, goods, goods]), "the sync reads the goods only");
    assert_eq!(extras.len(), 3, "the event came twice");

    let answer = [
        (1, json!([engraved("Ola")])),
        (0, json!([wrapped(), engraved(TEXT)])),
        (2, json!([])),
    ];
    k.store_answers(&order, Ok(told(&order, &answer)));
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    let engraving = |text: &str| {
        json!({"external_ref": "ENGRAVING", "quantity": 2, "unit_price": 2_500,
               "description": format!("Grawerunek: {text}")})
    };
    assert_eq!(
        k.lines_sold(&order).await,
        json!([
            goods,
            engraving(TEXT),
            {"external_ref": "WRAP", "quantity": 2, "unit_price": 0, "description": "Gift wrap"},
            goods,
            engraving("Ola"),
            goods,
            {"external_ref": "DELIVERY", "quantity": 1, "unit_price": 1_900},
        ])
    );
    assert_eq!(k.asked(&order), 1);
}

#[tokio::test]
async fn an_order_with_a_free_engraving_waits_until_the_store_tells_its_text() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_lines(&order, &uuid(), vec![desks(3, vec![extra("engraving", 0, true)])], None)
        .await;
    let mut no_text = engraved(TEXT);
    no_text.as_object_mut().unwrap().remove("text");
    let answers = [
        None,
        Some(Err(Error::unavailable("store is down"))),
        Some(Err(Error::not_found("unknown method"))),
        Some(Ok(stored(&order, None))),
        Some(Ok(told(&order, &[(3, json!([]))]))),
        Some(Ok(told(&order, &[(3, json!([wrapped()]))]))),
        Some(Ok(told(&order, &[(2, json!([engraved(TEXT)]))]))),
        Some(Ok(told(&order, &[(3, json!([no_text]))]))),
        Some(Ok(told(&order, &[(3, json!([engraved(" ")]))]))),
    ];
    for answer in answers {
        if let Some(answer) = answer {
            k.store_answers(&order, answer);
        }
        k.waits(&order).await;
    }

    k.store_answers(&order, Ok(told(&order, &[(3, json!([engraved(TEXT)]))])));
    k.make_due(&order).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(
        k.lines_sold(&order).await[1],
        json!({"external_ref": "ENGRAVING", "quantity": 2, "unit_price": 0,
               "description": format!("Grawerunek: {TEXT}")})
    );
}

#[tokio::test]
async fn an_order_whose_text_went_with_the_account_ends_as_one_without_an_address() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ATTENTION_SERIAL.lock().await;
    let _tombstones = ANONYMIZE_SERIAL.lock().await;
    let k = kit(&pool).await;
    let (order, user) = (uuid(), uuid());
    k.paid_lines(
        &order,
        &user,
        vec![desks(0, vec![extra("engraving", 2_500, true)])],
        None,
    )
    .await;
    let mut forgotten = engraved(TEXT);
    forgotten["text"] = Value::Null;
    k.store_answers(&order, Ok(told(&order, &[(0, json!([forgotten]))])));
    k.waits(&order).await;

    let mut conn = pool.acquire().await.unwrap();
    projection::plant_purged_user(&mut conn, &user).await.unwrap();
    drop(conn);
    k.make_due(&order).await;
    k.parks(&order).await;
    assert_eq!(k.attention(&order).await, vec!["address_purged".to_owned()]);
}

/// An older `erp` writes the job without the extras of the event.
#[tokio::test]
async fn a_job_an_older_erp_wrote_without_its_extras_parks_until_the_order_is_made_by_hand() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_lines(
        &order,
        &uuid(),
        vec![desks(0, vec![extra("engraving", 2_500, true)])],
        None,
    )
    .await;
    sqlx::query("DELETE FROM erp.order_job_extras WHERE order_id = $1")
        .bind(&order)
        .execute(&pool)
        .await
        .unwrap();
    k.store_answers(&order, Ok(told(&order, &[(0, json!([engraved(TEXT)]))])));
    let why = k.parks(&order).await;
    assert!(why.contains("14998") && why.contains("add up to 9998"), "{why}");
    assert!(why.contains(crate::worker::BY_HAND), "{why}");

    let by_hand = NewSalesOrder {
        reference: order.clone(),
        customer: "by hand".into(),
        address: address(),
        email: None,
        currency: "PLN".into(),
        lines: Vec::new(),
        company: None,
    };
    let by_hand = k.fake.create_sales_order(&by_hand).await.unwrap();
    k.retry(&order).await.unwrap();
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await, ("confirmed".into(), by_hand, None));
}

#[tokio::test]
async fn an_extra_without_an_erp_product_parks_though_it_was_free() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    let unsold = LineExtra {
        erp_ref: None,
        ..extra("wrap", 0, false)
    };
    k.paid_lines(&order, &uuid(), vec![desks(0, vec![unsold])], None).await;
    let why = k.parks(&order).await;
    assert!(why.contains("\"wrap\"") && why.contains("no ERP product"), "{why}");
}

#[tokio::test]
async fn an_order_with_an_extra_is_reflected_though_the_erp_lists_no_level_for_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = SYNC_SERIAL.lock().await;
    let k = kit(&pool).await;
    let sku = unique_ref();
    k.fake.put_product(&product(&sku, 10)).await.unwrap();
    let order = uuid();
    let mut line = desks(0, vec![extra("wrap", 900, false)]);
    line.external_ref = sku;
    k.paid_lines(&order, &uuid(), vec![line], None).await;
    k.store_answers(&order, Ok(told(&order, &[(0, json!([wrapped()]))])));
    assert!(k.run(&order).await);
    k.sync().await;
    assert!(k.reflected(&order).await);
}
