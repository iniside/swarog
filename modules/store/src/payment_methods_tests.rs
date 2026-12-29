use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use serde_json::json;
use sqlx::PgPool;
use storeapi::{CheckoutSession, Order, OrderState, Storefront};
use testdb::test_pool;
use tokio::sync::Barrier;

use super::Method;
use crate::code_with_sets::SettingSaved::{Saved, Stale};
use crate::method_change::SessionState;
use crate::order_tests::{level, line, order, user, wired, Wired};
use crate::payment_tests::session_id;
use crate::payments::{
    CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderRefund, ProviderSession,
    RefundQuery, RefundRequest, SignedWebhook, StatusQuery, VerifiedEvent, WebhookSink,
};
use crate::reconcile::queue_reconcile_on;
use crate::tests::{decl, drop_database, id_of, own_database, unique};
use crate::{FakeAction, FakeProvider, HostedPage, Service, WebhookOutcome, FAKE};

pub(crate) const PLAIN: &str = "plain";

/// The fake provider with a record of the calls it gets. As `plain` it can restrict no session.
pub(crate) struct Watched {
    fake: Arc<FakeProvider>,
    name: &'static str,
    calls: Mutex<Vec<String>>,
    /// Every new session waits here for another call before its answer is told.
    pub(crate) meet: Mutex<Option<Arc<Barrier>>>,
    /// The next call with this name waits at the barrier before the fake gets it.
    hold: Mutex<Option<(&'static str, Arc<Barrier>)>>,
    pub(crate) refuses_expiry: AtomicBool,
}

impl Watched {
    fn note(&self, call: impl Into<String>) {
        self.calls.lock().unwrap().push(call.into());
    }

    pub(crate) fn taken(&self) -> Vec<String> {
        std::mem::take(&mut *self.calls.lock().unwrap())
    }

    async fn gate(&self, call: &str) {
        self.note(call);
        let held = self.hold.lock().unwrap().take_if(|(name, _)| *name == call);
        if let Some((_, barrier)) = held {
            barrier.wait().await;
        }
    }

    pub(crate) fn hold(&self, call: &'static str) -> Arc<Barrier> {
        let barrier = Arc::new(Barrier::new(2));
        *self.hold.lock().unwrap() = Some((call, barrier.clone()));
        barrier
    }

    /// Returns once a call waits at the barrier of `hold`.
    pub(crate) async fn reached(&self) {
        while self.hold.lock().unwrap().is_some() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
}

#[async_trait]
impl PaymentProvider for Watched {
    fn name(&self) -> &str {
        self.name
    }

    fn methods(&self) -> &'static [Method] {
        if self.name == FAKE {
            self.fake.methods()
        } else {
            &[]
        }
    }

    async fn create_checkout(&self, order: &CheckoutOrder, at: SystemTime) -> Result<ProviderSession, ProviderError> {
        self.gate(&format!("create {:?}", order.method)).await;
        let made = self.fake.create_checkout(order, at).await;
        let meet = self.meet.lock().unwrap().clone();
        if let Some(meet) = meet {
            meet.wait().await;
        }
        made
    }

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError> {
        self.gate("expire").await;
        if self.refuses_expiry.load(Ordering::SeqCst) {
            return Err(ProviderError::Rejected("not now".into()));
        }
        self.fake.expire_checkout(session_id).await
    }

    fn verify_webhook(
        &self,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<Option<VerifiedEvent>, ProviderError> {
        self.fake.verify_webhook(headers, body)
    }

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        self.note("refund");
        self.fake.refund(request).await
    }

    async fn refund_part(&self, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        self.note("refund part");
        self.fake.refund_part(request).await
    }

    async fn find_refund(&self, query: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        self.note("find refund");
        self.fake.find_refund(query).await
    }

    async fn list_refunds(&self, payment_ref: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
        self.note("list refunds");
        self.fake.list_refunds(payment_ref).await
    }

    async fn status(&self, query: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        self.note("status");
        self.fake.status(query).await
    }

    async fn session_status(&self, order_id: &str, session_id: &str) -> Result<PaymentStatus, ProviderError> {
        self.note("session status");
        self.fake.session_status(order_id, session_id).await
    }

    async fn session_state(&self, order_id: &str, session_id: &str) -> SessionState {
        self.gate("session state").await;
        self.fake.session_state(order_id, session_id).await
    }

    async fn open_checkouts(&self, order_id: &str) -> Result<Option<Vec<String>>, ProviderError> {
        self.note("open checkouts");
        self.fake.open_checkouts(order_id).await
    }
}

#[derive(Default)]
struct Captured(Mutex<Vec<SignedWebhook>>);

#[async_trait]
impl WebhookSink for Captured {
    async fn deliver(&self, _: &str, hook: &SignedWebhook) -> Result<(), Error> {
        self.0.lock().unwrap().push(hook.clone());
        Ok(())
    }
}

/// A store in a database of its own, since a switch is one for the whole shop.
pub(crate) struct Kit {
    shared: PgPool,
    database: String,
    pub(crate) pool: PgPool,
    pub(crate) wired: Wired,
    pub(crate) fake: Arc<FakeProvider>,
    pub(crate) watched: Arc<Watched>,
    sent: Arc<Captured>,
}

pub(crate) struct Placed {
    pub(crate) who: Identity,
    pub(crate) id: String,
}

impl Kit {
    /// With the switch still off.
    pub(crate) async fn new() -> Option<Kit> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        // Only `migrate` runs, so the address the plane would listen at is never used.
        let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
        plane.migrate().await.unwrap();
        let wired = wired(&pool).await;
        let fake = Arc::new(FakeProvider::new(pool.clone(), b"test-secret", "http://shop.test"));
        let sent = Arc::new(Captured::default());
        fake.set_sink(sent.clone());
        let watched = watch(&wired.svc, &fake, FAKE);
        Some(Kit {
            shared,
            database,
            pool,
            wired,
            fake,
            watched,
            sent,
        })
    }

    pub(crate) async fn switched_on() -> Option<Kit> {
        let k = Kit::new().await?;
        assert_eq!(
            k.svc().save_method_choice(FAKE, 0, true, "tester").await.unwrap(),
            Saved(1)
        );
        Some(k)
    }

    pub(crate) fn svc(&self) -> &Arc<Service> {
        &self.wired.svc
    }

    pub(crate) async fn close(self) {
        drop(self.wired);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    async fn placed_for(&self, total: i64, currency: &str) -> Placed {
        let (source, sku) = (unique("f"), unique("sku-"));
        let mut product = decl(&sku, total);
        product.offer.currency = currency.into();
        self.svc().upsert_products(source.clone(), vec![product]).await.unwrap();
        self.svc()
            .set_stock(source.clone(), vec![level(&sku, 5, 1)], Vec::new())
            .await
            .unwrap();
        let id = id_of(&self.pool, &source, &sku).await;
        let who = user();
        let made = self
            .svc()
            .start_checkout(who.clone(), vec![line(&id, 1)], unique("k-"))
            .await
            .unwrap();
        assert_eq!((made.total, made.currency.as_str()), (total, currency));
        Placed { who, id: made.id }
    }

    pub(crate) async fn placed(&self) -> Placed {
        self.placed_for(5_000, "PLN").await
    }

    async fn press_at(&self, p: &Placed, provider: &str, method: Option<&str>) -> Result<CheckoutSession, Error> {
        self.svc()
            .begin_payment(
                p.who.clone(),
                p.id.clone(),
                provider.into(),
                None,
                method.map(str::to_owned),
            )
            .await
    }

    pub(crate) async fn press(&self, p: &Placed, method: Option<&str>) -> Result<CheckoutSession, Error> {
        self.press_at(p, FAKE, method).await
    }

    async fn refused(&self, p: &Placed, method: &str) -> Status {
        self.press(p, Some(method)).await.unwrap_err().status
    }

    /// The order's sessions at the fake: state and method, oldest first.
    pub(crate) async fn at_fake(&self, p: &Placed) -> Vec<(String, Option<String>)> {
        sqlx::query_as(
            "SELECT s.state, m.method FROM store.fake_sessions s \
               LEFT JOIN store.fake_session_methods m ON m.session_id = s.id \
              WHERE s.order_id = $1 ORDER BY s.created_at, s.id",
        )
        .bind(&p.id)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// The sessions the store remembers for the order with their methods.
    pub(crate) async fn kept(&self, p: &Placed) -> Vec<(String, Option<String>)> {
        sqlx::query_as(
            "SELECT session_id, method FROM store.payment_session_methods WHERE order_id = $1 ORDER BY created_at",
        )
        .bind(&p.id)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// The customer pays at the fake's page; the webhook is kept, not delivered.
    pub(crate) async fn pay(&self, session: &CheckoutSession) -> SignedWebhook {
        let id = session_id(&session.redirect_url);
        self.fake.hosted_page(&id, FakeAction::Pay).await.unwrap();
        self.sent.0.lock().unwrap().pop().expect("the paid webhook")
    }

    pub(crate) async fn deliver(&self, hook: &SignedWebhook) {
        let outcome = self
            .svc()
            .ingest_webhook(FAKE, &hook.headers, &hook.body)
            .await
            .unwrap();
        assert_eq!(outcome, WebhookOutcome::Applied);
    }

    pub(crate) async fn check_payments(&self) {
        let mut conn = self.pool.acquire().await.unwrap();
        queue_reconcile_on(&mut conn, None).await.unwrap();
        drop(conn);
        assert_eq!(self.svc().drain_payment_checks(10).await.unwrap(), 1);
    }

    pub(crate) async fn order(&self, p: &Placed) -> Order {
        order(self.svc(), &p.id).await
    }

    async fn providers(&self) -> serde_json::Value {
        let front: Arc<dyn Storefront> = self.svc().clone();
        serde_json::to_value(front.list_payment_providers().await.unwrap()).unwrap()
    }

    pub(crate) async fn rows(&self, table: &str) -> i64 {
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM store.{table}")))
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

pub(crate) fn watch(svc: &Service, fake: &Arc<FakeProvider>, name: &'static str) -> Arc<Watched> {
    let watched = Arc::new(Watched {
        fake: fake.clone(),
        name,
        calls: Mutex::default(),
        meet: Mutex::default(),
        hold: Mutex::default(),
        refuses_expiry: AtomicBool::default(),
    });
    svc.add_provider(watched.clone()).unwrap();
    watched
}

#[test]
fn a_method_takes_what_its_terms_say() {
    for (total, taken) in [(199, false), (200, true), (99_999_999, true), (100_000_000, false)] {
        assert_eq!(Method::Blik.takes("PLN", total), taken, "{total}");
    }
    assert!(!Method::Blik.takes("EUR", 5_000));
    assert!(Method::Card.takes("EUR", 1));
    for method in [Method::Card, Method::Blik] {
        assert_eq!(Method::of_word(method.word()), Some(method));
    }
    assert_eq!(Method::of_word("BLIK"), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_switch_off_every_call_and_answer_is_that_of_today() {
    let Some(k) = Kit::new().await else { return };
    assert_eq!(k.providers().await, json!([{"provider": "fake"}]));
    let by_check = k.placed().await;
    let by_webhook = k.placed().await;
    for p in [&by_check, &by_webhook] {
        let first = k.press(p, None).await.unwrap();
        assert_eq!(k.press(p, None).await.unwrap(), first);
        let answer = serde_json::to_value(&first).unwrap();
        let mut fields: Vec<&String> = answer.as_object().unwrap().keys().collect();
        fields.sort();
        assert_eq!(fields, ["expires_at", "order_id", "provider", "redirect_url"]);
        assert_eq!(k.watched.taken(), ["create None"]);

        let id = session_id(&first.redirect_url);
        let HostedPage::Page(page) = k.fake.hosted_page(&id, FakeAction::Show).await.unwrap() else {
            panic!("an open session shows its page");
        };
        assert!(!page.contains("Method"), "{page}");
        let hook = k.pay(&first).await;
        let body: serde_json::Value = serde_json::from_slice(&hook.body).unwrap();
        assert_eq!(body.get("method"), None);
        if p.id == by_webhook.id {
            k.deliver(&hook).await;
            assert_eq!(k.watched.taken(), [""; 0]);
        } else {
            k.check_payments().await;
            assert_eq!(k.watched.taken(), ["session status"]);
        }
        let paid = k.order(p).await;
        assert_eq!((paid.state, paid.paid_method), (OrderState::Paid, None));
        k.svc().reconcile_pass(10).await.unwrap();
        assert_eq!(k.watched.taken(), [""; 0]);
    }

    // A call that finds an unanswered one of the same provider asks nothing more either.
    let again = k.placed().await;
    sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')")
        .bind(&again.id)
        .execute(&k.pool)
        .await
        .unwrap();
    k.press(&again, None).await.unwrap();
    for table in [
        "payment_method_choices",
        "payment_session_methods",
        "payment_methods",
        "fake_session_methods",
        "session_takeovers",
        "payment_session_closings",
    ] {
        assert_eq!(k.rows(table).await, 0, "{table}");
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listing_offers_the_methods_only_where_the_switch_is_on() {
    let Some(k) = Kit::new().await else { return };
    watch(k.svc(), &k.fake, PLAIN);
    let with_methods = json!([
        {"provider": "fake", "methods": [
            {"method": "card"},
            {"method": "blik", "currency": "PLN", "min_total": 200, "max_total": 99_999_999},
        ]},
        {"provider": "plain"},
    ]);
    let without = json!([{"provider": "fake"}, {"provider": "plain"}]);
    assert_eq!(k.providers().await, without);
    let save = |expected, on| k.svc().save_method_choice(FAKE, expected, on, "tester");
    assert_eq!(save(3, true).await.unwrap(), Stale(0), "nothing was saved yet");
    let (a, b) = tokio::join!(save(0, true), save(0, true));
    let mut both = [a.unwrap(), b.unwrap()];
    both.sort_by_key(|s| *s == Stale(1));
    assert_eq!(both, [Saved(1), Stale(1)]);
    assert_eq!(k.providers().await, with_methods);
    assert_eq!(save(0, false).await.unwrap(), Stale(1));
    assert_eq!(save(1, false).await.unwrap(), Saved(2));
    assert_eq!(k.providers().await, without);
    for name in [PLAIN, "unknown"] {
        let e = k.svc().save_method_choice(name, 0, true, "tester").await.unwrap_err();
        assert_eq!(e.status, Status::Invalid, "{name}");
    }
    // A row for a provider that can restrict no session offers nothing.
    sqlx::query("INSERT INTO store.payment_method_choices (provider, is_on, updated_by) VALUES ('plain', true, 't')")
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(k.providers().await, without);
    let p = k.placed().await;
    let e = k.press_at(&p, PLAIN, Some("card")).await.unwrap_err();
    assert_eq!(e.status, Status::Conflict);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_method_that_is_not_offered_is_refused_before_the_provider_is_asked() {
    let Some(k) = Kit::new().await else { return };
    let fits = k.placed().await;
    assert_eq!(k.refused(&fits, "card").await, Status::Conflict, "the switch is off");
    k.svc().save_method_choice(FAKE, 0, true, "tester").await.unwrap();
    for word in ["", "BLIK", "transfer"] {
        assert_eq!(k.refused(&fits, word).await, Status::Invalid, "{word:?}");
    }
    let small = k.placed_for(199, "PLN").await;
    let large = k.placed_for(100_000_000, "PLN").await;
    let euro = k.placed_for(5_000, "EUR").await;
    for p in [&small, &large, &euro] {
        assert_eq!(k.refused(p, "blik").await, Status::Conflict);
    }
    assert_eq!(k.watched.taken(), [""; 0]);
    assert_eq!(k.rows("payment_sessions").await, 0, "a refused call claims no session");
    for p in [&small, &large, &euro] {
        k.press(p, Some("card")).await.unwrap();
    }
    k.press(&fits, Some("blik")).await.unwrap();

    k.svc().save_method_choice(FAKE, 1, false, "tester").await.unwrap();
    assert_eq!(k.refused(&fits, "blik").await, Status::Conflict, "switched off since");
    let held = k.press(&fits, None).await.unwrap();
    assert_eq!(held.method.as_deref(), Some("blik"));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_open_session_is_given_out_for_its_method_or_for_none() {
    let Some(k) = Kit::switched_on().await else { return };
    for method in ["card", "blik"] {
        let p = k.placed().await;
        let first = k.press(&p, Some(method)).await.unwrap();
        assert_eq!(first.method.as_deref(), Some(method));
        let id = session_id(&first.redirect_url);
        assert_eq!(k.kept(&p).await, [(id.clone(), Some(method.to_owned()))]);
        let HostedPage::Page(page) = k.fake.hosted_page(&id, FakeAction::Show).await.unwrap() else {
            panic!("an open session shows its page");
        };
        assert!(page.contains(&format!("<p>Method: {method}</p>")), "{page}");

        assert_eq!(k.press(&p, Some(method)).await.unwrap(), first);
        assert_eq!(k.press(&p, None).await.unwrap(), first, "without a method the open one");
        assert_eq!(k.at_fake(&p).await, [("open".to_owned(), Some(method.to_owned()))]);
    }

    let p = k.placed().await;
    let free = k.press(&p, None).await.unwrap();
    assert_eq!(free.method, None);
    assert_eq!(k.press(&p, None).await.unwrap(), free);
    assert_eq!(k.kept(&p).await, []);
    assert_eq!(k.at_fake(&p).await, [("open".to_owned(), None)]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn of_two_first_calls_at_once_a_caller_never_gets_a_session_of_another_method() {
    let Some(k) = Kit::switched_on().await else { return };
    for pair in [[Some("card"), Some("blik")], [Some("card"), None]] {
        let p = k.placed().await;
        *k.watched.meet.lock().unwrap() = Some(Arc::new(Barrier::new(2)));
        let (a, b) = tokio::join!(k.press(&p, pair[0]), k.press(&p, pair[1]));
        *k.watched.meet.lock().unwrap() = None;
        let answers = [a, b];
        let held = k.press(&p, None).await.unwrap();
        for (asked, answer) in pair.iter().zip(&answers) {
            match answer {
                Ok(session) => {
                    assert_eq!(session.redirect_url, held.redirect_url);
                    assert_eq!(session.method, held.method, "the answer names the session's method");
                    assert!(asked.is_none() || held.method.as_deref() == *asked);
                }
                Err(e) => {
                    assert_eq!(e.status, Status::Conflict);
                    assert!(!e.msg.contains("http"), "{}", e.msg);
                    assert!(asked.is_some() && held.method.as_deref() != *asked);
                }
            }
        }
        assert!(answers.iter().any(Result::is_ok));
        if pair[1].is_some() {
            assert_eq!(answers.iter().filter(|a| a.is_ok()).count(), 1);
        }

        assert_eq!(k.at_fake(&p).await.len(), 2, "both calls opened a session");
        k.svc().drain_payment_jobs(10).await.unwrap();
        let mut left = k.at_fake(&p).await;
        left.retain(|(state, _)| state == "open");
        assert_eq!(
            left,
            [("open".to_owned(), held.method.clone())],
            "the loser's is expired"
        );
        let id = session_id(&held.redirect_url);
        let kept = held.method.clone().map(|m| (id, Some(m)));
        assert_eq!(
            k.kept(&p).await,
            Vec::from_iter(kept),
            "only the recorded session has a row"
        );
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_answer_was_lost_is_expired_when_another_method_follows() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    let o = k.order(&p).await;
    sqlx::query("INSERT INTO store.payment_sessions (order_id, provider) VALUES ($1, 'fake')")
        .bind(&p.id)
        .execute(&k.pool)
        .await
        .unwrap();
    let lost = CheckoutOrder {
        order_id: p.id.clone(),
        currency: o.currency,
        amount: o.total,
        return_url: None,
        method: Some(Method::Card),
    };
    let until = SystemTime::now() + std::time::Duration::from_secs(600);
    k.fake.create_checkout(&lost, until).await.unwrap();
    k.press(&p, Some("blik")).await.unwrap();
    let open = |method: &str| ("open".to_owned(), Some(method.to_owned()));
    assert_eq!(k.at_fake(&p).await, [open("card"), open("blik")]);

    sqlx::query("UPDATE store.session_takeovers SET next_attempt_at = now()")
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(k.svc().drain_takeovers(10).await.unwrap(), 1);
    k.svc().drain_payment_jobs(10).await.unwrap();
    assert_eq!(
        k.at_fake(&p).await,
        [("expired".to_owned(), Some("card".to_owned())), open("blik")]
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paid_order_names_the_method_the_provider_told() {
    let Some(k) = Kit::switched_on().await else { return };
    for method in ["card", "blik"] {
        for by_webhook in [true, false] {
            let p = k.placed().await;
            let session = k.press(&p, Some(method)).await.unwrap();
            assert_eq!(k.order(&p).await.paid_method, None, "nothing is paid yet");
            // The choice says another word than the provider: only the provider's is told.
            sqlx::query("UPDATE store.payment_session_methods SET method = 'chosen' WHERE order_id = $1")
                .bind(&p.id)
                .execute(&k.pool)
                .await
                .unwrap();
            let hook = k.pay(&session).await;
            if by_webhook {
                k.deliver(&hook).await;
            } else {
                k.check_payments().await;
            }
            let paid = k.order(&p).await;
            assert_eq!(paid.state, OrderState::Paid);
            assert_eq!(paid.paid_provider.as_deref(), Some(FAKE));
            assert_eq!(paid.paid_method.as_deref(), Some(method), "by webhook: {by_webhook}");
        }
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spent_session_is_replaced_for_any_method() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    let first = k.press(&p, Some("blik")).await.unwrap();
    sqlx::query("UPDATE store.fake_sessions SET amount = amount + 1 WHERE order_id = $1")
        .bind(&p.id)
        .execute(&k.pool)
        .await
        .unwrap();
    k.deliver(&k.pay(&first).await).await;
    let wrong = k.order(&p).await;
    assert_eq!((wrong.state, wrong.paid_method), (OrderState::Pending, None));

    let second = k.press(&p, Some("card")).await.unwrap();
    assert_ne!(second.redirect_url, first.redirect_url);
    assert_eq!(second.method.as_deref(), Some("card"));
    let ids = [&first, &second].map(|s| session_id(&s.redirect_url));
    let methods = ["blik", "card"].map(|m| Some(m.to_owned()));
    assert_eq!(k.kept(&p).await, Vec::from_iter(ids.into_iter().zip(methods)));
    k.deliver(&k.pay(&second).await).await;
    let paid = k.order(&p).await;
    assert_eq!(
        (paid.state, paid.paid_method.as_deref()),
        (OrderState::Paid, Some("card"))
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fake_tells_the_method_under_its_signature_and_an_unknown_word_loses_no_payment() {
    let Some(k) = Kit::switched_on().await else { return };
    let p = k.placed().await;
    let session = k.press(&p, Some("blik")).await.unwrap();
    let hook = k.pay(&session).await;
    let mut body: serde_json::Value = serde_json::from_slice(&hook.body).unwrap();
    assert_eq!(body["method"], "blik");
    body["method"] = json!("wallet");
    let changed = serde_json::to_vec(&body).unwrap();
    let e = k.svc().ingest_webhook(FAKE, &hook.headers, &changed).await.unwrap_err();
    assert_eq!(e.status, Status::Invalid, "the method is signed");
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    k.deliver(&k.fake.sign(&changed, now).unwrap()).await;
    let paid = k.order(&p).await;
    assert_eq!((paid.state, paid.paid_method), (OrderState::Paid, None));
    k.close().await;
}
