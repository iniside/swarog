use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::Identity;
use sqlx::{Connection, PgPool};
use storeapi::{
    MismatchState, MismatchedPayment, Order, OrderProblems, OrderState, ProblemAnswer, ProblemChoice, ProblemRefusal,
    StockDecision,
};
use storeevents::RefundReason;
use testdb::test_pool;

use super::CHOOSE_FOR_SHORT_SQL;
use crate::order_read::load_order_on;
use crate::order_tests::{fed_product, level, line, order, payment, user, wired, Wired};
use crate::orders::cancel_expired_on;
use crate::partial_refunds::PartialRefundRequest;
use crate::payments::{
    CheckoutOrder, PaymentProvider, PaymentStatus, ProviderError, ProviderSession, RefundRequest, StatusQuery,
    VerifiedEvent,
};
use crate::tests::{drop_database, own_database, unique};
use crate::{PaidOutcome, Service, VerifiedPayment, VerifiedReversal};

const BANK: &str = "bank";

/// Gives back what it is asked to, unless told to refuse.
#[derive(Default)]
struct Bank {
    refuses: AtomicBool,
    returned: Mutex<HashSet<String>>,
}

#[async_trait]
impl PaymentProvider for Bank {
    fn name(&self) -> &str {
        BANK
    }

    async fn create_checkout(&self, _: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Err(ProviderError::Unavailable("no checkout".into()))
    }

    async fn expire_checkout(&self, _: &str) -> Result<(), ProviderError> {
        Ok(())
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("unsigned".into()))
    }

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        if self.refuses.load(Ordering::SeqCst) {
            return Err(ProviderError::Rejected("the account is closed".into()));
        }
        assert!(
            self.returned.lock().unwrap().insert(request.payment_ref.clone()),
            "one refund per payment"
        );
        Ok("re".into())
    }

    async fn status(&self, query: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        let payment_ref = query.payment_ref.clone().unwrap_or_default();
        if !self.returned.lock().unwrap().contains(&payment_ref) {
            return Ok(PaymentStatus::Open);
        }
        Ok(PaymentStatus::Reversed(VerifiedReversal {
            order_id: query.order_id.clone(),
            provider: BANK.into(),
            payment_ref,
            reversal_ref: "re".into(),
            reason: RefundReason::Refund,
        }))
    }

    async fn session_status(&self, order_id: &str, _: &str) -> Result<PaymentStatus, ProviderError> {
        let query = StatusQuery {
            order_id: order_id.to_owned(),
            payment_ref: None,
        };
        self.status(&query).await
    }
}

struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    wired: Wired,
    bank: Arc<Bank>,
}

impl Kit {
    async fn new() -> Option<Kit> {
        let shared = test_pool().await?;
        let (database, pool) = own_database(&shared).await;
        // Only `migrate` runs, so the address the plane would listen at is never used.
        let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn().to_string()).unwrap();
        plane.migrate().await.unwrap();
        let wired = wired(&pool).await;
        let bank = Arc::new(Bank::default());
        wired.svc.add_provider(bank.clone()).unwrap();
        Some(Kit {
            shared,
            database,
            pool,
            wired,
            bank,
        })
    }

    fn svc(&self) -> &Arc<Service> {
        &self.wired.svc
    }

    async fn close(self) {
        drop(self.wired);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    async fn pending(&self) -> Bought {
        let source = unique("f");
        let (product, sku) = fed_product(self.svc(), &self.pool, &source, 5).await;
        let who = user();
        let placed = self
            .svc()
            .start_checkout(who.clone(), vec![line(&product, 1)], unique("k-"))
            .await
            .unwrap();
        Bought {
            fact: VerifiedPayment {
                provider: BANK.into(),
                ..payment(&placed)
            },
            id: placed.id,
            who,
            source,
            sku,
        }
    }

    async fn paid(&self) -> Bought {
        let b = self.pending().await;
        self.pay(&b).await;
        b
    }

    async fn pay(&self, b: &Bought) {
        assert_eq!(self.svc().mark_paid(b.fact.clone()).await.unwrap(), PaidOutcome::Paid);
    }

    async fn run_out(&self, b: &Bought) {
        self.svc()
            .set_stock(b.source.clone(), vec![level(&b.sku, 0, 2)], Vec::new())
            .await
            .unwrap();
    }

    async fn short(&self) -> Bought {
        let b = self.paid().await;
        self.run_out(&b).await;
        b
    }

    async fn mismatch(&self, b: &Bought, amount: i64) -> VerifiedPayment {
        let wrong = VerifiedPayment {
            payment_ref: unique("wrong-"),
            amount,
            currency: "EUR".into(),
            ..b.fact.clone()
        };
        assert_eq!(
            self.svc().mark_paid(wrong.clone()).await.unwrap(),
            PaidOutcome::Mismatch
        );
        wrong
    }

    async fn choose(&self, b: &Bought, choice: ProblemChoice) -> ProblemAnswer {
        self.choose_as(&b.who, &b.id, choice).await
    }

    async fn choose_as(&self, who: &Identity, order_id: &str, choice: ProblemChoice) -> ProblemAnswer {
        let problems: Arc<dyn OrderProblems> = self.svc().clone();
        problems
            .choose_on_problem(who.user_id().unwrap().into(), order_id.into(), choice)
            .await
            .unwrap()
    }

    async fn accepted(&self, b: &Bought, choice: ProblemChoice) -> Order {
        match self.choose(b, choice).await {
            ProblemAnswer::Accepted(order) => *order,
            other => panic!("{choice:?} was not accepted: {other:?}"),
        }
    }

    async fn refused(&self, b: &Bought, choice: ProblemChoice, why: ProblemRefusal) {
        assert_eq!(self.choose(b, choice).await, ProblemAnswer::Refused(why), "{choice:?}");
    }

    async fn read(&self, b: &Bought) -> Order {
        order(self.svc(), &b.id).await
    }

    /// The payment, id and state of every refund job of the order.
    async fn jobs(&self, b: &Bought) -> Vec<(String, String, String)> {
        sqlx::query_as(
            "SELECT ref, id, state FROM store.payment_jobs WHERE kind = 'refund' AND order_id = $1 ORDER BY ref",
        )
        .bind(&b.id)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn job_states(&self, b: &Bought) -> Vec<(String, String)> {
        let jobs = self.jobs(b).await;
        jobs.into_iter().map(|(payment, _, state)| (payment, state)).collect()
    }

    async fn auto_refund(&self) -> u64 {
        let after = Some(Duration::from_secs(3600));
        self.svc().request_auto_refunds_after(after).await.unwrap()
    }

    async fn short_for_hours(&self, b: &Bought, hours: i32) {
        let done = sqlx::query(
            "UPDATE store.order_attention SET since = now() - make_interval(hours => $2) \
              WHERE order_id = $1 AND reason = 'out_of_stock'",
        )
        .bind(&b.id)
        .bind(hours)
        .execute(&self.pool)
        .await
        .unwrap();
        assert_eq!(done.rows_affected(), 1);
    }
}

struct Bought {
    id: String,
    who: Identity,
    fact: VerifiedPayment,
    source: String,
    sku: String,
}

fn reversal(fact: &VerifiedPayment, reason: RefundReason) -> VerifiedReversal {
    VerifiedReversal {
        order_id: fact.order_id.clone(),
        provider: fact.provider.clone(),
        payment_ref: fact.payment_ref.clone(),
        reversal_ref: "outside".into(),
        reason,
    }
}

fn wrong(amount: i64, state: MismatchState) -> MismatchedPayment {
    MismatchedPayment {
        amount,
        currency: "EUR".into(),
        state,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_paid_order_short_of_stock_takes_a_stock_choice() {
    let Some(k) = Kit::new().await else { return };
    let pending = k.pending().await;
    let cancelled = k.pending().await;
    k.svc()
        .cancel_order(cancelled.who.clone(), cancelled.id.clone())
        .await
        .unwrap();
    let in_stock = k.paid().await;
    let fulfilled = k.short().await;
    k.svc()
        .report_fulfilled(fulfilled.id.clone(), "f".into(), "k".into())
        .await
        .unwrap();
    let refunded = k.short().await;
    let charged_back = k.short().await;
    for (b, reason) in [
        (&refunded, RefundReason::Refund),
        (&charged_back, RefundReason::Chargeback),
    ] {
        k.svc().apply_reversal(&reversal(&b.fact, reason)).await.unwrap();
    }
    for (b, why) in [
        (&pending, ProblemRefusal::NotPaid),
        (&cancelled, ProblemRefusal::NotPaid),
        (&in_stock, ProblemRefusal::NotShort),
        (&fulfilled, ProblemRefusal::Fulfilled),
        (&refunded, ProblemRefusal::RefundBegun),
        (&charged_back, ProblemRefusal::ChargedBack),
    ] {
        for choice in [ProblemChoice::Wait, ProblemChoice::Refund] {
            k.refused(b, choice, why).await;
        }
        assert!(k.jobs(b).await.is_empty(), "{why:?}");
        let read = k.read(b).await;
        assert_eq!((read.stock_choice, read.open_stock_choices), (None, None));
    }
    k.close().await;
}

/// Every refund that can stand beside an order, as the statement that makes it: `$1` is the order, `$2` its payment.
const REFUNDS: [&str; 13] = [
    "SELECT $1::text, $2::text",
    "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, state) VALUES ('refund', $1, 'bank', $2, 'pending')",
    "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, state) VALUES ('refund', $1, 'bank', $2, 'parked')",
    "INSERT INTO store.payment_jobs (kind, order_id, provider, ref, state) VALUES ('refund', $1, 'bank', $2, 'done')",
    "INSERT INTO store.partial_refunds (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, \
     currency, state) VALUES ('open-' || $1, $1, 'bank', $2, 10, 0, 'PLN', 'pending')",
    "INSERT INTO store.partial_refunds (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, \
     currency, state) VALUES ('open-' || $1, $1, 'bank', $2, 10, 0, 'PLN', 'sent')",
    "INSERT INTO store.partial_refunds (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, \
     currency, state) VALUES ('open-' || $1, $1, 'bank', $2, 10, 0, 'PLN', 'parked')",
    "INSERT INTO store.partial_refunds (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, \
     currency, state) VALUES ('open-' || $1, $1, 'bank', $2, 10, 0, 'PLN', 'done')",
    "INSERT INTO store.partial_refunds (request_key, order_id, provider, payment_ref, lines_amount, delivery_amount, \
     currency, state) VALUES ('open-' || $1, $1, 'bank', $2, 10, 0, 'PLN', 'failed')",
    "INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state) \
     VALUES ('bank', $2, $1, 're', 'open')",
    "INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state) \
     VALUES ('bank', $2, $1, 're', 'unclear')",
    "INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state) \
     VALUES ('bank', $2, $1, 're', 'settled')",
    "INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state, outside_amount) \
     VALUES ('bank', $2, $1, 're', 'settled', 10)",
];

#[tokio::test(flavor = "multi_thread")]
async fn an_order_offers_exactly_the_choices_the_store_would_newly_take() {
    let Some(k) = Kit::new().await else { return };
    let b = k.short().await;
    let who = b.who.user_id().unwrap();
    let mut offers = 0;
    for state in ["pending", "paid", "fulfilled", "refunded", "chargeback", "cancelled"] {
        for short in [true, false] {
            for chosen in [None, Some("wait"), Some("refund")] {
                for refund in REFUNDS {
                    let case = format!("{state}, short {short}, chosen {chosen:?}, {refund}");
                    let mut tx = k.pool.begin().await.unwrap();
                    sqlx::query("UPDATE store.orders SET state = $2 WHERE id = $1")
                        .bind(&b.id)
                        .bind(state)
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                    sqlx::query("DELETE FROM store.order_attention WHERE order_id = $1 AND NOT $2")
                        .bind(&b.id)
                        .bind(short)
                        .execute(&mut *tx)
                        .await
                        .unwrap();
                    sqlx::query(
                        "INSERT INTO store.stock_choices (order_id, choice, chosen_at) \
                         SELECT $1, $2, now() WHERE $2::text IS NOT NULL",
                    )
                    .bind(&b.id)
                    .bind(chosen)
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                    sqlx::query(refund)
                        .bind(&b.id)
                        .bind(&b.fact.payment_ref)
                        .execute(&mut *tx)
                        .await
                        .unwrap();

                    let read = load_order_on(&mut tx, &b.id).await.unwrap().unwrap();
                    let mut taken = Vec::new();
                    for (choice, decision) in [("wait", StockDecision::Wait), ("refund", StockDecision::Refund)] {
                        let mut attempt = tx.begin().await.unwrap();
                        let said: String = sqlx::query_scalar(CHOOSE_FOR_SHORT_SQL)
                            .bind(&b.id)
                            .bind(who)
                            .bind(choice)
                            .fetch_one(&mut *attempt)
                            .await
                            .unwrap();
                        attempt.rollback().await.unwrap();
                        if said == "accepted" && chosen != Some(choice) {
                            taken.push(decision);
                        }
                    }
                    offers += taken.len();
                    let told = (state == "paid" && short).then(|| taken.clone());
                    assert_eq!(read.open_stock_choices, told, "{case}");
                    assert!(told.is_some() || taken.is_empty(), "{case}");
                    tx.rollback().await.unwrap();
                }
            }
        }
    }
    // Nothing standing, a failed part and a settled report without money: both choices, or one after a wait.
    assert_eq!(offers, 3 * (2 + 1));
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_listed_order_tells_its_own_open_choices_and_the_rule_runs_inside_the_lists_statement() {
    let Some(k) = Kit::new().await else { return };
    let (waits, open, whole) = (k.short().await, k.short().await, k.paid().await);
    k.accepted(&waits, ProblemChoice::Wait).await;
    sqlx::query("UPDATE store.orders SET user_id = $1")
        .bind(open.who.user_id().unwrap())
        .execute(&k.pool)
        .await
        .unwrap();
    let mine = k.svc().my_orders(open.who.clone(), String::new(), 0).await.unwrap();
    assert_eq!(mine.items.len(), 3);
    for (b, told) in [
        (&waits, Some(vec![StockDecision::Refund])),
        (&open, Some(vec![StockDecision::Wait, StockDecision::Refund])),
        (&whole, None),
    ] {
        let listed = mine.items.iter().find(|o| o.id == b.id).unwrap();
        assert_eq!(listed.open_stock_choices, told);
        assert_eq!(*listed, k.read(b).await);
    }
    let plan: Vec<String> = sqlx::query_scalar("EXPLAIN SELECT s.choice FROM store.stock_choice_answers('o') s")
        .fetch_all(&k.pool)
        .await
        .unwrap();
    let plan = plan.join("\n");
    assert!(!plan.contains("Function Scan"), "the rule is inlined:\n{plan}");
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stranger_and_an_unknown_order_get_one_answer_also_after_a_choice() {
    let Some(k) = Kit::new().await else { return };
    let b = k.short().await;
    let unpaid = k.pending().await;
    k.mismatch(&unpaid, 7).await;
    k.accepted(&b, ProblemChoice::Wait).await;
    let nowhere = "00000000-0000-4000-8000-000000000000";
    for choice in [
        ProblemChoice::Wait,
        ProblemChoice::Refund,
        ProblemChoice::ReturnMismatched,
    ] {
        for (who, id) in [(&user(), b.id.as_str()), (&user(), &unpaid.id), (&b.who, nowhere)] {
            assert_eq!(k.choose_as(who, id, choice).await, ProblemAnswer::UnknownOrder);
        }
    }
    assert_eq!(k.read(&b).await.stock_choice.unwrap().revision, 1);
    assert!(k.jobs(&b).await.is_empty() && k.jobs(&unpaid).await.is_empty());
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_can_become_the_money_back_and_the_money_back_is_final() {
    let Some(k) = Kit::new().await else { return };
    let b = k.short().await;
    let before = k.read(&b).await;
    let both = vec![StockDecision::Wait, StockDecision::Refund];
    assert_eq!(before.open_stock_choices, Some(both.clone()));

    let waits = k.accepted(&b, ProblemChoice::Wait).await;
    let choice = waits.stock_choice.clone().unwrap();
    assert_eq!((choice.decision, choice.revision), (StockDecision::Wait, 1));
    assert_eq!(waits.open_stock_choices, Some(vec![StockDecision::Refund]));
    let unchosen = Order {
        stock_choice: None,
        open_stock_choices: Some(both),
        ..waits.clone()
    };
    assert_eq!(unchosen, before, "a choice changes nothing else of the order");
    assert_eq!(k.accepted(&b, ProblemChoice::Wait).await, waits, "a repeat");
    assert!(k.jobs(&b).await.is_empty());

    let asked = k.accepted(&b, ProblemChoice::Refund).await;
    let choice = asked.stock_choice.clone().unwrap();
    assert_eq!((choice.decision, choice.revision), (StockDecision::Refund, 2));
    assert!(choice.chosen_at > waits.stock_choice.unwrap().chosen_at);
    assert_eq!((asked.state, asked.total), (OrderState::Paid, before.total));
    assert_eq!(asked.open_stock_choices, Some(Vec::new()));
    assert!(asked.refund_requested_at.is_some());
    assert_eq!(
        k.job_states(&b).await,
        [(b.fact.payment_ref.clone(), "pending".to_owned())]
    );
    assert_eq!(k.accepted(&b, ProblemChoice::Refund).await, asked, "a repeat");
    k.refused(&b, ProblemChoice::Wait, ProblemRefusal::RefundChosen).await;

    k.svc().drain_payment_jobs(100).await.unwrap();
    let refunded = k.accepted(&b, ProblemChoice::Refund).await;
    assert_eq!(refunded.state, OrderState::Refunded);
    assert_eq!(refunded.stock_choice, asked.stock_choice);
    assert_eq!(k.jobs(&b).await.len(), 1);
    k.refused(&b, ProblemChoice::Wait, ProblemRefusal::RefundChosen).await;
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_made_at_the_same_moment_is_seen_after_the_lock() {
    let Some(k) = Kit::new().await else { return };
    for (second, expected) in [
        (
            ProblemChoice::Wait,
            Some(ProblemAnswer::Refused(ProblemRefusal::RefundChosen)),
        ),
        (ProblemChoice::Refund, None),
    ] {
        let b = k.short().await;
        let mut first = k.pool.begin().await.unwrap();
        let outcome: String = sqlx::query_scalar("SELECT store.choose_for_short_order($1, $2, 'refund')")
            .bind(&b.id)
            .bind(b.who.user_id().unwrap())
            .fetch_one(&mut *first)
            .await
            .unwrap();
        assert_eq!(outcome, "accepted");
        let (svc, user, id) = (k.svc().clone(), b.who.user_id().unwrap().to_owned(), b.id.clone());
        let late = tokio::spawn(async move { svc.choose_on_problem(&user, &id, second).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!late.is_finished(), "the second choice waits for the order");
        first.commit().await.unwrap();
        let said = late.await.unwrap().unwrap();
        match expected {
            Some(expected) => assert_eq!(said, expected),
            None => assert!(matches!(said, ProblemAnswer::Accepted(_))),
        }
        assert_eq!(k.jobs(&b).await.len(), 1);
        assert_eq!(k.read(&b).await.stock_choice.unwrap().revision, 1);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_refund_is_never_started_again_by_a_choice() {
    let Some(k) = Kit::new().await else { return };
    k.bank.refuses.store(true, Ordering::SeqCst);
    let customers = k.short().await;
    k.accepted(&customers, ProblemChoice::Refund).await;
    let operators = k.short().await;
    k.svc().request_refund(&operators.id).await.unwrap();
    let unpaid = k.pending().await;
    k.mismatch(&unpaid, 7).await;
    k.accepted(&unpaid, ProblemChoice::ReturnMismatched).await;
    k.svc().drain_payment_jobs(100).await.unwrap();

    for b in [&customers, &operators, &unpaid] {
        let parked = k.jobs(b).await;
        assert_eq!(parked.len(), 1);
        assert_eq!(parked[0].2, "parked");
        if b.id == operators.id {
            k.refused(b, ProblemChoice::Wait, ProblemRefusal::RefundBegun).await;
            k.refused(b, ProblemChoice::Refund, ProblemRefusal::RefundBegun).await;
        } else if b.id == unpaid.id {
            let kept = k.accepted(b, ProblemChoice::ReturnMismatched).await;
            assert_eq!(kept.mismatched_payments, [wrong(7, MismatchState::Asked)]);
        } else {
            k.accepted(b, ProblemChoice::Refund).await;
        }
        assert_eq!(k.jobs(b).await, parked);
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_partial_refund_that_stands_or_money_returned_outside_refuses_the_choice() {
    let Some(k) = Kit::new().await else { return };
    let b = k.short().await;
    let part = PartialRefundRequest {
        order_id: b.id.clone(),
        key: unique("rk-"),
        lines: Vec::new(),
        lines_amount: 10,
        delivery_amount: 0,
        extras_amount: None,
    };
    k.svc().request_partial_refund(&part).await.unwrap();
    for state in ["pending", "sent", "parked", "done"] {
        sqlx::query("UPDATE store.partial_refunds SET state = $2 WHERE order_id = $1")
            .bind(&b.id)
            .bind(state)
            .execute(&k.pool)
            .await
            .unwrap();
        k.refused(&b, ProblemChoice::Wait, ProblemRefusal::RefundBegun).await;
        k.refused(&b, ProblemChoice::Refund, ProblemRefusal::RefundBegun).await;
        assert_eq!(k.read(&b).await.open_stock_choices, Some(Vec::new()), "{state}");
    }
    sqlx::query("UPDATE store.partial_refunds SET state = 'failed' WHERE order_id = $1")
        .bind(&b.id)
        .execute(&k.pool)
        .await
        .unwrap();
    for (state, outside, begun) in [("open", 0, true), ("settled", 10, true), ("settled", 0, false)] {
        sqlx::query(
            "INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state, outside_amount) \
             VALUES ($1, $2, $3, 're', $4, $5) \
             ON CONFLICT (provider, payment_ref) DO UPDATE SET state = excluded.state, \
                    outside_amount = excluded.outside_amount",
        )
        .bind(BANK)
        .bind(&b.fact.payment_ref)
        .bind(&b.id)
        .bind(state)
        .bind(outside)
        .execute(&k.pool)
        .await
        .unwrap();
        if begun {
            k.refused(&b, ProblemChoice::Refund, ProblemRefusal::RefundBegun).await;
        } else {
            k.accepted(&b, ProblemChoice::Refund).await;
        }
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn mismatched_payments_go_back_from_an_unpaid_or_expired_order_only() {
    let Some(k) = Kit::new().await else { return };
    let unpaid = k.pending().await;
    k.refused(&unpaid, ProblemChoice::ReturnMismatched, ProblemRefusal::NoMismatch)
        .await;
    let expired = k.pending().await;
    sqlx::query("UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1")
        .bind(&expired.id)
        .execute(&k.pool)
        .await
        .unwrap();
    assert_eq!(
        cancel_expired_on(&mut k.pool.acquire().await.unwrap(), 10)
            .await
            .unwrap(),
        1
    );
    for (b, state) in [(&unpaid, OrderState::Pending), (&expired, OrderState::Cancelled)] {
        let payment = k.mismatch(b, 7).await;
        k.refused(b, ProblemChoice::Refund, ProblemRefusal::NotPaid).await;
        let asked = k.accepted(b, ProblemChoice::ReturnMismatched).await;
        assert_eq!((asked.state, &asked.stock_choice), (state, &None));
        assert_eq!(asked.mismatched_payments, [wrong(7, MismatchState::Asked)]);
        assert_eq!(k.job_states(b).await, [(payment.payment_ref, "pending".to_owned())]);
    }
    let paid = k.paid().await;
    k.mismatch(&paid, 7).await;
    k.refused(&paid, ProblemChoice::ReturnMismatched, ProblemRefusal::AlreadyPaid)
        .await;
    assert!(
        k.jobs(&paid).await.is_empty(),
        "the second payment stays with the operator"
    );
    let shown = k.read(&paid).await.mismatched_payments;
    assert_eq!(shown, [wrong(7, MismatchState::Held)]);
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_whose_mismatch_was_asked_back_has_its_full_stock_choice_once_paid() {
    let Some(k) = Kit::new().await else { return };
    let b = k.pending().await;
    let first = k.mismatch(&b, 7).await;
    k.accepted(&b, ProblemChoice::ReturnMismatched).await;
    k.pay(&b).await;
    let second = k.mismatch(&b, 8).await;
    k.accepted(&b, ProblemChoice::ReturnMismatched).await;
    assert!(
        k.jobs(&b)
            .await
            .iter()
            .all(|(payment, ..)| *payment != second.payment_ref),
        "a repeat on the paid order leaves its second payment alone"
    );
    k.run_out(&b).await;
    assert_eq!(k.read(&b).await.stock_choice, None);
    k.accepted(&b, ProblemChoice::Wait).await;
    k.accepted(&b, ProblemChoice::Refund).await;
    k.svc().drain_payment_jobs(100).await.unwrap();

    let mut expected = [
        (first.payment_ref, "done".to_owned()),
        (b.fact.payment_ref.clone(), "done".to_owned()),
    ];
    expected.sort();
    assert_eq!(k.job_states(&b).await, expected);
    let done = k.read(&b).await;
    assert_eq!(done.state, OrderState::Refunded);
    assert_eq!(
        done.mismatched_payments,
        [wrong(7, MismatchState::Returned), wrong(8, MismatchState::Held)]
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_mismatched_payment_is_told_before_and_after_its_return() {
    let Some(k) = Kit::new().await else { return };
    let b = k.pending().await;
    k.mismatch(&b, 7).await;
    k.mismatch(&b, 8).await;
    let told = |state| [wrong(7, state), wrong(8, state)];
    assert_eq!(k.read(&b).await.mismatched_payments, told(MismatchState::Held));
    let asked = k.accepted(&b, ProblemChoice::ReturnMismatched).await;
    assert_eq!(asked.mismatched_payments, told(MismatchState::Asked));
    assert_eq!(k.jobs(&b).await.len(), 2, "one refund each");
    k.svc().drain_payment_jobs(100).await.unwrap();
    let held: i64 = sqlx::query_scalar("SELECT count(*) FROM store.payment_mismatches")
        .fetch_one(&k.pool)
        .await
        .unwrap();
    assert_eq!(held, 0, "the mismatches were cleared");
    let again = k.accepted(&b, ProblemChoice::ReturnMismatched).await;
    assert_eq!(again.mismatched_payments, told(MismatchState::Returned));

    k.mismatch(&b, 9).await;
    let more = k.accepted(&b, ProblemChoice::ReturnMismatched).await;
    assert_eq!(more.mismatched_payments[2], wrong(9, MismatchState::Asked));
    assert_eq!(
        k.jobs(&b).await.len(),
        3,
        "a later payment is taken too, the others are not refunded again"
    );
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mismatch_returned_without_the_customer_is_told_too() {
    let Some(k) = Kit::new().await else { return };
    let at_the_provider = k.pending().await;
    let payment = k.mismatch(&at_the_provider, 7).await;
    k.svc()
        .apply_reversal(&reversal(&payment, RefundReason::Refund))
        .await
        .unwrap();
    let by_an_older_store = k.pending().await;
    let payment = k.mismatch(&by_an_older_store, 7).await;
    k.svc()
        .request_refund_payment(BANK, &payment.payment_ref)
        .await
        .unwrap();
    k.svc().drain_payment_jobs(100).await.unwrap();
    sqlx::query("DELETE FROM store.mismatch_returns WHERE order_id = $1")
        .bind(&by_an_older_store.id)
        .execute(&k.pool)
        .await
        .unwrap();
    for b in [&at_the_provider, &by_an_older_store] {
        assert_eq!(k.read(b).await.mismatched_payments, [wrong(7, MismatchState::Returned)]);
        k.refused(b, ProblemChoice::ReturnMismatched, ProblemRefusal::NoMismatch)
            .await;
    }
    k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_timer_skips_an_order_whose_customer_waits_and_an_operator_does_not() {
    let Some(k) = Kit::new().await else { return };
    let (waits, silent) = (k.short().await, k.short().await);
    k.accepted(&waits, ProblemChoice::Wait).await;
    for b in [&waits, &silent] {
        k.short_for_hours(b, 2).await;
    }
    assert_eq!(k.auto_refund().await, 1);
    assert!(k.jobs(&waits).await.is_empty());
    assert_eq!(k.jobs(&silent).await.len(), 1);
    k.svc().request_refund(&waits.id).await.unwrap();
    assert_eq!(k.jobs(&waits).await.len(), 1);
    k.close().await;
}

/// The loop's query takes its snapshot and locks its first ten orders; the refund of the first one then waits on
/// a job nobody committed. A choice made meanwhile is newer than that snapshot and older than the lock of the
/// last order.
#[tokio::test(flavor = "multi_thread")]
async fn the_timer_sees_a_wait_committed_between_its_selection_and_its_lock() {
    const ORDERS: usize = 12;
    let Some(k) = Kit::new().await else { return };
    let mut orders = Vec::new();
    for age in 0..ORDERS {
        let b = k.short().await;
        k.short_for_hours(&b, 100 - age as i32).await;
        orders.push(b);
    }
    let (first, last) = (&orders[0], &orders[ORDERS - 1]);
    let mut blocker = k.pool.begin().await.unwrap();
    sqlx::query("INSERT INTO store.payment_jobs (kind, order_id, provider, ref) VALUES ('refund', $1, $2, $3)")
        .bind(&first.id)
        .bind(&first.fact.provider)
        .bind(&first.fact.payment_ref)
        .execute(&mut *blocker)
        .await
        .unwrap();
    let svc = k.svc().clone();
    let after = Some(Duration::from_secs(3600));
    let timer = tokio::spawn(async move { svc.request_auto_refunds_after(after).await });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!timer.is_finished(), "the timer waits for the first refund");
    tokio::time::timeout(Duration::from_secs(5), k.accepted(last, ProblemChoice::Wait))
        .await
        .expect("the timer has not locked the last order yet");
    blocker.rollback().await.unwrap();
    assert_eq!(timer.await.unwrap().unwrap(), ORDERS as u64 - 1);
    assert!(k.jobs(last).await.is_empty());
    k.close().await;
}
