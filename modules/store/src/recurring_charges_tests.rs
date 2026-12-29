use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use opsapi::Identity;
use paymentsapi::{Dispute, DisputeState, Refund, RefundAnswer, RefundState};
use storeapi::RecurringGiveUp::{Closing, GivenUp as Gone, Paid as WasPaid};
use storeapi::{CheckoutSession, Order, OrderState, RecurringGiveUp};

use super::*;
use crate::order_delivery::tests::PRICE;
use crate::order_tests::{available, order, paid_events, payment, reasons};
use crate::orders::cancel_expired_on;
use crate::payment_tests::{fake, session_id};
use crate::recurring::tests::{opened, wanted};
use crate::refunds::Lane;
use crate::vat::tests::Kit;
use crate::{FakeAction, FakeProvider};

const NOT_DECLINED: RecurringCharge = RecurringCharge::GivenUp { declined: None };

type Returned = (Vec<Refund>, Vec<Dispute>);

/// A `payments` that a test makes answer.
#[derive(Default)]
pub(crate) struct Bank {
    held: Mutex<BTreeMap<String, (NewCharge, Charge)>>,
    returns: Mutex<BTreeMap<String, Returned>>,
    /// The provider account of its charges was replaced: nothing is given back.
    pub(crate) replaced: AtomicBool,
    /// It does not know yet how to tell what went back.
    pub(crate) older: AtomicBool,
    refuses: Mutex<Option<Result<ChargeAnswer, Error>>>,
    /// No call gets an answer, and none is taken.
    away: AtomicBool,
    /// No call ever returns.
    hangs: AtomicBool,
    /// A request to charge is taken and its answer is lost.
    loses_answers: AtomicBool,
    /// A cancellation waits for the provider.
    cancels_later: AtomicBool,
}

impl Bank {
    async fn here(&self) -> Result<(), Error> {
        if self.hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        let away = self.away.load(Ordering::SeqCst);
        (!away).then_some(()).ok_or_else(|| Error::unavailable("away"))
    }

    pub(crate) fn refunds(&self, order_id: &str) -> Vec<Refund> {
        self.returns
            .lock()
            .unwrap()
            .get(order_id)
            .map_or(vec![], |r| r.0.clone())
    }

    /// Refunds of the order in one state go to another one.
    pub(crate) fn turn(&self, order_id: &str, from: RefundState, to: RefundState) {
        let mut returns = self.returns.lock().unwrap();
        for refund in &mut returns.get_mut(order_id).unwrap().0 {
            if refund.state == from {
                refund.state = to;
                refund.refund_ref = Some(format!("re-{}", refund.id));
            }
        }
    }

    /// A refund without a key is one made at the provider.
    pub(crate) fn give_back(&self, order_id: &str, key: Option<String>, amount: i64, state: RefundState) -> Refund {
        let mut returns = self.returns.lock().unwrap();
        let refunds = &mut returns.entry(order_id.to_owned()).or_default().0;
        let refund = Refund {
            id: format!("{order_id}-{}", refunds.len()),
            key,
            state,
            amount,
            currency: self.held.lock().unwrap()[order_id].1.currency.clone(),
            refund_ref: None,
        };
        refunds.push(refund.clone());
        refund
    }

    pub(crate) fn dispute(&self, order_id: &str, state: DisputeState) {
        let amount = self.held.lock().unwrap()[order_id].1.amount;
        self.returns.lock().unwrap().entry(order_id.to_owned()).or_default().1 = vec![Dispute {
            dispute_ref: format!("dp-{order_id}"),
            state,
            amount,
            currency: self.held.lock().unwrap()[order_id].1.currency.clone(),
        }];
    }

    /// Refunds made and disputes not won.
    fn gone(&self, key: &str) -> i64 {
        let (refunds, disputes) = self.returns.lock().unwrap().get(key).cloned().unwrap_or_default();
        let made = refunds.iter().filter(|r| r.state == RefundState::Made);
        let taken = disputes.iter().filter(|d| d.state != DisputeState::Won);
        made.map(|r| r.amount).chain(taken.map(|d| d.amount)).sum()
    }

    fn told_of(&self, key: &str, charge: Charge) -> Charge {
        if self.older.load(Ordering::SeqCst) {
            return charge;
        }
        let (refunds, disputes) = self.returns.lock().unwrap().get(key).cloned().unwrap_or_default();
        Charge {
            returned: Some(self.gone(key)),
            refunds: Some(refunds),
            disputes: Some(disputes),
            ..charge
        }
    }

    pub(crate) fn put(&self, order_id: &str, change: impl FnOnce(&mut Charge)) {
        change(&mut self.held.lock().unwrap().get_mut(order_id).unwrap().1);
    }

    pub(crate) fn ends(&self, order_id: &str, state: ChargeState) {
        self.put(order_id, |c| {
            c.state = state;
            c.decline_reason = (state == ChargeState::Declined).then_some(DeclineReason::NoFunds);
        });
    }

    pub(crate) fn set_away(&self, away: bool) {
        self.away.store(away, Ordering::SeqCst);
    }

    fn state(&self, order_id: &str) -> Option<ChargeState> {
        self.held.lock().unwrap().get(order_id).map(|(_, c)| c.state)
    }
}

#[async_trait]
impl Charges for Bank {
    async fn charge(&self, new: NewCharge) -> Result<ChargeAnswer, Error> {
        self.here().await?;
        if let Some(refusal) = self.refuses.lock().unwrap().clone() {
            return refusal;
        }
        let mut held = self.held.lock().unwrap();
        let (asked, charge) = held.entry(new.key.clone()).or_insert_with(|| {
            let charge = Charge {
                id: format!("charge-{}", new.key),
                state: ChargeState::Waiting,
                decline_reason: None,
                method_id: new.method_id.clone(),
                amount: new.amount,
                currency: new.currency.clone(),
                provider: "bank".into(),
                payment_ref: None,
                paid_late: false,
                returned: None,
                refunds: None,
                disputes: None,
            };
            (new.clone(), charge)
        });
        if self.loses_answers.load(Ordering::SeqCst) {
            return Err(Error::unavailable("lost"));
        }
        Ok(if *asked == new {
            ChargeAnswer::Charge(charge.clone())
        } else {
            ChargeAnswer::OtherContents
        })
    }

    async fn charge_by_key(&self, caller: String, key: String) -> Result<Option<Charge>, Error> {
        self.here().await?;
        assert_eq!(caller, "store");
        let held = self.held.lock().unwrap().get(&key).map(|(_, c)| c.clone());
        Ok(held.map(|c| self.told_of(&key, c)))
    }

    async fn cancel_charge(&self, caller: String, key: String) -> Result<CancelAnswer, Error> {
        self.here().await?;
        assert_eq!(caller, "store");
        let mut held = self.held.lock().unwrap();
        let Some((_, charge)) = held.get_mut(&key) else {
            return Ok(CancelAnswer::NoSuchCharge);
        };
        if is_open(charge) {
            if self.cancels_later.load(Ordering::SeqCst) {
                return Ok(CancelAnswer::Asked(charge.clone()));
            }
            charge.state = ChargeState::Cancelled;
        }
        Ok(CancelAnswer::Ended(charge.clone()))
    }

    async fn refund_charge(
        &self,
        caller: String,
        key: String,
        refund_key: String,
        amount: i64,
    ) -> Result<RefundAnswer, Error> {
        self.here().await?;
        assert_eq!(caller, "store");
        let held = self.held.lock().unwrap().get(&key).map(|(_, c)| c.clone());
        let Some(charge) = held else {
            return Ok(RefundAnswer::NoSuchCharge);
        };
        if !is_paid(&charge) {
            return Ok(RefundAnswer::NotPaid);
        }
        let refunds = self.refunds(&key);
        if let Some(refund) = refunds.iter().find(|r| r.key.as_ref() == Some(&refund_key)) {
            return Ok(match refund.amount == amount {
                true => RefundAnswer::Refund(refund.clone()),
                false => RefundAnswer::OtherContents,
            });
        }
        if self.replaced.load(Ordering::SeqCst) {
            return Err(Error::unavailable("the account of the charge was replaced"));
        }
        let waiting = refunds.iter().filter(|r| r.state == RefundState::Waiting);
        let gone = self.gone(&key);
        let left = charge.amount - gone - waiting.map(|r| r.amount).sum::<i64>();
        Ok(if amount > left {
            RefundAnswer::TooMuch { left: left.max(0) }
        } else {
            RefundAnswer::Refund(self.give_back(&key, Some(refund_key), amount, RefundState::Waiting))
        })
    }
}

pub(crate) struct World {
    pub(crate) k: Kit,
    pub(crate) bank: Arc<Bank>,
    pub(crate) fake: Arc<FakeProvider>,
    product: String,
}

impl World {
    pub(crate) async fn new() -> Option<World> {
        let k = Kit::new().await?;
        let plane = asyncevents::Plane::new(k.pool.clone(), testdb::dsn().to_string()).unwrap();
        plane.migrate().await.unwrap();
        let bank = Arc::new(Bank::default());
        k.s.svc().connect_payments(bank.clone()).unwrap();
        let fake = fake(k.s.svc(), &k.pool);
        let product = k.product("lamp", 1_000, None).await;
        Some(World { k, bank, fake, product })
    }

    pub(crate) fn svc(&self) -> &Service {
        self.k.s.svc()
    }

    /// One lamp of 100, for 900 and the delivery.
    pub(crate) async fn open(&self) -> Order {
        opened(&self.k, &wanted(&self.k, &self.product, 1, 10)).await
    }

    pub(crate) async fn charge(&self, o: &Order) -> RecurringCharge {
        self.svc().charge_recurring_order(&o.id, "card").await.unwrap()
    }

    /// An order whose charge `payments` has taken.
    pub(crate) async fn charging(&self) -> Order {
        let o = self.open().await;
        assert_eq!(self.charge(&o).await, RecurringCharge::Charging);
        o
    }

    pub(crate) async fn give_up(&self, o: &Order) -> RecurringGiveUp {
        self.svc().give_up_recurring_order(&o.id).await.unwrap()
    }

    pub(crate) async fn run(&self, sql: &'static str, o: &Order) {
        sqlx::query(sql).bind(&o.id).execute(&self.k.pool).await.unwrap();
    }

    /// Every charge that is to be asked about again is due now.
    pub(crate) async fn work(&self) {
        let due = "UPDATE store.recurring_charges SET next_attempt_at = now() WHERE next_attempt_at IS NOT NULL";
        sqlx::query(due).execute(&self.k.pool).await.unwrap();
        self.svc().drain_recurring_charges(20).await.unwrap();
    }

    pub(crate) async fn event(&self, o: &Order, caller: &str) {
        let mut conn = self.k.pool.acquire().await.unwrap();
        wake(&mut conn, caller, &o.id).await.unwrap();
    }

    /// An order whose charge has paid it.
    pub(crate) async fn paid(&self) -> Order {
        let o = self.charging().await;
        self.bank.ends(&o.id, ChargeState::Succeeded);
        self.told(&o).await;
        assert_eq!(self.state(&o).await, OrderState::Paid);
        o
    }

    /// Every refund that goes through `payments` is due now.
    pub(crate) async fn give_back(&self) {
        for due in [
            "UPDATE store.payment_jobs SET next_attempt_at = now() WHERE state = 'pending'",
            "UPDATE store.partial_refunds SET next_attempt_at = now() WHERE state IN ('pending', 'sent')",
            "UPDATE store.returned_payments SET next_attempt_at = now() WHERE state = 'open'",
        ] {
            sqlx::query(due).execute(&self.k.pool).await.unwrap();
        }
        let svc = self.svc();
        svc.drain_payment_jobs_of(Lane::Charges, 20).await.unwrap();
        svc.drain_partial_refunds_of(Lane::Charges, 20).await.unwrap();
        svc.drain_returned_payments_of(Lane::Charges, 20).await.unwrap();
    }

    /// The event of `payments` arrives and the worker runs.
    pub(crate) async fn told(&self, o: &Order) {
        self.event(o, "store").await;
        self.svc().drain_recurring_charges(20).await.unwrap();
    }

    /// Time passes for the orders and their stock, and the sweep runs.
    async fn pass(&self, hours: i32) {
        for sql in [
            "UPDATE store.orders SET expires_at = expires_at - make_interval(hours => $1)",
            "UPDATE store.reservations SET expires_at = expires_at - make_interval(hours => $1)",
        ] {
            sqlx::query(sql).bind(hours).execute(&self.k.pool).await.unwrap();
        }
        let mut conn = self.k.pool.acquire().await.unwrap();
        cancel_expired_on(&mut conn, 100).await.unwrap();
    }

    pub(crate) async fn state(&self, o: &Order) -> OrderState {
        order(self.svc(), &o.id).await.state
    }

    async fn stock(&self) -> i64 {
        available(self.svc(), &self.product).await
    }

    pub(crate) async fn press(&self, o: &Order, provider: &str) -> Result<CheckoutSession, Error> {
        let who = Identity::user(&o.user_id);
        self.svc()
            .begin_payment(who, o.id.clone(), provider.into(), None, None)
            .await
    }

    async fn customer_cancels(&self, o: &Order) -> Result<Order, Error> {
        let who = Identity::user(&o.user_id);
        self.svc().cancel_order(who, o.id.clone()).await
    }

    /// The customer pays at the pretended provider, and its webhook arrives.
    pub(crate) async fn pay(&self, session: &CheckoutSession, o: &Order) {
        self.fake
            .hosted_page(&session_id(&session.redirect_url), FakeAction::Pay)
            .await
            .unwrap();
        let status = self
            .fake
            .session_status(&o.id, &session_id(&session.redirect_url))
            .await
            .unwrap();
        let PaymentStatus::Paid(fact) = status else {
            panic!("{status:?}")
        };
        self.svc().mark_paid(fact).await.unwrap();
    }

    /// The customer can neither pay nor cancel the order.
    async fn assert_held(&self, o: &Order) {
        for refused in [
            self.press(o, "fake").await.unwrap_err(),
            self.customer_cancels(o).await.unwrap_err(),
        ] {
            assert_eq!(refused.status, Status::Conflict);
            assert!(refused.msg.starts_with(ORDER_BEING_CHARGED), "{}", refused.msg);
        }
        let read = order(self.svc(), &o.id).await;
        assert_eq!((read.state, read.payable_until), (OrderState::Pending, None));
        assert_eq!(read.recurring.unwrap().charging, Some(true));
    }

    /// The refunds queued for the order: provider, amount.
    pub(crate) async fn refunds(&self, o: &Order) -> Vec<(String, i64)> {
        sqlx::query_as("SELECT provider, amount FROM store.payment_jobs WHERE kind = 'refund' AND order_id = $1")
            .bind(&o.id)
            .fetch_all(&self.k.pool)
            .await
            .unwrap()
    }

    pub(crate) async fn sent(&self, o: &Order) -> i64 {
        paid_events(&self.k.pool, &o.id).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_charge_pays_its_order_once_and_the_customer_never_meets_the_provider() {
    let Some(w) = World::new().await else { return };
    let o = w.charging().await;
    let (asked, _) = w.bank.held.lock().unwrap()[&o.id].clone();
    let number = o.number.as_deref().unwrap();
    assert_eq!(
        (asked.caller.as_str(), asked.amount, asked.statement),
        ("store", 900 + PRICE, format!("Order {number}"))
    );
    assert_eq!((asked.user_id, asked.method_id.as_str()), (o.user_id.clone(), "card"));
    w.assert_held(&o).await;

    let options = w.svc().payment_options().await.unwrap();
    assert_eq!(
        options.iter().map(|p| p.provider.as_str()).collect::<Vec<_>>(),
        ["fake"]
    );
    let plain = w.open().await;
    assert_eq!(w.press(&plain, CHARGED).await.unwrap_err().status, Status::Invalid);
    let hook = w.svc().ingest_webhook(CHARGED, &[], b"{}").await;
    assert_eq!(hook.unwrap_err().status, Status::NotFound);
    let switched = w.svc().save_method_choice(CHARGED, 0, true, "tester").await;
    assert_eq!(switched.unwrap_err().status, Status::Invalid);
    assert!(w.svc().add_provider(Arc::new(Charged(w.bank.clone()))).is_err());

    // The answer of the worker's question decides, not the event: one before the end changes nothing.
    w.told(&o).await;
    assert_eq!(w.charge(&o).await, RecurringCharge::Charging);
    w.bank.ends(&o.id, ChargeState::Succeeded);
    for _ in 0..2 {
        w.told(&o).await;
        assert_eq!(w.charge(&o).await, RecurringCharge::Paid);
    }
    let paid = order(w.svc(), &o.id).await;
    assert_eq!(
        (paid.state, paid.paid_provider, paid.paid_method.as_deref()),
        (OrderState::Paid, None, Some("card"))
    );
    assert_eq!((w.sent(&o).await, w.refunds(&o).await.len()), (1, 0));
    assert_eq!(w.give_up(&o).await, WasPaid);

    // A lost event: the worker asks by itself. One of another caller has nobody asked.
    let o = w.charging().await;
    w.bank.ends(&o.id, ChargeState::Succeeded);
    w.event(&o, "other").await;
    w.svc().drain_recurring_charges(20).await.unwrap();
    assert_eq!(w.state(&o).await, OrderState::Pending);
    w.work().await;
    assert_eq!((w.state(&o).await, w.sent(&o).await), (OrderState::Paid, 1));
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_charge_without_an_answer_outlives_the_end_of_its_order() {
    let Some(w) = World::new().await else { return };
    let (good, bad) = (w.charging().await, w.charging().await);
    // Not even known to be asked for: nobody answers, and the answer to the one after it is lost.
    w.bank.away.store(true, Ordering::SeqCst);
    let unasked = w.charging().await;
    w.bank.away.store(false, Ordering::SeqCst);
    w.bank.loses_answers.store(true, Ordering::SeqCst);
    let lost = w.charging().await;
    w.bank.loses_answers.store(false, Ordering::SeqCst);
    for _ in 0..3 {
        w.pass(24).await;
        w.work().await;
    }
    let all = [&good, &bad, &unasked, &lost];
    for o in all {
        w.assert_held(o).await;
        assert_eq!(w.bank.state(&o.id), Some(ChargeState::Waiting));
    }
    assert_eq!(w.stock().await, 96);

    for o in [&good, &unasked, &lost] {
        w.bank.ends(&o.id, ChargeState::Succeeded);
    }
    w.bank.ends(&bad.id, ChargeState::Declined);
    w.work().await;
    for o in [&good, &unasked, &lost] {
        assert_eq!((w.charge(o).await, w.sent(o).await), (RecurringCharge::Paid, 1));
    }
    let declined = Some(ChargeDecline::NoFunds);
    assert_eq!(w.charge(&bad).await, RecurringCharge::GivenUp { declined });
    assert_eq!(
        (w.state(&bad).await, w.give_up(&bad).await),
        (OrderState::Cancelled, Gone)
    );
    assert_eq!(w.stock().await, 97, "the piece of the declined one is free");
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_order_that_needs_the_customer_opens_only_after_the_cancellation_is_certain() {
    let Some(w) = World::new().await else { return };
    w.bank.cancels_later.store(true, Ordering::SeqCst);
    let (by_hand, went_on, left) = (w.charging().await, w.charging().await, w.charging().await);
    for o in [&by_hand, &went_on, &left] {
        w.bank.ends(&o.id, ChargeState::NeedsCustomer);
        w.told(o).await;
        w.pass(24).await;
        assert_eq!(w.charge(o).await, RecurringCharge::Charging);
        w.assert_held(o).await;
    }
    w.bank.ends(&went_on.id, ChargeState::Succeeded);
    w.told(&went_on).await;
    assert_eq!(
        (w.charge(&went_on).await, w.sent(&went_on).await),
        (RecurringCharge::Paid, 1)
    );

    for o in [&by_hand, &left] {
        w.bank.ends(&o.id, ChargeState::Cancelled);
        w.told(o).await;
        assert_eq!(w.charge(o).await, RecurringCharge::ByHand);
        assert!(order(w.svc(), &o.id).await.payable_until.is_some());
    }
    w.pass(71).await;
    let session = w.press(&by_hand, "fake").await.unwrap();
    assert_eq!(w.charge(&by_hand).await, RecurringCharge::ByHand);

    // The bank let the cancelled charge through after all: that money goes back and does not pay the open order.
    w.bank.put(&by_hand.id, |c| c.paid_late = true);
    for _ in 0..2 {
        w.told(&by_hand).await;
    }
    assert_eq!(w.state(&by_hand).await, OrderState::Pending);
    assert_eq!(w.refunds(&by_hand).await, [(CHARGED.to_owned(), 900 + PRICE)]);
    w.pay(&session, &by_hand).await;
    assert_eq!(
        (w.charge(&by_hand).await, w.sent(&by_hand).await),
        (RecurringCharge::Paid, 1)
    );

    // Until the sweep comes the order is pending and cannot be paid, as one that is being charged.
    w.run(
        "UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1",
        &left,
    )
    .await;
    let late = order(w.svc(), &left.id).await;
    assert_eq!((late.state, late.payable_until), (OrderState::Pending, None));
    assert_eq!(late.recurring.unwrap().charging, Some(false));
    w.pass(2).await;
    assert_eq!(w.charge(&left).await, NOT_DECLINED);
    assert_eq!(
        (w.state(&left).await, w.give_up(&left).await),
        (OrderState::Cancelled, Gone)
    );
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn giving_up_waits_for_the_charge_at_each_of_its_moments() {
    let Some(w) = World::new().await else { return };
    let known = w.charging().await;
    assert_eq!(w.give_up(&known).await, Gone);
    assert_eq!(w.bank.state(&known.id), Some(ChargeState::Cancelled));
    assert_eq!((w.charge(&known).await, w.stock().await), (NOT_DECLINED, 100));

    // A request without an answer may still arrive: it does, and is cancelled.
    w.bank.away.store(true, Ordering::SeqCst);
    let (arrives, never) = (w.charging().await, w.charging().await);
    w.bank.away.store(false, Ordering::SeqCst);
    for o in [&arrives, &never] {
        assert_eq!(w.give_up(o).await, Closing);
        w.assert_held(o).await;
    }
    let late = NewCharge {
        key: arrives.id.clone(),
        ..w.bank.held.lock().unwrap()[&known.id].0.clone()
    };
    let _ = w.bank.charge(late).await.unwrap();
    w.work().await;
    assert_eq!((w.give_up(&arrives).await, w.give_up(&never).await), (Gone, Closing));
    assert_eq!(w.bank.state(&arrives.id), Some(ChargeState::Cancelled));
    let aged = "UPDATE store.recurring_charges SET asked_at = asked_at - interval '3 minutes' WHERE order_id = $1";
    w.run(aged, &never).await;
    w.work().await;
    assert_eq!((w.give_up(&never).await, w.bank.state(&never.id)), (Gone, None));

    // Not confirmed, and then it ends either way.
    w.bank.cancels_later.store(true, Ordering::SeqCst);
    let (paid, cancelled) = (w.charging().await, w.charging().await);
    // The customer was needed for this one, and it is given up all the same.
    w.bank.ends(&cancelled.id, ChargeState::NeedsCustomer);
    w.told(&cancelled).await;
    for o in [&paid, &cancelled] {
        assert_eq!(w.give_up(o).await, Closing);
        w.pass(1).await;
        w.assert_held(o).await;
    }
    w.bank.ends(&paid.id, ChargeState::Succeeded);
    w.bank.ends(&cancelled.id, ChargeState::Cancelled);
    w.work().await;
    assert_eq!((w.give_up(&paid).await, w.sent(&paid).await), (WasPaid, 1));
    assert_eq!((w.give_up(&cancelled).await, w.sent(&cancelled).await), (Gone, 0));

    // A success after the end sends nothing and goes back, however often it is told.
    w.bank.put(&cancelled.id, |c| c.paid_late = true);
    for _ in 0..2 {
        w.told(&cancelled).await;
    }
    let read = order(w.svc(), &cancelled.id).await;
    assert_eq!(
        (read.state, reasons(&read)),
        (OrderState::Cancelled, vec![storeapi::AttentionReason::PaymentMismatch])
    );
    assert_eq!(w.refunds(&cancelled).await, [(CHARGED.to_owned(), 900 + PRICE)]);
    assert_eq!((w.sent(&cancelled).await, w.give_up(&cancelled).await), (0, Gone));
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn what_the_customer_does_first_keeps_the_charge_away() {
    let Some(w) = World::new().await else { return };
    let (pays, leaves, cancels) = (w.open().await, w.open().await, w.open().await);
    let session = w.press(&pays, "fake").await.unwrap();
    w.press(&leaves, "fake").await.unwrap();
    for o in [&pays, &leaves] {
        assert_eq!(w.charge(o).await, RecurringCharge::CheckoutOpen);
    }
    w.customer_cancels(&cancels).await.unwrap();
    assert_eq!(w.charge(&cancels).await, NOT_DECLINED);
    w.pay(&session, &pays).await;
    assert_eq!(w.charge(&pays).await, RecurringCharge::Paid);
    let ended = "UPDATE store.orders SET expires_at = now() - interval '1 second' WHERE id = $1";
    w.run(ended, &leaves).await;
    assert_eq!(w.charge(&leaves).await, NOT_DECLINED);
    let unknown = w.svc().charge_recurring_order("no-such-order", "card").await;
    assert_eq!(unknown.unwrap(), RecurringCharge::UnknownOrder);
    assert!(w.bank.held.lock().unwrap().is_empty());

    // At the same moment only one of the two takes the order.
    for _ in 0..5 {
        let o = w.open().await;
        let (charged, pressed) = tokio::join!(w.charge(&o), w.press(&o, "fake"));
        match pressed {
            Ok(_) => assert_eq!(charged, RecurringCharge::CheckoutOpen),
            Err(e) => {
                assert!(e.msg.starts_with(ORDER_BEING_CHARGED), "{}", e.msg);
                assert_eq!(charged, RecurringCharge::Charging);
            }
        }
        assert_eq!(w.bank.state(&o.id).is_some(), charged == RecurringCharge::Charging);
    }
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_method_leaves_the_order_open_for_another_one() {
    let Some(w) = World::new().await else { return };
    let o = w.open().await;
    let until = o.payable_until.clone().unwrap();
    for (answer, refusal) in [
        (Ok(ChargeAnswer::NoSuchMethod), ChargeRefusal::NoSuchMethod),
        (Ok(ChargeAnswer::MethodExpired), ChargeRefusal::MethodExpired),
        (Ok(ChargeAnswer::AccountDeleted), ChargeRefusal::AccountDeleted),
        (Err(Error::invalid("too large")), ChargeRefusal::NotChargeable),
    ] {
        *w.bank.refuses.lock().unwrap() = Some(answer);
        assert_eq!(w.charge(&o).await, RecurringCharge::Refused(refusal));
        let read = order(w.svc(), &o.id).await.payable_until.unwrap();
        assert_eq!(read[..13], until[..13], "the order has the time it had");
    }
    *w.bank.refuses.lock().unwrap() = None;
    assert_eq!(w.stock().await, 99);
    let other = w.svc().charge_recurring_order(&o.id, "another").await.unwrap();
    assert_eq!(other, RecurringCharge::Charging);
    // While it stands another method changes nothing.
    assert_eq!(w.charge(&o).await, RecurringCharge::Charging);
    assert_eq!(w.bank.held.lock().unwrap()[&o.id].0.method_id, "another");
    w.bank.ends(&o.id, ChargeState::Succeeded);
    w.work().await;
    assert_eq!(w.charge(&o).await, RecurringCharge::Paid);
    let long = "m".repeat(MAX_METHOD_ID_BYTES + 1);
    for method in ["", long.as_str()] {
        let e = w.svc().charge_recurring_order(&o.id, method).await.unwrap_err();
        assert_eq!(e.status, Status::Invalid);
    }
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn money_that_does_not_fit_the_order_goes_back() {
    let Some(w) = World::new().await else { return };
    // Another amount.
    let o = w.charging().await;
    w.bank.put(&o.id, |c| c.amount = 1);
    w.bank.ends(&o.id, ChargeState::Succeeded);
    w.work().await;
    assert_eq!((w.charge(&o).await, w.sent(&o).await), (NOT_DECLINED, 0));
    assert_eq!(w.refunds(&o).await, [(CHARGED.to_owned(), 1)]);

    // An older store gives the order up on its own, and its expiry job asks the internal provider.
    let (stopped, paid) = (w.charging().await, w.charging().await);
    for o in [&stopped, &paid] {
        w.run(CANCEL_ORDER_SQL, o).await;
    }
    assert_eq!(w.give_up(&stopped).await, Closing);
    w.bank.ends(&paid.id, ChargeState::Succeeded);
    w.svc().drain_payment_jobs_of(Lane::Charges, 10).await.unwrap();
    w.work().await;
    assert_eq!(w.bank.state(&stopped.id), Some(ChargeState::Cancelled));
    assert_eq!((w.give_up(&stopped).await, w.refunds(&stopped).await.len()), (Gone, 0));
    assert_eq!((w.state(&paid).await, w.sent(&paid).await), (OrderState::Cancelled, 0));
    assert_eq!(w.refunds(&paid).await, [(CHARGED.to_owned(), 900 + PRICE)]);

    // A payment by hand after the end, and a second one of a paid order.
    let (ended, twice) = (w.open().await, w.open().await);
    assert_eq!(w.give_up(&ended).await, Gone);
    assert_eq!(w.svc().mark_paid(payment(&twice)).await.unwrap(), PaidOutcome::Paid);
    for o in [&ended, &twice] {
        let second = VerifiedPayment {
            payment_ref: format!("second-{}", o.id),
            ..payment(o)
        };
        let before = (w.state(o).await, w.sent(o).await);
        for _ in 0..2 {
            assert_eq!(w.svc().mark_paid(second.clone()).await.unwrap(), PaidOutcome::Mismatch);
        }
        assert_eq!((w.state(o).await, w.sent(o).await), before);
        assert_eq!(w.refunds(o).await, [(second.provider, o.total)]);
    }
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_payments_that_does_not_answer_holds_up_no_refund_of_another_order() {
    let Some(w) = World::new().await else { return };
    let (charged, returning, refunded) = (w.charging().await, w.paid().await, w.open().await);
    w.svc().request_refund(&returning.id).await.unwrap();
    let first = "UPDATE store.payment_jobs SET next_attempt_at = now() - interval '1 hour' WHERE order_id = $1";
    w.run(first, &returning).await;
    let session = w.press(&refunded, "fake").await.unwrap();
    w.pay(&session, &refunded).await;
    w.svc().request_refund(&refunded.id).await.unwrap();
    w.bank.hangs.store(true, Ordering::SeqCst);
    w.event(&charged, "store").await;

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = crate::reconcile::spawn_worker(w.k.s.svc().clone(), stopped);
    let done = async {
        while w.state(&refunded).await != OrderState::Refunded {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let in_time = tokio::time::timeout(ANSWER_LIMIT / 2, done).await;
    let asked: i32 = sqlx::query_scalar("SELECT attempts FROM store.recurring_charges WHERE order_id = $1")
        .bind(&charged.id)
        .fetch_one(&w.k.pool)
        .await
        .unwrap();
    crate::reconcile::stop_worker(stop, worker).await;
    assert!(in_time.is_ok(), "the refund waited for the charge");
    assert_eq!(asked, 1, "the charge was being asked about meanwhile");
    w.assert_held(&charged).await;
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_on_one_charge_leaves_the_next_one_followed() {
    let Some(w) = World::new().await else { return };
    let (broken, next) = (w.charging().await, w.charging().await);
    for o in [&broken, &next] {
        w.bank.ends(&o.id, ChargeState::Succeeded);
        w.event(o, "store").await;
    }
    let fails = format!(
        "ALTER TABLE store.orders ADD CONSTRAINT broken CHECK (id <> '{}' OR state <> 'paid')",
        broken.id
    );
    sqlx::query(sqlx::AssertSqlSafe(fails))
        .execute(&w.k.pool)
        .await
        .unwrap();
    let first = "UPDATE store.recurring_charges SET next_attempt_at = now() - interval '1 minute' WHERE order_id = $1";
    w.run(first, &broken).await;
    assert_eq!(w.svc().drain_recurring_charges(20).await.unwrap(), 2);
    assert_eq!((w.state(&next).await, w.sent(&next).await), (OrderState::Paid, 1));
    w.assert_held(&broken).await;

    let mended = "ALTER TABLE store.orders DROP CONSTRAINT broken";
    sqlx::query(mended).execute(&w.k.pool).await.unwrap();
    w.work().await;
    assert_eq!((w.state(&broken).await, w.sent(&broken).await), (OrderState::Paid, 1));
    w.k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn of_two_workers_on_one_charge_only_the_later_one_is_heard() {
    let Some(w) = World::new().await else { return };
    let o = w.charging().await;
    let (svc, id) = (w.svc(), Some(o.id.as_str()));
    w.event(&o, "store").await;
    let (one, other) = tokio::join!(svc.claim_charge(id), svc.claim_charge(id));
    let mut claims = [one.unwrap(), other.unwrap()].into_iter().flatten();
    let early = claims.next().unwrap();
    assert!(claims.next().is_none(), "a due charge is one worker's");

    // The first one has its answer, and before it writes it down the event brings a second one.
    let open = svc.ask(&early).await;
    w.bank.ends(&o.id, ChargeState::Declined);
    w.event(&o, "store").await;
    let late = svc.claim_charge(id).await.unwrap().unwrap();
    let declined = svc.ask(&late).await;
    svc.record_told(&early, open).await.unwrap();
    svc.record_told(&late, declined).await.unwrap();
    let given_up = RecurringCharge::GivenUp {
        declined: Some(ChargeDecline::NoFunds),
    };
    assert_eq!((w.charge(&o).await, w.stock().await), (given_up, 100));

    // The answer of the first comes after the second has ended the charge.
    let o = w.charging().await;
    let id = Some(o.id.as_str());
    w.event(&o, "store").await;
    let early = svc.claim_charge(id).await.unwrap().unwrap();
    let open = svc.ask(&early).await;
    w.bank.ends(&o.id, ChargeState::Succeeded);
    w.told(&o).await;
    svc.record_told(&early, open).await.unwrap();
    let kept: (String, bool) =
        sqlx::query_as("SELECT state, next_attempt_at IS NULL FROM store.recurring_charges WHERE order_id = $1")
            .bind(&o.id)
            .fetch_one(&w.k.pool)
            .await
            .unwrap();
    assert_eq!(kept, ("paid".to_owned(), true));
    assert_eq!((w.charge(&o).await, w.sent(&o).await), (RecurringCharge::Paid, 1));
    w.k.close().await;
}
