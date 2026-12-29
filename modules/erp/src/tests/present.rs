//! An order that is a present: what the ERP gets of it, and what a deletion of the buyer leaves there.

use serde_json::{json, Value};
use shippingapi::Present;

use super::extras::engraved_order;
use super::odoo::anonymized;
use super::*;
use crate::adapter::ANONYMIZED_NAME;

type Failure = Mutex<Option<ErpError>>;

/// The fake ERP where shipping changes its answer while the sales order is made, and where telling the present or
/// clearing the texts fails once.
struct Scripted {
    fake: FakeErp,
    changes_to: Option<(Arc<FakeShipments>, OrderAddress)>,
    note_fails: Failure,
    clear_fails: Failure,
}

impl Scripted {
    fn new(pool: &PgPool) -> Scripted {
        Scripted {
            fake: FakeErp::new(pool.clone()),
            changes_to: None,
            note_fails: Mutex::default(),
            clear_fails: Mutex::default(),
        }
    }
}

#[async_trait]
impl ErpAdapter for Scripted {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.fake.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        if let Some((shipments, to)) = &self.changes_to {
            let mut answers = shipments.addresses.lock().unwrap();
            answers.insert(order.reference.clone(), to.clone());
        }
        self.fake.create_sales_order(order).await
    }
    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.confirm_sales_order(id).await
    }
    async fn note_present(&self, id: &str, present: &Present) -> Result<(), ErpError> {
        let failure = self.note_fails.lock().unwrap().take();
        match failure {
            Some(e) => Err(e),
            None => self.fake.note_present(id, present).await,
        }
    }
    async fn cancel_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.cancel_sales_order(id).await
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        self.fake.list_products().await
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        self.fake.done_pickings().await
    }
    async fn anonymize_customer(&self, customer: &str) -> Result<(), ErpError> {
        self.fake.anonymize_customer(customer).await
    }
    async fn clear_order_texts(&self, references: &[String], text_refs: &[String]) -> Result<(), ErpError> {
        let failure = self.clear_fails.lock().unwrap().take();
        match failure {
            Some(e) => Err(e),
            None => self.fake.clear_order_texts(references, text_refs).await,
        }
    }
}

fn to(recipient: &str, message: Option<&str>) -> OrderAddress {
    OrderAddress {
        address: Address {
            recipient: recipient.into(),
            ..address()
        },
        email: Some("jan@x.io".into()),
        present: message.map(|message| Present {
            message: message.into(),
            wished_day: Some("2027-01-15".into()),
            hide_prices: true,
        }),
    }
}

fn unavailable() -> Failure {
    Mutex::new(Some(ErpError::Unavailable("the ERP is down".into())))
}

impl Kit {
    fn send_to(&self, order_id: &str, to: OrderAddress) {
        self.shipments.addresses.lock().unwrap().insert(order_id.into(), to);
    }

    /// The address with the present, and the lines, as the fake ERP holds them.
    async fn address_and_lines(&self, order_id: &str) -> (Value, Value) {
        sqlx::query_as("SELECT address, lines FROM erp.fake_sales_orders WHERE reference = $1")
            .bind(order_id)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn delete_user(&self, user: &str) {
        let mut conn = self.pool.acquire().await.unwrap();
        projection::plant_purged_user(&mut conn, user).await.unwrap();
    }
}

fn held(recipient: &str, message: &str) -> Value {
    json!({
        "recipient": recipient, "line1": "ul. Prosta 1", "line2": "", "postal_code": "00-001", "city": "Warszawa",
        "country": "PL", "phone": "",
        "present": {"message": message, "wished_day": "2027-01-15", "hide_prices": true},
    })
}

#[tokio::test]
async fn a_present_reaches_the_erp_as_read_at_one_moment_and_without_the_email_of_the_buyer() {
    let Some(pool) = test_pool().await else { return };
    let k = kit(&pool).await;
    let (order, plain) = (uuid(), uuid());
    k.paid(&order).await;
    k.send_to(&order, to("Ola", Some("Hi")));
    let erp = Scripted {
        changes_to: Some((k.shipments.clone(), to("Ewa", Some("Bye")))),
        ..Scripted::new(&pool)
    };
    assert!(k.run_with(&erp, &order).await);
    assert_eq!(k.job(&order).await.0, "confirmed");
    assert_eq!(k.address_and_lines(&order).await.0, held("Ola", "Hi"));

    k.paid(&plain).await;
    k.send_to(&plain, to("Jan", None));
    let never_told = Scripted {
        note_fails: unavailable(),
        ..Scripted::new(&pool)
    };
    assert!(k.run_with(&never_told, &plain).await);
    assert_eq!(k.job(&plain).await.0, "confirmed");
    let mut ordinary = held("Jan", "");
    ordinary.as_object_mut().unwrap().remove("present");
    ordinary["email"] = json!("jan@x.io");
    assert_eq!(k.address_and_lines(&plain).await.0, ordinary);
}

#[tokio::test]
async fn an_order_is_confirmed_only_once_the_erp_knows_the_present() {
    let Some(pool) = test_pool().await else { return };
    let _tombstones = ANONYMIZE_SERIAL.lock().await;
    let k = kit(&pool).await;
    for deleted_meanwhile in [false, true] {
        let (order, user) = (uuid(), uuid());
        k.paid_for(&order, &user, &unique_ref(), 1).await;
        k.send_to(&order, to("Ola", Some("Hi")));
        let erp = Scripted {
            note_fails: unavailable(),
            ..Scripted::new(&pool)
        };
        assert!(k.run_with(&erp, &order).await);
        let (state, _, why) = k.job(&order).await;
        assert_eq!((state.as_str(), why.as_deref()), ("pending", Some("the ERP is down")));
        assert_eq!(k.sales_orders(&order).await[0].1, "sale");

        if deleted_meanwhile {
            k.delete_user(&user).await;
        }
        k.make_due(&order).await;
        assert!(k.run_with(&erp, &order).await);
        assert_eq!(k.job(&order).await.0, "confirmed");
        assert_eq!(k.sales_orders(&order).await.len(), 1);
        let told = k.address_and_lines(&order).await.0.get("present").is_some();
        assert_eq!(told, !deleted_meanwhile, "nothing more is written of a deleted buyer");
    }
}

/// The tombstone alone, which is all there is with `ERP_ANONYMIZE_ON_DELETE` off, clears nothing.
#[tokio::test]
async fn a_deletion_clears_the_present_and_the_texts_and_a_refusal_keeps_only_them() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let k = kit(&pool).await;
    for failure in [
        None,
        Some(ErpError::Rejected("locked".into())),
        Some(ErpError::Unavailable("the ERP is down".into())),
    ] {
        let (order, user) = (uuid(), uuid());
        engraved_order(&k, &order, &user).await;
        k.send_to(&order, to("Ola", Some("Hi")));
        assert!(k.run(&order).await);
        k.delete_user(&user).await;
        sqlx::query("UPDATE erp.order_jobs SET updated_at = updated_at - interval '10 minutes' WHERE order_id = $1")
            .bind(&order)
            .execute(&pool)
            .await
            .unwrap();
        let (address, lines) = k.address_and_lines(&order).await;
        assert_eq!(address, held("Ola", "Hi"));
        assert!(lines[1]["description"].is_string(), "{lines}");

        let svc = Service::new(pool.clone());
        let erp = Scripted {
            clear_fails: Mutex::new(failure.clone()),
            ..Scripted::new(&pool)
        };
        let _ = svc.adapter.set(Arc::new(erp));
        svc.drain_anonymize(10_000).await.unwrap();
        let (address, left) = k.address_and_lines(&order).await;
        assert_eq!(address["recipient"], ANONYMIZED_NAME);
        assert_eq!(address.get("present"), None);
        let mut cleared = lines.clone();
        cleared[1].as_object_mut().unwrap().remove("description");
        assert_eq!(left, if failure.is_none() { cleared.clone() } else { lines });

        let again = matches!(failure, Some(ErpError::Unavailable(_)));
        assert_eq!(anonymized(&pool, &user).await, !again, "{failure:?}");
        if again {
            sqlx::query("UPDATE erp.anonymize_attempts SET next_attempt_at = now() WHERE user_id = $1")
                .bind(&user)
                .execute(&pool)
                .await
                .unwrap();
            svc.drain_anonymize(10_000).await.unwrap();
            assert!(anonymized(&pool, &user).await);
            assert_eq!(k.address_and_lines(&order).await.1, cleared);
        }
    }
}
