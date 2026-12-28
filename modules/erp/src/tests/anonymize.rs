//! A user deleted while the order job is inside the ERP's create.

use std::future::Future;
use std::pin::Pin;

use tokio::sync::Notify;

use super::odoo::anonymized;
use super::*;
use crate::adapter::ANONYMIZED_NAME;

/// The fake ERP whose create waits for `go` before it writes the record, and then for `answer`.
struct PausedCreate {
    fake: FakeErp,
    entered: Notify,
    go: Notify,
    created: Notify,
    answer: Notify,
    lose_answer: bool,
}

impl PausedCreate {
    fn new(pool: &PgPool, lose_answer: bool) -> PausedCreate {
        PausedCreate {
            fake: FakeErp::new(pool.clone()),
            entered: Notify::new(),
            go: Notify::new(),
            created: Notify::new(),
            answer: Notify::new(),
            lose_answer,
        }
    }

    fn let_through(&self) {
        self.go.notify_one();
        self.answer.notify_one();
    }
}

#[async_trait]
impl ErpAdapter for PausedCreate {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.fake.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, order: &NewSalesOrder) -> Result<String, ErpError> {
        self.entered.notify_one();
        self.go.notified().await;
        let id = self.fake.create_sales_order(order).await?;
        self.created.notify_one();
        self.answer.notified().await;
        if self.lose_answer {
            return Err(ErpError::Unavailable("connection reset".into()));
        }
        Ok(id)
    }
    async fn confirm_sales_order(&self, id: &str) -> Result<(), ErpError> {
        self.fake.confirm_sales_order(id).await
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
}

type Run<'a> = Pin<Box<dyn Future<Output = Result<(), Error>> + Send + 'a>>;

/// Drives `run` until `point`; it then stands still until it is awaited again.
async fn drive_to(run: &mut Run<'_>, point: &Notify) {
    tokio::select! {
        _ = run.as_mut() => panic!("the order job ended before the pause"),
        _ = point.notified() => {}
    }
}

struct Case {
    k: Kit,
    order: String,
    user: String,
    job: crate::worker::ClaimedJob,
}

impl Case {
    async fn new(pool: &PgPool) -> Case {
        let k = kit(pool).await;
        let (order, user) = (uuid(), uuid());
        k.paid_for(&order, &user, &unique_ref(), 1).await;
        k.set_contact(&order, Some("jan@x.io"));
        let job = k.svc.claim_job(Some(&order)).await.unwrap().unwrap();
        Case { k, order, user, job }
    }

    fn start<'a>(&'a self, erp: &'a PausedCreate) -> Run<'a> {
        Box::pin(self.k.svc.run_job(erp, &self.job))
    }

    async fn delete_user(&self) {
        let mut conn = self.k.pool.acquire().await.unwrap();
        projection::plant_purged_user(&mut conn, &self.user).await.unwrap();
    }

    async fn drain(&self) {
        self.k.svc.drain_anonymize(10_000).await.unwrap();
    }

    async fn done(&self) -> bool {
        anonymized(&self.k.pool, &self.user).await
    }

    /// Lets ten minutes pass for this user's job and tombstone.
    async fn ten_minutes(&self) {
        sqlx::query(
            "WITH j AS (UPDATE erp.order_jobs SET updated_at = updated_at - interval '10 minutes' WHERE order_id = $1) \
             UPDATE erp.purged_users SET anonymized_at = anonymized_at - interval '10 minutes' WHERE user_id = $2",
        )
        .bind(&self.order)
        .bind(&self.user)
        .execute(&self.k.pool)
        .await
        .unwrap();
    }

    async fn records(&self) -> Vec<(String, Option<String>)> {
        sqlx::query_as(
            "SELECT address->>'recipient', address->>'email' FROM erp.fake_sales_orders WHERE reference = $1",
        )
        .bind(&self.order)
        .fetch_all(&self.k.pool)
        .await
        .unwrap()
    }

    async fn assert_kept(&self) {
        assert_eq!(
            self.records().await,
            vec![("Jan".to_owned(), Some("jan@x.io".to_owned()))]
        );
    }

    async fn assert_ends_anonymized(&self) {
        self.ten_minutes().await;
        self.drain().await;
        assert!(self.done().await);
        assert_eq!(self.records().await, vec![(ANONYMIZED_NAME.to_owned(), None)]);
    }
}

#[tokio::test]
async fn a_user_deleted_during_the_create_is_anonymized_after_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let c = Case::new(&pool).await;
    let erp = PausedCreate::new(&pool, false);
    let mut run = c.start(&erp);
    drive_to(&mut run, &erp.entered).await;
    c.delete_user().await;
    c.drain().await;
    assert!(!c.done().await, "a create is running");

    erp.let_through();
    run.await.unwrap();
    assert_eq!(c.k.job(&c.order).await.0, "confirmed");
    c.assert_kept().await;
    c.assert_ends_anonymized().await;

    let at = "SELECT anonymized_at::text FROM erp.purged_users WHERE user_id = $1";
    let first: String = sqlx::query_scalar(at).bind(&c.user).fetch_one(&pool).await.unwrap();
    c.drain().await;
    let second: String = sqlx::query_scalar(at).bind(&c.user).fetch_one(&pool).await.unwrap();
    assert_eq!(first, second, "a settled user is not taken again");
}

#[tokio::test]
async fn a_record_created_after_the_anonymize_job_finished_reopens_it() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let c = Case::new(&pool).await;
    let erp = PausedCreate::new(&pool, false);
    let mut run = c.start(&erp);
    drive_to(&mut run, &erp.entered).await;
    c.delete_user().await;
    c.ten_minutes().await;
    c.drain().await;
    assert!(c.done().await, "the job finished with no record to find");
    assert!(c.records().await.is_empty());

    erp.let_through();
    run.await.unwrap();
    c.assert_kept().await;
    c.assert_ends_anonymized().await;
}

#[tokio::test]
async fn a_create_whose_answer_is_lost_is_anonymized() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let c = Case::new(&pool).await;
    let erp = PausedCreate::new(&pool, true);
    let mut run = c.start(&erp);
    drive_to(&mut run, &erp.entered).await;
    c.delete_user().await;
    c.drain().await;
    erp.let_through();
    run.await.unwrap();
    assert_eq!(c.k.job(&c.order).await.0, "pending");
    c.assert_kept().await;
    c.assert_ends_anonymized().await;
}

/// The ERP goes on with a request nobody waits for any more.
#[tokio::test]
async fn a_record_the_erp_writes_after_the_call_ended_is_anonymized() {
    let Some(pool) = test_pool().await else { return };
    let _attention = ATTENTION_SERIAL.lock().await;
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let c = Case::new(&pool).await;
    assert_eq!(
        c.k.svc
            .process_job(&CreateTimesOut(FakeErp::new(pool.clone())), &c.job)
            .await,
        Outcome::Retry("timed out".into())
    );
    c.k.svc
        .record_job(&c.job, Outcome::Retry("timed out".into()))
        .await
        .unwrap();
    c.delete_user().await;
    c.k.make_due(&c.order).await;
    assert!(c.k.run(&c.order).await);
    assert_eq!(c.k.job(&c.order).await.0, "parked");
    c.drain().await;
    assert!(!c.done().await, "the ERP may still be writing the record");

    c.k.fake
        .create_sales_order(&NewSalesOrder {
            reference: c.order.clone(),
            customer: c.user.clone(),
            address: address(),
            email: Some("jan@x.io".into()),
            currency: "PLN".into(),
            lines: Vec::new(),
            company: None,
        })
        .await
        .unwrap();
    c.assert_ends_anonymized().await;
}

#[tokio::test]
async fn a_worker_that_dies_after_the_create_leaves_no_personal_data() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    for finished_before in [false, true] {
        let c = Case::new(&pool).await;
        let erp = PausedCreate::new(&pool, false);
        let mut run = c.start(&erp);
        drive_to(&mut run, &erp.entered).await;
        c.delete_user().await;
        if finished_before {
            c.ten_minutes().await;
        }
        c.drain().await;
        assert_eq!(c.done().await, finished_before);

        erp.go.notify_one();
        drive_to(&mut run, &erp.created).await;
        drop(run);
        c.assert_kept().await;
        if finished_before {
            c.k.make_due(&c.order).await;
            assert!(c.k.run(&c.order).await, "the lease ran out");
            assert_eq!(c.k.job(&c.order).await.0, "confirmed");
        }
        c.assert_ends_anonymized().await;
    }
}

#[tokio::test]
async fn a_stalled_worker_that_creates_after_its_job_was_parked_is_followed_by_a_pass() {
    let Some(pool) = test_pool().await else { return };
    let _attention = ATTENTION_SERIAL.lock().await;
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let c = Case::new(&pool).await;
    let erp = PausedCreate::new(&pool, false);
    let mut run = c.start(&erp);
    drive_to(&mut run, &erp.entered).await;
    c.delete_user().await;
    c.k.make_due(&c.order).await;
    assert!(c.k.run(&c.order).await, "another worker takes the job over");
    assert_eq!(c.k.job(&c.order).await.0, "parked");
    c.ten_minutes().await;
    c.drain().await;
    assert!(c.done().await);

    erp.let_through();
    run.await.unwrap();
    assert_eq!(
        c.k.job(&c.order).await.0,
        "parked",
        "the stalled run records no outcome"
    );
    c.assert_kept().await;
    c.assert_ends_anonymized().await;
}

#[tokio::test]
async fn a_job_still_running_holds_up_no_settled_one_and_gets_its_own_pass() {
    let Some(pool) = test_pool().await else { return };
    let _serial = ANONYMIZE_SERIAL.lock().await;
    let settled = Case::new(&pool).await;
    assert!(settled
        .k
        .svc
        .run_job(settled.k.svc.adapter(), &settled.job)
        .await
        .is_ok());
    settled.ten_minutes().await;

    let mut running = Case::new(&pool).await;
    sqlx::query("UPDATE erp.order_jobs SET user_id = $2 WHERE order_id = $1")
        .bind(&running.order)
        .bind(&settled.user)
        .execute(&pool)
        .await
        .unwrap();
    running.user = settled.user.clone();
    running.job.user_id = settled.user.clone();
    let erp = PausedCreate::new(&pool, false);
    let mut run = running.start(&erp);
    drive_to(&mut run, &erp.entered).await;
    settled.delete_user().await;
    settled.drain().await;
    assert!(settled.done().await, "the settled job is enough for a pass");
    assert_eq!(settled.records().await, vec![(ANONYMIZED_NAME.to_owned(), None)]);

    erp.let_through();
    run.await.unwrap();
    running.drain().await;
    running.assert_kept().await;
    running.assert_ends_anonymized().await;
}

/// The fake ERP whose create times out with nothing written yet.
struct CreateTimesOut(FakeErp);

#[async_trait]
impl ErpAdapter for CreateTimesOut {
    async fn find_sales_order(&self, reference: &str) -> Result<Option<SalesOrder>, ErpError> {
        self.0.find_sales_order(reference).await
    }
    async fn create_sales_order(&self, _: &NewSalesOrder) -> Result<String, ErpError> {
        Err(ErpError::Unavailable("timed out".into()))
    }
    async fn confirm_sales_order(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
    async fn cancel_sales_order(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
    async fn list_products(&self) -> Result<Vec<ErpProduct>, ErpError> {
        unreachable!()
    }
    async fn done_pickings(&self) -> Result<Vec<DonePicking>, ErpError> {
        unreachable!()
    }
    async fn anonymize_customer(&self, _: &str) -> Result<(), ErpError> {
        unreachable!()
    }
}
