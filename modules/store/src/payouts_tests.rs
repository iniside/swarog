use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use opsapi::Status;
use paymentsapi::{
    ChargeState, Handed, PayoutCharge, PayoutLine, PayoutLineKind as Kind, PayoutLook, PayoutReason, PayoutState,
    RefundState,
};
use storeapi::{Order, OrderState};
use storeevents::RefundReason;

use super::*;
use crate::delivery::tests::CURRENCY;
use crate::order_delivery::tests::PRICE;
use crate::order_tests::payment;
use crate::partial_refund_tests::ask;
use crate::recurring_charges::tests::World;
use crate::{PaidOutcome, VerifiedPayment, VerifiedReversal};

pub(crate) const TOTAL: i64 = 900 + PRICE;

/// The payouts of a `payments` that a test makes answer. It gives two lines a page.
#[derive(Default)]
pub(crate) struct Till {
    held: Mutex<BTreeMap<String, (Payout, Vec<PayoutLine>)>>,
    /// Where each page it was asked for starts.
    asked: Mutex<Vec<Option<i64>>>,
    /// What every call fails with.
    pub(crate) fails: Mutex<Option<Error>>,
    /// No call ever returns.
    hangs: AtomicBool,
    pub(crate) looks: Mutex<Vec<PayoutLook>>,
    /// What each press handed over, and whether it wanted the line that fits nothing.
    pub(crate) pressed: Mutex<Vec<(Vec<Handed>, bool)>>,
}

impl Till {
    async fn here(&self) -> Result<(), Error> {
        if self.hangs.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.fails.lock().unwrap().clone().map_or(Ok(()), Err)
    }

    /// A payout `id` of the pretended provider with these lines, closed.
    pub(crate) fn pays(&self, id: &str, lines: Vec<PayoutLine>) {
        let payout = Payout {
            id: id.into(),
            provider: "fake".into(),
            reference: format!("po-{id}"),
            currency: "PLN".into(),
            net: lines.iter().map(|l| l.net).sum(),
            arrives_on: "2027-01-31".into(),
            state: PayoutState::Closed,
            reason: None,
            detail: None,
            closed_at: Some("2027-01-30T10:00:00.000Z".into()),
            failed_at: None,
        };
        self.held.lock().unwrap().insert(id.into(), (payout, lines));
    }

    pub(crate) fn put(&self, id: &str, change: impl FnOnce(&mut Payout)) {
        change(&mut self.held.lock().unwrap().get_mut(id).unwrap().0);
    }

    pub(crate) fn hangs(&self) {
        self.hangs.store(true, Ordering::SeqCst);
    }

    fn asked(&self) -> Vec<Option<i64>> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Payouts for Till {
    async fn payout(&self, id: String) -> Result<Option<Payout>, Error> {
        self.here().await?;
        Ok(self.held.lock().unwrap().get(&id).map(|(payout, _)| payout.clone()))
    }

    async fn payout_lines(&self, id: String, after: Option<i64>, limit: u32) -> Result<PayoutLinesAnswer, Error> {
        self.here().await?;
        assert!((1..=MAX_PAYOUT_LINES).contains(&limit));
        self.asked.lock().unwrap().push(after);
        let held = self.held.lock().unwrap();
        let Some((payout, lines)) = held.get(&id) else {
            return Ok(PayoutLinesAnswer::NoSuchPayout);
        };
        if payout.closed_at.is_none() {
            return Ok(PayoutLinesAnswer::NotClosed);
        }
        let from = after.unwrap_or(0) as usize;
        let to = lines.len().min(from + 2);
        Ok(PayoutLinesAnswer::Lines(PayoutLinePage {
            lines: lines[from..to].to_vec(),
            next: (to < lines.len()).then_some(to as i64),
        }))
    }

    async fn payout_looks(&self) -> Result<Vec<PayoutLook>, Error> {
        self.here().await?;
        Ok(self.looks.lock().unwrap().clone())
    }

    /// Pays each payment and refund out once, as `payments` does.
    async fn pretend(&self, handed: Vec<Handed>, stray: bool) -> Result<Vec<String>, Error> {
        self.here().await?;
        let mut pressed = self.pressed.lock().unwrap();
        let known: Vec<Handed> = pressed.iter().flat_map(|(handed, _)| handed.clone()).collect();
        let fresh = handed.iter().any(|h| !known.contains(h));
        pressed.push((handed, stray));
        Ok(if fresh {
            vec![format!("ppo-{}", pressed.len())]
        } else {
            Vec::new()
        })
    }
}

/// A line of `amount` for the payment `paid`, whose own amount is the same in the currency of the orders.
pub(crate) fn line(reference: &str, kind: Kind, amount: i64, paid: &str) -> PayoutLine {
    let away = matches!(kind, Kind::Refund | Kind::Dispute);
    let signed = if away { -amount } else { amount };
    PayoutLine {
        reference: reference.into(),
        kind,
        provider_kind: "words".into(),
        amount: signed,
        fee: 3,
        net: signed - 3,
        own_amount: Some(amount),
        own_currency: Some(CURRENCY.into()),
        payment_ref: Some(paid.into()),
        refund_ref: None,
        charge: None,
        made_at: "2027-01-29T10:00:00.000Z".into(),
    }
}

fn refund(reference: &str, kind: Kind, amount: i64, paid: &str, refund_ref: &str) -> PayoutLine {
    PayoutLine {
        refund_ref: Some(refund_ref.into()),
        ..line(reference, kind, amount, paid)
    }
}

/// The line is of the charge `key` that `caller` asked for.
pub(crate) fn charged(line: PayoutLine, caller: &str, key: &str) -> PayoutLine {
    PayoutLine {
        charge: Some(PayoutCharge {
            id: format!("charge-{key}"),
            caller: caller.into(),
            key: key.into(),
        }),
        ..line
    }
}

pub(crate) struct Desk {
    pub(crate) w: World,
    pub(crate) till: Arc<Till>,
}

/// Reference, order and difference.
type Found = (String, Option<String>, Option<String>);

impl Desk {
    pub(crate) async fn new() -> Option<Desk> {
        let w = World::new().await?;
        let till = Arc::new(Till::default());
        w.svc().connect_payouts(till.clone());
        Some(Desk { w, till })
    }

    pub(crate) async fn heard(&self, id: &str) {
        let mut conn = self.w.k.pool.acquire().await.unwrap();
        heard(&mut conn, id, "fake").await.unwrap();
    }

    /// The event arrives and the worker runs.
    pub(crate) async fn told(&self, id: &str) {
        self.heard(id).await;
        self.w.svc().drain_payouts(50).await.unwrap();
    }

    pub(crate) async fn run(&self, sql: &'static str) {
        sqlx::query(sql).execute(&self.w.k.pool).await.unwrap();
    }

    pub(crate) async fn due(&self) {
        self.run(
            "UPDATE store.payouts SET next_attempt_at = now() - interval '1 minute' WHERE next_attempt_at IS NOT NULL",
        )
        .await;
    }

    /// State, whether all lines are here, how many are, and whether it is asked about again.
    async fn standing(&self, id: &str) -> (Option<String>, bool, i64, bool) {
        sqlx::query_as(
            "SELECT p.state, p.copied_at IS NOT NULL, (SELECT count(*) FROM store.payout_lines l WHERE l.payout_id = p.id), \
                    p.next_attempt_at IS NOT NULL \
               FROM store.payouts p WHERE p.id = $1",
        )
        .bind(id)
        .fetch_one(&self.w.k.pool)
        .await
        .unwrap()
    }

    async fn error(&self, id: &str) -> Option<String> {
        sqlx::query_scalar("SELECT last_error FROM store.payouts WHERE id = $1")
            .bind(id)
            .fetch_one(&self.w.k.pool)
            .await
            .unwrap()
    }

    async fn found(&self, id: &str) -> Vec<Found> {
        sqlx::query_as(
            "SELECT line_ref, order_id, difference FROM store.payout_lines WHERE payout_id = $1 ORDER BY idx",
        )
        .bind(id)
        .fetch_all(&self.w.k.pool)
        .await
        .unwrap()
    }

    /// An order with the payment that was told for it: of `amount`, else what it costs.
    async fn paid_with(&self, amount: Option<i64>, expected: PaidOutcome) -> (Order, String) {
        let o = self.w.open().await;
        let fact = VerifiedPayment {
            amount: amount.unwrap_or(o.total),
            ..payment(&o)
        };
        let paid = fact.payment_ref.clone();
        assert_eq!(self.w.svc().mark_paid(fact).await.unwrap(), expected);
        (o, paid)
    }

    pub(crate) async fn paid(&self) -> (Order, String) {
        self.paid_with(None, PaidOutcome::Paid).await
    }

    /// The whole payment went back.
    async fn returned(&self, o: &Order, paid: &str) {
        let fact = VerifiedReversal {
            order_id: o.id.clone(),
            provider: "fake".into(),
            payment_ref: paid.into(),
            reversal_ref: format!("last-{}", o.id),
            reason: RefundReason::Refund,
        };
        self.w.svc().apply_reversal(&fact).await.unwrap();
    }

    async fn assert_found(&self, id: &str, expected: &[(&str, Option<&Order>, Option<&str>)]) {
        let expected: Vec<Found> = expected
            .iter()
            .map(|(line, o, difference)| ((*line).into(), o.map(|o| o.id.clone()), difference.map(str::to_owned)))
            .collect();
        assert_eq!(self.found(id).await, expected);
    }
}

fn closed(lines: i64) -> (Option<String>, bool, i64, bool) {
    (Some("closed".into()), true, lines, false)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_is_put_beside_its_order_and_says_what_does_not_fit() {
    let Some(d) = Desk::new().await else { return };
    let (good, good_ref) = d.paid().await;
    let (wrong, wrong_ref) = d.paid_with(Some(TOTAL - 1), PaidOutcome::Mismatch).await;
    let second = VerifiedPayment {
        payment_ref: "second".into(),
        ..payment(&good)
    };
    assert_eq!(d.w.svc().mark_paid(second).await.unwrap(), PaidOutcome::Mismatch);
    let before = d.w.state(&good).await;

    let foreign = PayoutLine {
        own_currency: Some("EUR".into()),
        ..line("foreign", Kind::Payment, TOTAL, &good_ref)
    };
    // The payout is in another currency than the orders: only what the payment itself was counts.
    let exchanged = PayoutLine {
        amount: 250,
        net: 247,
        ..line("exchanged", Kind::Payment, TOTAL, &good_ref)
    };
    let untold = PayoutLine {
        own_amount: None,
        own_currency: None,
        ..line("untold", Kind::Payment, TOTAL, &good_ref)
    };
    let nameless = |reference, kind| PayoutLine {
        payment_ref: None,
        ..line(reference, kind, 10, "")
    };
    d.till.pays(
        "p",
        vec![
            line("fits", Kind::Payment, TOTAL, &good_ref),
            exchanged,
            line("less", Kind::Payment, TOTAL - 5, &good_ref),
            foreign,
            untold,
            line("nobody", Kind::Payment, 1_000, "nobody"),
            nameless("no payment", Kind::Payment),
            line("wrong", Kind::Payment, TOTAL - 1, &wrong_ref),
            line("second", Kind::Payment, TOTAL, "second"),
            line("dispute", Kind::Dispute, TOTAL, &good_ref),
            line("won", Kind::DisputeReturned, TOTAL, &good_ref),
            line("nobody's dispute", Kind::Dispute, 1_000, "nobody"),
            nameless("fee", Kind::Fee),
            nameless("reserve", Kind::Other),
            line("other", Kind::Other, 7, &good_ref),
            line("nobody's other", Kind::Other, 7, "nobody"),
        ],
    );
    d.told("p").await;
    assert_eq!(d.standing("p").await, closed(16));
    d.assert_found(
        "p",
        &[
            ("fits", Some(&good), None),
            ("exchanged", Some(&good), None),
            ("less", Some(&good), Some("amount")),
            ("foreign", Some(&good), Some("amount")),
            ("untold", Some(&good), Some("amount")),
            ("nobody", None, Some("no_order")),
            ("no payment", None, Some("no_order")),
            ("wrong", Some(&wrong), Some("mismatch")),
            ("second", Some(&good), Some("mismatch")),
            ("dispute", Some(&good), None),
            ("won", Some(&good), None),
            ("nobody's dispute", None, Some("no_order")),
            ("fee", None, None),
            ("reserve", None, None),
            ("other", Some(&good), None),
            ("nobody's other", None, Some("no_order")),
        ],
    )
    .await;
    assert_eq!(d.w.state(&good).await, before, "nothing here changes an order");
    let (net, reference, arrives): (i64, String, String) =
        sqlx::query_as("SELECT net, reference, arrives_on::text FROM store.payouts WHERE id = 'p'")
            .fetch_one(&d.w.k.pool)
            .await
            .unwrap();
    let told = d.till.held.lock().unwrap()["p"].0.net;
    assert_eq!(
        (net, reference.as_str(), arrives.as_str()),
        (told, "po-p", "2027-01-31")
    );
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refund_needs_the_part_or_the_whole_that_went_back() {
    let Some(d) = Desk::new().await else { return };
    let ((parted, parted_ref), (whole, whole_ref), (kept, kept_ref)) = (d.paid().await, d.paid().await, d.paid().await);
    let (wrong, wrong_ref) = d.paid_with(Some(TOTAL - 1), PaidOutcome::Mismatch).await;
    let part =
        d.w.svc()
            .request_partial_refund(&ask(&parted, &[(0, 1)], 400, 0))
            .await
            .unwrap();
    sqlx::query("UPDATE store.partial_refunds SET state = 'done', provider_ref = 'part' WHERE id = $1")
        .bind(&part.id)
        .execute(&d.w.k.pool)
        .await
        .unwrap();
    d.returned(&whole, &whole_ref).await;
    let still_held = line("held", Kind::Payment, TOTAL - 1, &wrong_ref);
    d.till.pays(
        "before",
        vec![still_held, refund("early", Kind::Refund, TOTAL - 1, &wrong_ref, "w")],
    );
    d.told("before").await;
    d.assert_found(
        "before",
        &[
            ("held", Some(&wrong), Some("mismatch")),
            ("early", Some(&wrong), Some("unknown_refund")),
        ],
    )
    .await;
    d.returned(&wrong, &wrong_ref).await;

    d.till.pays(
        "p",
        vec![
            refund("part", Kind::Refund, 400, &parted_ref, "part"),
            refund("part came back", Kind::RefundFailed, 400, &parted_ref, "part"),
            refund("other part", Kind::Refund, 399, &parted_ref, "part"),
            refund("made outside", Kind::Refund, 100, &parted_ref, "outside"),
            refund("first piece", Kind::Refund, 900, &whole_ref, "first"),
            refund(
                "last piece",
                Kind::Refund,
                PRICE,
                &whole_ref,
                &format!("last-{}", whole.id),
            ),
            refund("too much", Kind::Refund, TOTAL + 1, &whole_ref, "first"),
            refund("never", Kind::Refund, TOTAL, &kept_ref, "x"),
            refund("nobody", Kind::Refund, 5, "nobody", "x"),
            refund("wrong back", Kind::Refund, TOTAL - 1, &wrong_ref, "w"),
            line("wrong", Kind::Payment, TOTAL - 1, &wrong_ref),
        ],
    );
    d.told("p").await;
    d.assert_found(
        "p",
        &[
            ("part", Some(&parted), None),
            ("part came back", Some(&parted), None),
            ("other part", Some(&parted), Some("amount")),
            ("made outside", Some(&parted), Some("unknown_refund")),
            ("first piece", Some(&whole), None),
            ("last piece", Some(&whole), None),
            ("too much", Some(&whole), Some("amount")),
            ("never", Some(&kept), Some("unknown_refund")),
            ("nobody", None, Some("no_order")),
            ("wrong back", Some(&wrong), None),
            ("wrong", Some(&wrong), Some("mismatch")),
        ],
    )
    .await;
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_of_a_charge_is_matched_by_the_charge_and_only_when_it_is_ours() {
    let Some(d) = Desk::new().await else { return };
    let (o, parted) = (d.w.paid().await, d.w.paid().await);
    d.w.svc()
        .request_partial_refund(&ask(&parted, &[(0, 1)], 400, 0))
        .await
        .unwrap();
    d.w.give_back().await;
    d.w.bank.turn(&parted.id, RefundState::Waiting, RefundState::Made);
    d.w.told(&parted).await;
    let made = d.w.bank.refunds(&parted.id)[0].refund_ref.clone().unwrap();
    // An order whose payment at the provider has the reference the charges below have there.
    let (plain, plain_ref) = d.paid().await;

    let ours = |line, o: &Order| charged(line, "store", &o.id);
    d.till.pays(
        "p",
        vec![
            ours(line("ours", Kind::Payment, TOTAL, &plain_ref), &o),
            ours(line("less", Kind::Payment, TOTAL - 5, "ch"), &o),
            ours(refund("part", Kind::Refund, 400, "ch", &made), &parted),
            ours(refund("unknown", Kind::Refund, 400, "ch", "x"), &o),
            charged(line("lost", Kind::Payment, 10, &plain_ref), "store", "no order"),
            charged(line("theirs", Kind::Payment, 10, &plain_ref), "loyalty", &o.id),
            charged(
                refund("theirs back", Kind::Refund, 10, &plain_ref, &made),
                "loyalty",
                &o.id,
            ),
            line("plain", Kind::Payment, TOTAL, &plain_ref),
        ],
    );
    d.told("p").await;
    d.assert_found(
        "p",
        &[
            ("ours", Some(&o), None),
            ("less", Some(&o), Some("amount")),
            ("part", Some(&parted), None),
            ("unknown", Some(&o), Some("unknown_refund")),
            ("lost", None, Some("no_order")),
            ("theirs", None, None),
            ("theirs back", None, None),
            ("plain", Some(&plain), None),
        ],
    )
    .await;
    let theirs: Vec<String> = sqlx::query_scalar("SELECT line_ref FROM store.payout_lines WHERE not_ours ORDER BY idx")
        .fetch_all(&d.w.k.pool)
        .await
        .unwrap();
    assert_eq!(theirs, ["theirs", "theirs back"]);
    d.w.k.close().await;
}

/// Five payments of nobody: three pages.
fn five() -> Vec<PayoutLine> {
    (0..5)
        .map(|n| line(&format!("l{n}"), Kind::Payment, 100 + n, "nobody"))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_goes_on_where_it_stopped_and_no_line_comes_twice() {
    let Some(d) = Desk::new().await else { return };
    d.till.pays("p", five());
    d.heard("p").await;
    assert_eq!(d.w.svc().drain_payouts(1).await.unwrap(), 1);
    assert_eq!(d.standing("p").await, (Some("closed".into()), false, 2, true));

    // Two workers hold the second page, as the lease of the first one ran out. Its late answer writes nothing.
    let late = d.w.svc().claim_payout().await.unwrap().unwrap();
    let late_answer = d.w.svc().ask_payout(&late).await;
    d.due().await;
    let claimed = d.w.svc().claim_payout().await.unwrap().unwrap();
    let answer = d.w.svc().ask_payout(&claimed).await;
    d.w.svc().record_payout(&claimed, answer).await.unwrap();
    d.w.svc().record_payout(&late, late_answer).await.unwrap();
    assert_eq!(d.standing("p").await, (Some("closed".into()), false, 4, true));

    d.w.svc().drain_payouts(50).await.unwrap();
    assert_eq!(d.standing("p").await, closed(5));
    assert_eq!(d.till.asked(), [None, Some(2), Some(2), Some(4)]);

    // The event again, while nothing is copied and while it is asked.
    let before = d.found("p").await;
    d.told("p").await;
    d.heard("p").await;
    let claimed = d.w.svc().claim_payout().await.unwrap().unwrap();
    let answer = d.w.svc().ask_payout(&claimed).await;
    d.heard("p").await;
    d.w.svc().record_payout(&claimed, answer).await.unwrap();
    assert!(d.standing("p").await.3, "the event after the question has its own turn");
    d.told("p").await;
    assert_eq!((d.standing("p").await, d.found("p").await), (closed(5), before));
    assert_eq!(d.till.asked().len(), 4);

    // Copied from the beginning once more, it is the same.
    d.run("UPDATE store.payouts SET copied_at = NULL").await;
    d.told("p").await;
    assert_eq!(d.standing("p").await, closed(5));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payments_that_is_away_or_older_is_asked_again() {
    let Some(d) = Desk::new().await else { return };
    d.heard("p").await;
    let older = Error {
        status: Status::NotFound,
        msg: "unknown method".into(),
    };
    for (error, lines) in [(Error::unavailable("away"), 0), (older.clone(), 0), (older, 2)] {
        if lines > 0 {
            // It is gone in the middle of the lines.
            *d.till.fails.lock().unwrap() = None;
            d.till.pays("p", five());
            d.due().await;
            d.w.svc().drain_payouts(1).await.unwrap();
        }
        *d.till.fails.lock().unwrap() = Some(error.clone());
        d.due().await;
        d.w.svc().drain_payouts(50).await.unwrap();
        let state = (lines > 0).then(|| "closed".to_owned());
        assert_eq!(d.standing("p").await, (state, false, lines, true));
        assert_eq!(d.error("p").await, Some(error.msg));
        assert_eq!(
            d.w.svc().drain_payouts(50).await.unwrap(),
            0,
            "it waits before it asks again"
        );
    }

    *d.till.fails.lock().unwrap() = None;
    d.due().await;
    d.w.svc().drain_payouts(50).await.unwrap();
    assert_eq!((d.standing("p").await, d.error("p").await), (closed(5), None));

    // One that payments does not know, and one whose lines it does not give, are no answers either.
    d.told("unknown").await;
    assert_eq!(d.standing("unknown").await, (None, false, 0, true));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_payout_is_complete_only_when_it_is_closed_and_adds_up() {
    let Some(d) = Desk::new().await else { return };
    for id in ["p", "never closed", "short"] {
        d.till.pays(id, five());
    }
    for id in ["p", "never closed"] {
        d.till.put(id, |p| {
            (p.state, p.reason, p.closed_at) = (PayoutState::Reading, Some(PayoutReason::NotAddingUp), None);
        });
        d.told(id).await;
        assert_eq!(d.standing(id).await, (Some("reading".into()), false, 0, false));
    }
    let reason: String = sqlx::query_scalar("SELECT reason FROM store.payouts WHERE id = 'p'")
        .fetch_one(&d.w.k.pool)
        .await
        .unwrap();
    assert_eq!((reason.as_str(), d.till.asked().len()), ("not_adding_up", 0));

    d.till.pays("p", five());
    d.told("p").await;
    assert_eq!(d.standing("p").await, closed(5));

    // Failed after it had closed, it keeps its lines; before, it never had any.
    d.till.put("p", |p| {
        (p.state, p.failed_at) = (PayoutState::Failed, Some("2027-02-02T10:00:00.000Z".into()));
    });
    d.till.put("never closed", |p| p.state = PayoutState::Failed);
    d.told("p").await;
    d.told("never closed").await;
    assert_eq!(d.standing("p").await, (Some("failed".into()), true, 5, false));
    assert_eq!(
        d.standing("never closed").await,
        (Some("failed".into()), false, 0, false)
    );

    // Read again from its first page, it waits longer each time, for all that each of its pages came.
    d.till.put("short", |p| p.net += 1);
    d.heard("short").await;
    for round in 1..=3 {
        d.due().await;
        assert_eq!(d.w.svc().drain_payouts(50).await.unwrap(), 3);
        assert_eq!(d.standing("short").await, (Some("closed".into()), false, 5, true));
        assert!(d.error("short").await.unwrap().contains("do not add up"));
        let (attempts, wait): (i32, f64) = sqlx::query_as(
            "SELECT attempts, extract(epoch FROM next_attempt_at - updated_at)::float8 FROM store.payouts WHERE id = 'short'",
        )
        .fetch_one(&d.w.k.pool)
        .await
        .unwrap();
        assert_eq!((attempts, wait), (round, backoff_secs(round)));
    }
    d.till.put("short", |p| p.net -= 1);
    d.due().await;
    d.w.svc().drain_payouts(50).await.unwrap();
    assert_eq!(d.standing("short").await, closed(5));
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_payments_that_hangs_holds_up_no_refund_and_no_charge() {
    let Some(d) = Desk::new().await else { return };
    let (refunded, charged) = (d.w.open().await, d.w.charging().await);
    let session = d.w.press(&refunded, "fake").await.unwrap();
    d.w.pay(&session, &refunded).await;
    d.w.svc().request_refund(&refunded.id).await.unwrap();
    d.w.bank.ends(&charged.id, ChargeState::Succeeded);
    d.w.event(&charged, "store").await;
    d.till.hangs();
    d.heard("p").await;

    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = crate::reconcile::spawn_worker(d.w.k.s.svc().clone(), stopped);
    let done = async {
        while (d.w.state(&refunded).await, d.w.state(&charged).await) != (OrderState::Refunded, OrderState::Paid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    let attempts = || async {
        sqlx::query_scalar::<_, i32>("SELECT attempts FROM store.payouts WHERE id = 'p'")
            .fetch_one(&d.w.k.pool)
            .await
            .unwrap()
    };
    // The lane of the payouts may come to its row after the others have ended.
    let both = async {
        done.await;
        while attempts().await == 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    // Half of what one question may take.
    let in_time = tokio::time::timeout(Duration::from_secs(5), both).await;
    let attempts = attempts().await;
    crate::reconcile::stop_worker(stop, worker).await;
    assert!(in_time.is_ok(), "the other work waited for the payout");
    assert_eq!(attempts, 1, "the payout was being asked about meanwhile");
    d.w.k.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_line_of_an_order_with_a_card_is_compared_with_the_provider_s_part() {
    let Some(d) = Desk::new().await else { return };
    let o = d.w.open().await;
    sqlx::query(
        "INSERT INTO store.order_cards (order_id, user_id, card_id, currency, state, at_most, least_left, amount) \
         VALUES ($1, 'u', 'c', $2, 'held', 100, 0, 100)",
    )
    .bind(&o.id)
    .bind(CURRENCY)
    .execute(&d.w.k.pool)
    .await
    .unwrap();
    let fact = VerifiedPayment {
        amount: TOTAL - 100,
        ..payment(&o)
    };
    let paid = fact.payment_ref.clone();
    assert_eq!(d.w.svc().mark_paid(fact).await.unwrap(), PaidOutcome::Paid);
    let part =
        d.w.svc()
            .request_partial_refund(&ask(&o, &[], TOTAL - 30, 0))
            .await
            .unwrap();
    sqlx::query("UPDATE store.partial_refunds SET state = 'done', provider_ref = 'part' WHERE id = $1")
        .bind(&part.id)
        .execute(&d.w.k.pool)
        .await
        .unwrap();
    d.till.pays(
        "p",
        vec![
            line("rest", Kind::Payment, TOTAL - 100, &paid),
            line("whole", Kind::Payment, TOTAL, &paid),
            refund("part", Kind::Refund, TOTAL - 100, &paid, "part"),
            refund("with the card", Kind::Refund, TOTAL - 30, &paid, "part"),
        ],
    );
    d.told("p").await;
    d.assert_found(
        "p",
        &[
            ("rest", Some(&o), None),
            ("whole", Some(&o), Some("amount")),
            ("part", Some(&o), None),
            ("with the card", Some(&o), Some("amount")),
        ],
    )
    .await;
    d.w.k.close().await;
}
