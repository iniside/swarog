//! The order of a company: what the ERP gets of it, and when it waits.

use serde_json::{json, Value};
use storeapi::{Order, OrderCompany, OrderCompanyAddress, ReceivedProduct};
use storeevents::Delivery;

use super::*;
use crate::odoo::double::OdooDouble;

const COMPANY: &str = "company-1";

/// What `find_order` answers for an order; one not here is unknown to the store.
#[derive(Default)]
pub(super) struct FakeOrders {
    found: Mutex<HashMap<String, Result<Order, Error>>>,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Orders for FakeOrders {
    async fn order_owner(&self, _: String) -> Result<Option<String>, Error> {
        unreachable!("erp does not ask this")
    }

    async fn find_order(&self, order_id: String) -> Result<Option<Order>, Error> {
        self.asked.lock().unwrap().push(order_id.clone());
        self.found.lock().unwrap().get(&order_id).cloned().transpose()
    }

    async fn received_products(&self, _: String, _: Vec<String>) -> Result<Vec<ReceivedProduct>, Error> {
        unreachable!("erp does not ask this")
    }

    async fn family_product_ids(&self, _: String) -> Result<Vec<String>, Error> {
        unreachable!("erp does not ask this")
    }
}

fn bistro() -> OrderCompany {
    OrderCompany {
        id: COMPANY.into(),
        name: "Bistro".into(),
        tax_number: "5260250274".into(),
        address: OrderCompanyAddress {
            line1: "ul. Krucza 5".into(),
            line2: String::new(),
            postal_code: "00-525".into(),
            city: "Warszawa".into(),
            country: "PL".into(),
        },
    }
}

/// The order as the store answers it, for `company`.
pub(super) fn stored(order_id: &str, company: Option<OrderCompany>) -> Order {
    let order = json!({
        "id": order_id, "user_id": "u", "source": "erp", "state": "paid", "currency": "PLN", "total": 11_898,
        "lines": [], "attention": [], "created_at": "2026-12-20T00:00:00Z",
    });
    Order {
        company,
        ..serde_json::from_value(order).unwrap()
    }
}

impl Kit {
    /// Two desks at 49.99 and a courier at 19.00, paid for `COMPANY`, with an address to send them to.
    async fn paid_for_company(&self, order_id: &str, user_id: &str) {
        let e = OrderPaid {
            order_id: order_id.into(),
            user_id: user_id.into(),
            currency: "PLN".into(),
            total: 11_898,
            lines: lines(projection::SOURCE),
            delivery: Some(Delivery {
                key: "courier".into(),
                title: "Kurier".into(),
                price: 1_900,
                erp_ref: Some("DELIVERY".into()),
            }),
            company_id: Some(COMPANY.into()),
        };
        let mut conn = self.pool.acquire().await.unwrap();
        for _ in 0..2 {
            projection::on_order_paid(&mut conn, &e).await.unwrap();
        }
        self.set_contact(order_id, Some("jan@x.io"));
    }

    pub(super) fn store_answers(&self, order_id: &str, answer: Result<Order, Error>) {
        self.orders.found.lock().unwrap().insert(order_id.into(), answer);
    }

    pub(super) fn asked(&self, order_id: &str) -> usize {
        let asked = self.orders.asked.lock().unwrap();
        asked.iter().filter(|id| *id == order_id).count()
    }

    /// The company, the lines and the recipient of the one sales order.
    async fn sold_to(&self, order_id: &str) -> (Value, Value, String) {
        let (company, lines, recipient): (Option<String>, String, String) = sqlx::query_as(
            "SELECT (to_jsonb(c) - 'sales_order_id')::text, o.lines::text, o.address->>'recipient' \
               FROM erp.fake_sales_orders o LEFT JOIN erp.fake_sales_order_companies c ON c.sales_order_id = o.id \
              WHERE o.reference = $1",
        )
        .bind(order_id)
        .fetch_one(&self.pool)
        .await
        .unwrap();
        let company = company.map_or(Value::Null, |c| serde_json::from_str(&c).unwrap());
        (company, serde_json::from_str(&lines).unwrap(), recipient)
    }
}

fn on_the_sales_order() -> Value {
    json!({
        "company_id": COMPANY, "name": "Bistro", "tax_number": "5260250274",
        "address": {"line1": "ul. Krucza 5", "line2": "", "postal_code": "00-525", "city": "Warszawa", "country": "PL"},
    })
}

#[tokio::test]
async fn the_sales_order_of_a_company_names_it_at_the_paid_prices_and_keeps_it_without_the_buyer() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let k = kit(&pool).await;
    let (order, user) = (uuid(), uuid());
    k.paid_for_company(&order, &user).await;
    k.store_answers(&order, Ok(stored(&order, Some(bistro()))));
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    let paid = json!([
        {"external_ref": "DESK-1", "quantity": 2, "unit_price": 4_999},
        {"external_ref": "DELIVERY", "quantity": 1, "unit_price": 1_900},
    ]);
    assert_eq!(k.sold_to(&order).await, (on_the_sales_order(), paid, "Jan".into()));

    let mut conn = pool.acquire().await.unwrap();
    projection::plant_purged_user(&mut conn, &user).await.unwrap();
    drop(conn);
    k.fake.anonymize_customer(&user).await.unwrap();
    let (company, _, recipient) = k.sold_to(&order).await;
    assert_eq!(recipient, crate::adapter::ANONYMIZED_NAME);
    assert_eq!(company, on_the_sales_order());
}

#[tokio::test]
async fn an_order_without_a_company_is_sold_without_asking_the_store() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid(&order).await;
    k.set_address(&order);
    k.store_answers(&order, Err(Error::unavailable("store is down")));
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(k.asked(&order), 0);
    assert_eq!(k.sold_to(&order).await.0, Value::Null);
}

#[tokio::test]
async fn an_order_for_a_company_waits_until_the_store_names_it() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_for_company(&order, &uuid()).await;
    let other = OrderCompany {
        id: "company-2".into(),
        ..bistro()
    };
    let answers = [
        None,
        Some(Err(Error::unavailable("store is down"))),
        Some(Err(Error::not_found("unknown method"))),
        Some(Err(Error::invalid("refused"))),
        Some(Ok(stored(&order, None))),
        Some(Ok(stored(&order, Some(other)))),
    ];
    for (at, answer) in answers.into_iter().enumerate() {
        if let Some(answer) = answer {
            k.store_answers(&order, answer);
        }
        k.make_due(&order).await;
        assert!(k.run(&order).await);
        let (state, _, why) = k.job(&order).await;
        assert_eq!(state, "pending", "answer {at}");
        assert!(why.unwrap().starts_with("waiting for the company"), "answer {at}");
        assert!(k.sales_orders(&order).await.is_empty(), "answer {at}");
        assert_eq!(k.asked(&order), at + 1);
    }

    k.store_answers(&order, Ok(stored(&order, Some(bistro()))));
    k.make_due(&order).await;
    assert!(k.run(&order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(k.sold_to(&order).await.0, on_the_sales_order());
}

#[tokio::test]
async fn odoo_parks_an_order_for_a_company_and_writes_nothing() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let order = uuid();
    k.paid_for_company(&order, &uuid()).await;
    k.store_answers(&order, Ok(stored(&order, Some(bistro()))));
    let odoo = OdooDouble::start().await;
    odoo.reply("sale.order", "search_read", 200, json!([]));
    assert!(k.run_with(&odoo.odoo(), &order).await);
    let (state, _, why) = k.job(&order).await;
    assert_eq!(state, "parked");
    let why = why.unwrap();
    assert!(why.contains(COMPANY) && why.contains("not sent to Odoo"), "{why}");
    assert_eq!(odoo.seen().len(), 1, "only the search");
    assert_eq!(k.attention(&order).await, Vec::<String>::new());
}
