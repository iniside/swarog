//! Charging a recurring order through the module `payments`: the charge is recorded as the order's payment session at an
//! internal provider before it is asked for, a worker follows it to its end, and an event only makes the worker ask. What goes
//! back of it is in `charge_returns`.
//!
//! While a charge stands the order and its stock end at `infinity`, so the sweep, the stock and an older store leave them
//! alone, and `infinity` on a pending order says that it is being charged.

use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use opsapi::{Error, Status};
use paymentsapi::{CancelAnswer, Charge, ChargeAnswer, ChargeState, Charges, DeclineReason, NewCharge};
use sqlx::PgConnection;
use storeapi::{ChargeDecline, ChargeRefusal, RecurringCharge, ORDER_BEING_CHARGED};

use crate::charge_returns::{self, may_be_returned};
use crate::orders::{keep_mismatch_on, VerifiedPayment, CANCEL_ORDER_SQL, LOCK_ORDER_PRODUCTS_SQL};
use crate::payment_methods::Method;
use crate::payments::{
    CheckoutOrder, PartRefusal, PaymentProvider, PaymentStatus, ProviderError, ProviderRefund, ProviderSession,
    RefundQuery, RefundRequest, StatusQuery, VerifiedEvent,
};
use crate::refunds::{backoff_secs, JOB_LEASE};
use crate::service::{internal, Service};
use crate::PaidOutcome;

/// The internal provider: the name charges have in the tables of payments. No customer sees or chooses it.
pub(crate) const CHARGED: &str = "payments";

/// The word the store calls `payments` with.
pub(crate) const CALLER: &str = "store";

/// Byte cap on the id of a saved method.
pub const MAX_METHOD_ID_BYTES: usize = 128;

const ANSWER_LIMIT: Duration = Duration::from_secs(10);

/// How long a request to charge whose answer was lost may still arrive at `payments`.
const ASK_ON_ITS_WAY: Duration = Duration::from_secs(120);

pub(crate) const CHARGE_CHANGED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.payments-charge-changed.v1",
    start: bus::StartPosition::Genesis,
};

pub(crate) const CHARGE_REVERSED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "store.payments-charge-reversed.v1",
    start: bus::StartPosition::Genesis,
};

/// The charge of an order; its key at `payments` is the order's id, so an order is charged at most once.
/// `asked`: it may not exist yet. `standing`: `payments` has it. `cancelling`: with `give_up` for the order to be given up, without
/// for the customer to pay by hand. The others are ends; after `refused` no charge was made and another method may be asked.
/// `time_left` is what the order had left when the charge began. Nothing is to be asked while `next_attempt_at` is null.
pub(crate) const RECURRING_CHARGES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.recurring_charges (
	order_id        text        CONSTRAINT recurring_charges_pkey PRIMARY KEY REFERENCES store.orders (id) ON DELETE CASCADE,
	method_id       text        NOT NULL,
	state           text        NOT NULL
		CHECK (state IN ('asked', 'standing', 'cancelling', 'paid', 'unpaid', 'by_hand', 'refused')),
	give_up         boolean     NOT NULL DEFAULT false,
	reason          text,
	time_left       interval    NOT NULL,
	asked_at        timestamptz NOT NULL DEFAULT now(),
	attempts        integer     NOT NULL DEFAULT 0,
	generation      integer     NOT NULL DEFAULT 0,
	next_attempt_at timestamptz DEFAULT now(),
	last_error      text,
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now()
);
"#;

pub(crate) const RECURRING_CHARGES_FUNCTIONS_DDL: &str = r#"
-- Records the charge of an open recurring order that has no payment session, as its session. The products are locked
-- first: an ended hold may already be another order's.
CREATE OR REPLACE FUNCTION store.begin_recurring_charge(p_order text, p_method text, p_provider text) RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_left interval;
BEGIN
	PERFORM 1 FROM store.products p
	 WHERE p.id IN (SELECT l.product_id FROM store.order_lines l WHERE l.order_id = p_order)
	 ORDER BY p.id FOR NO KEY UPDATE;
	PERFORM 1 FROM store.orders o WHERE o.id = p_order FOR UPDATE;
	IF EXISTS (SELECT 1 FROM store.payment_sessions s WHERE s.order_id = p_order)
	   OR EXISTS (SELECT 1 FROM store.recurring_charges c WHERE c.order_id = p_order AND c.state <> 'refused') THEN
		RETURN false;
	END IF;
	SELECT o.expires_at - clock_timestamp() INTO v_left
	  FROM store.orders o JOIN store.recurring_orders r ON r.order_id = o.id
	 WHERE o.id = p_order AND o.state = 'pending' AND o.expires_at > clock_timestamp() AND r.by_hand_at IS NULL;
	IF NOT FOUND THEN
		RETURN false;
	END IF;
	INSERT INTO store.payment_sessions (order_id, provider, session_id) VALUES (p_order, p_provider, p_order);
	INSERT INTO store.recurring_charges AS c (order_id, method_id, state, time_left)
	VALUES (p_order, p_method, 'asked', v_left)
	ON CONFLICT (order_id) DO UPDATE
	   SET method_id = EXCLUDED.method_id, state = 'asked', reason = NULL, time_left = EXCLUDED.time_left, attempts = 0,
	       generation = c.generation + 1, next_attempt_at = now(), last_error = NULL, updated_at = now();
	UPDATE store.orders SET expires_at = 'infinity', updated_at = now() WHERE id = p_order;
	UPDATE store.reservations SET expires_at = 'infinity' WHERE hold_id = p_order;
	RETURN true;
END
$fn$;
"#;

/// The time a request was sent is kept only for one that will be sent. `failed` and `given_back` are read before `payments` is
/// asked, so its answer is newer than they are.
const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT order_id FROM store.recurring_charges \
   WHERE next_attempt_at <= now() AND ($2::text IS NULL OR order_id = $2) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE store.recurring_charges c \
   SET attempts = c.attempts + 1, generation = c.generation + 1, \
       next_attempt_at = now() + make_interval(secs => $1), \
       asked_at = CASE WHEN c.state = 'asked' AND o.state = 'pending' THEN clock_timestamp() ELSE c.asked_at END \
  FROM due JOIN store.orders o ON o.id = due.order_id WHERE c.order_id = due.order_id \
RETURNING c.order_id, c.method_id, c.state, c.give_up, c.attempts, c.generation, \
          c.asked_at <= now() - make_interval(secs => $3) AS settled, o.state = 'pending' AS pending, \
          o.user_id, store.provider_due(o.id) AS due, o.currency, \
          (SELECT n.number FROM store.order_numbers n WHERE n.order_id = o.id) AS number, \
          ARRAY(SELECT r.id FROM store.partial_refunds r WHERE r.order_id = o.id AND r.state = 'failed') AS failed, \
          EXISTS (SELECT 1 FROM store.order_reversals v \
                   WHERE v.order_id = o.id AND v.reason = 'refund' AND v.provider = $4) \
          OR EXISTS (SELECT 1 FROM store.mismatch_returns r \
                      WHERE r.provider = $4 AND r.payment_ref = o.id \
                        AND NOT EXISTS (SELECT 1 FROM store.payment_mismatches m \
                                         WHERE m.provider = r.provider AND m.payment_ref = r.payment_ref)) AS given_back";

const FENCE_SQL: &str = "SELECT generation FROM store.recurring_charges WHERE order_id = $1 FOR UPDATE";

/// Ends the pass of the claim; without `$5` nothing more is to be asked.
const MOVE_SQL: &str = "\
UPDATE store.recurring_charges \
   SET state = $3, reason = COALESCE($4, reason), next_attempt_at = now() + make_interval(secs => $5), last_error = $6, \
       attempts = CASE WHEN state = $3 THEN attempts ELSE 0 END, updated_at = now() \
 WHERE order_id = $1 AND generation = $2";

const LET_GO_SQL: &str = "DELETE FROM store.payment_sessions WHERE order_id = $1 AND provider = $2";

const GIVE_TIME_BACK_SQL: &str = "\
WITH o AS ( \
  UPDATE store.orders SET updated_at = now(), \
         expires_at = now() + (SELECT c.time_left FROM store.recurring_charges c WHERE c.order_id = $1) \
   WHERE id = $1 AND state = 'pending' RETURNING expires_at \
) \
UPDATE store.reservations SET expires_at = o.expires_at FROM o WHERE hold_id = $1";

const ASK_GIVE_UP_SQL: &str = "\
UPDATE store.recurring_charges SET state = 'cancelling', give_up = true, attempts = 0, generation = generation + 1, \
       next_attempt_at = now(), updated_at = now() \
 WHERE order_id = $1 AND state IN ('asked', 'standing', 'cancelling') AND NOT give_up";

/// A later generation, so a pass that asked before the change does not end the row's turn.
const WAKE_SQL: &str = "\
UPDATE store.recurring_charges SET generation = generation + 1, next_attempt_at = now(), attempts = 0 WHERE order_id = $1";

const STANDING_SQL: &str = "\
SELECT o.state, o.expires_at > now(), c.state, c.reason, \
       EXISTS (SELECT 1 FROM store.payment_sessions s WHERE s.order_id = o.id) \
  FROM store.orders o JOIN store.recurring_orders r ON r.order_id = o.id \
  LEFT JOIN store.recurring_charges c ON c.order_id = o.id WHERE o.id = $1";

#[derive(sqlx::FromRow)]
struct Claimed {
    order_id: String,
    method_id: String,
    state: String,
    give_up: bool,
    attempts: i32,
    generation: i32,
    /// No request to charge can be on its way any more.
    settled: bool,
    pending: bool,
    user_id: String,
    due: i64,
    currency: String,
    number: Option<String>,
    /// The order's partial refunds that had failed.
    failed: Vec<String>,
    /// The whole payment had gone back.
    given_back: bool,
}

impl Claimed {
    fn ended(&self) -> bool {
        matches!(self.state.as_str(), "paid" | "unpaid" | "by_hand" | "refused")
    }

    /// An order that an older store gave up has its charge cancelled too.
    fn cancelling(&self) -> bool {
        self.state == "cancelling" || !self.pending
    }
}

/// What `payments` said about the charge of an order.
enum Told {
    Charge(Charge),
    /// It has no charge under the key.
    Nothing,
    Refused(ChargeRefusal),
}

/// The state, reason and pause of a row after a pass.
struct Next<'a> {
    state: &'a str,
    reason: Option<&'a str>,
    after_secs: Option<f64>,
    error: Option<&'a str>,
}

impl<'a> Next<'a> {
    fn end(state: &'a str, reason: Option<&'a str>) -> Next<'a> {
        Next {
            state,
            reason,
            after_secs: None,
            error: None,
        }
    }
}

pub(crate) fn being_charged() -> Error {
    Error::conflict(format!(
        "{ORDER_BEING_CHARGED}: the order is being paid with a saved card"
    ))
}

/// Only an `Ok` is an answer; anything else is asked again.
pub(crate) async fn answer<T>(call: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    tokio::time::timeout(ANSWER_LIMIT, call)
        .await
        .unwrap_or_else(|_| Err(Error::unavailable("no answer came in time")))
}

fn is_open(charge: &Charge) -> bool {
    matches!(charge.state, ChargeState::Waiting | ChargeState::NeedsCustomer)
}

/// In time or late.
pub(crate) fn is_paid(charge: &Charge) -> bool {
    charge.paid_late || charge.state == ChargeState::Succeeded
}

fn decline_word(reason: DeclineReason) -> &'static str {
    match reason {
        DeclineReason::NoFunds => "no_funds",
        DeclineReason::Expired => "expired",
        DeclineReason::Refused => "refused",
    }
}

fn decline_of(word: &str) -> Option<ChargeDecline> {
    match word {
        "no_funds" => Some(ChargeDecline::NoFunds),
        "expired" => Some(ChargeDecline::Expired),
        "refused" => Some(ChargeDecline::Refused),
        _ => None,
    }
}

const REFUSALS: [(&str, ChargeRefusal); 4] = [
    ("no_such_method", ChargeRefusal::NoSuchMethod),
    ("method_expired", ChargeRefusal::MethodExpired),
    ("account_deleted", ChargeRefusal::AccountDeleted),
    ("not_chargeable", ChargeRefusal::NotChargeable),
];

fn refusal_word(refusal: ChargeRefusal) -> &'static str {
    REFUSALS
        .iter()
        .find(|(_, r)| *r == refusal)
        .map_or("", |(word, _)| word)
}

/// The payment of a charge that succeeded, in time or late. Its reference is the key, which is there from the start.
fn payment_of(order_id: &str, charge: &Charge) -> VerifiedPayment {
    VerifiedPayment {
        order_id: order_id.to_owned(),
        provider: CHARGED.to_owned(),
        payment_ref: order_id.to_owned(),
        amount: charge.amount,
        currency: charge.currency.clone(),
        method: Some(Method::Card),
        session_id: Some(order_id.to_owned()),
    }
}

/// Has the charge under a key looked at soon; how it stands is asked for, never taken from the event.
pub(crate) async fn wake(conn: &mut PgConnection, caller: &str, key: &str) -> Result<(), bus::Error> {
    if caller != CALLER {
        return Ok(());
    }
    sqlx::query(WAKE_SQL)
        .bind(key)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

/// Asks for the charge of the order `$1` to be cancelled when it is on its way.
pub(crate) async fn ask_give_up_on(conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
    sqlx::query(ASK_GIVE_UP_SQL)
        .bind(order_id)
        .execute(conn)
        .await
        .map_err(internal)?;
    Ok(())
}

/// Answers from `payments` where the store asks the provider of a payment. It opens no checkout and takes no webhook.
struct Charged(Arc<dyn Charges>);

impl Charged {
    async fn found(&self, key: &str, with_returns: bool) -> Result<PaymentStatus, ProviderError> {
        let found = answer(self.0.charge_by_key(CALLER.to_owned(), key.to_owned())).await;
        Ok(match found.map_err(|e| ProviderError::Unavailable(e.msg))? {
            Some(charge) if is_paid(&charge) => {
                let paid = PaymentStatus::Paid(payment_of(key, &charge));
                match with_returns {
                    true => charge_returns::standing(key, &charge, paid)?,
                    false => paid,
                }
            }
            Some(charge) if is_open(&charge) => PaymentStatus::Open,
            _ => PaymentStatus::Expired,
        })
    }
}

#[async_trait]
impl PaymentProvider for Charged {
    fn name(&self) -> &str {
        CHARGED
    }

    async fn create_checkout(&self, _: &CheckoutOrder, _: SystemTime) -> Result<ProviderSession, ProviderError> {
        Err(ProviderError::Rejected("a charge has no checkout".into()))
    }

    async fn expire_checkout(&self, session_id: &str) -> Result<(), ProviderError> {
        let cancelled = answer(self.0.cancel_charge(CALLER.to_owned(), session_id.to_owned())).await;
        cancelled.map(|_| ()).map_err(|e| ProviderError::Unavailable(e.msg))
    }

    fn verify_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<VerifiedEvent>, ProviderError> {
        Err(ProviderError::Rejected("charges send no webhooks here".into()))
    }

    async fn refund(&self, request: &RefundRequest) -> Result<String, ProviderError> {
        charge_returns::refund(self.0.as_ref(), request).await
    }

    async fn refund_part(&self, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
        charge_returns::refund_part(self.0.as_ref(), request).await
    }

    async fn find_refund(&self, query: &RefundQuery) -> Result<Option<ProviderRefund>, ProviderError> {
        let refunds = self.list_refunds(&query.payment_ref).await?;
        Ok(refunds
            .into_iter()
            .find(|r| r.refund_id.as_ref() == Some(&query.refund_id)))
    }

    async fn list_refunds(&self, payment_ref: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
        charge_returns::list_refunds(self.0.as_ref(), payment_ref).await
    }

    async fn status(&self, query: &StatusQuery) -> Result<PaymentStatus, ProviderError> {
        let key = query.payment_ref.as_deref().unwrap_or(&query.order_id);
        self.found(key, true).await
    }

    /// Never `Reversed`: what went back is followed with the charge.
    async fn session_status(&self, _: &str, session_id: &str) -> Result<PaymentStatus, ProviderError> {
        self.found(session_id, false).await
    }
}

impl Service {
    /// Called once, before the first request.
    pub(crate) fn connect_payments(&self, charges: Arc<dyn Charges>) -> Result<(), Error> {
        let provider = Arc::new(Charged(charges.clone()));
        self.providers.write().map_err(internal)?.answer_inside(provider);
        let _ = self.charges.set(charges);
        Ok(())
    }

    pub(crate) fn charges(&self) -> Result<&dyn Charges, Error> {
        self.charges
            .get()
            .map(|charges| charges.as_ref())
            .ok_or_else(|| Error::unavailable("payments is not connected"))
    }

    pub(crate) async fn charge_recurring_order(
        &self,
        order_id: &str,
        method_id: &str,
    ) -> Result<RecurringCharge, Error> {
        if method_id.is_empty() || method_id.len() > MAX_METHOD_ID_BYTES {
            return Err(Error::invalid(format!(
                "method_id must be 1..={MAX_METHOD_ID_BYTES} bytes"
            )));
        }
        let _begun: bool = sqlx::query_scalar("SELECT store.begin_recurring_charge($1, $2, $3)")
            .bind(order_id)
            .bind(method_id)
            .bind(CHARGED)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        self.follow_charge(order_id).await?;
        self.charge_standing(order_id).await
    }

    async fn charge_standing(&self, order_id: &str) -> Result<RecurringCharge, Error> {
        type Standing = (String, bool, Option<String>, Option<String>, bool);
        let row: Option<Standing> = sqlx::query_as(STANDING_SQL)
            .bind(order_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        let Some((order, open, charge, reason, has_session)) = row else {
            return Ok(RecurringCharge::UnknownOrder);
        };
        let given_up = RecurringCharge::GivenUp {
            declined: reason.as_deref().and_then(decline_of),
        };
        Ok(match (order.as_str(), charge.as_deref()) {
            ("cancelled", _) => given_up,
            ("pending", Some("asked" | "standing" | "cancelling")) => RecurringCharge::Charging,
            ("pending", Some("unpaid")) => given_up,
            ("pending", _) if !open => RecurringCharge::GivenUp { declined: None },
            ("pending", Some("by_hand")) => RecurringCharge::ByHand,
            ("pending", _) if has_session => RecurringCharge::CheckoutOpen,
            ("pending", Some("refused")) => {
                let kept = REFUSALS.iter().find(|(word, _)| Some(*word) == reason.as_deref());
                let (_, refusal) = kept.ok_or_else(|| internal(format!("unknown refusal of a charge {reason:?}")))?;
                RecurringCharge::Refused(*refusal)
            }
            ("pending", _) => return Err(Error::unavailable("the order changed meanwhile; ask again")),
            _ => RecurringCharge::Paid,
        })
    }

    /// Follows the charge of one order while something is due: the step after a customer is needed, or after a request to
    /// give the order up, follows at once.
    pub(crate) async fn follow_charge(&self, order_id: &str) -> Result<(), Error> {
        for _ in 0..3 {
            let Some(claimed) = self.claim_charge(Some(order_id)).await? else {
                break;
            };
            // No transaction spans the question.
            let told = self.ask(&claimed).await;
            self.record_told(&claimed, told).await?;
        }
        Ok(())
    }

    /// Follows the due charges. An error ends only the turn of its own charge, which is due again after its lease.
    pub(crate) async fn drain_recurring_charges(&self, max: usize) -> Result<usize, Error> {
        for ran in 0..max {
            let Some(claimed) = self.claim_charge(None).await? else {
                return Ok(ran);
            };
            let told = self.ask(&claimed).await;
            if let Err(e) = self.record_told(&claimed, told).await {
                tracing::warn!(order_id = %claimed.order_id, error = %e.msg, "store: a charge was not recorded; asking again");
            }
        }
        Ok(max)
    }

    async fn claim_charge(&self, order_id: Option<&str>) -> Result<Option<Claimed>, Error> {
        sqlx::query_as(CLAIM_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .bind(order_id)
            .bind(ASK_ON_ITS_WAY.as_secs_f64())
            .bind(CHARGED)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)
    }

    async fn ask(&self, claimed: &Claimed) -> Result<Told, Error> {
        let charges = self.charges()?;
        let (caller, key) = (CALLER.to_owned(), claimed.order_id.clone());
        if claimed.ended() || (claimed.state == "standing" && !claimed.cancelling()) {
            let found = answer(charges.charge_by_key(caller.clone(), key.clone())).await?;
            // A request that arrived after the end is known here made a charge nobody waits for.
            if !(claimed.ended() && found.as_ref().is_some_and(is_open)) {
                return Ok(found.map_or(Told::Nothing, Told::Charge));
            }
        }
        if claimed.ended() || claimed.cancelling() {
            return Ok(match answer(charges.cancel_charge(caller, key)).await? {
                CancelAnswer::Ended(charge) | CancelAnswer::Asked(charge) => Told::Charge(charge),
                CancelAnswer::NoSuchCharge => Told::Nothing,
            });
        }
        let new = NewCharge {
            caller: caller.clone(),
            key: key.clone(),
            user_id: claimed.user_id.clone(),
            method_id: claimed.method_id.clone(),
            amount: claimed.due,
            currency: claimed.currency.clone(),
            statement: format!("Order {}", claimed.number.as_deref().unwrap_or_default()),
        };
        Ok(match answer(charges.charge(new)).await {
            Ok(ChargeAnswer::Charge(charge)) => Told::Charge(charge),
            // An earlier request for the order, with another method: its charge is the order's.
            Ok(ChargeAnswer::OtherContents) => {
                let found = answer(charges.charge_by_key(caller, key)).await?;
                Told::Charge(found.ok_or_else(|| Error::unavailable("the charge is not found under its key"))?)
            }
            Ok(ChargeAnswer::NoSuchMethod) => Told::Refused(ChargeRefusal::NoSuchMethod),
            Ok(ChargeAnswer::MethodExpired) => Told::Refused(ChargeRefusal::MethodExpired),
            Ok(ChargeAnswer::AccountDeleted) => Told::Refused(ChargeRefusal::AccountDeleted),
            Err(e) if e.status == Status::Invalid => Told::Refused(ChargeRefusal::NotChargeable),
            Err(e) => return Err(e),
        })
    }

    async fn record_told(&self, claimed: &Claimed, told: Result<Told, Error>) -> Result<(), Error> {
        let id = claimed.order_id.as_str();
        if let (true, Ok(Told::Charge(charge))) = (claimed.ended(), &told) {
            self.record_parts(id, charge, &claimed.failed).await?;
        }
        let mut tx = self.pool.begin().await.map_err(internal)?;
        // In the order every writer of an order takes them.
        sqlx::query(LOCK_ORDER_PRODUCTS_SQL)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let state: String = sqlx::query_scalar("SELECT state FROM store.orders WHERE id = $1 FOR UPDATE")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let generation: i32 = sqlx::query_scalar(FENCE_SQL)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        if generation != claimed.generation {
            return Ok(());
        }
        let pending = state == "pending";
        let again = |state, error| Next {
            state,
            reason: None,
            after_secs: Some(backoff_secs(claimed.attempts)),
            error,
        };
        let why;
        let next = match &told {
            Err(e) => {
                tracing::warn!(order_id = %id, error = %e.msg, "store: a charge has no answer; asking again");
                why = e.msg.clone();
                again(&claimed.state, Some(&why))
            }
            Ok(Told::Charge(charge)) if claimed.ended() => {
                let paid = is_paid(charge);
                if paid && claimed.state != "paid" {
                    keep_mismatch_on(&mut tx, &payment_of(id, charge), true).await?;
                }
                let told = !paid || self.apply_returns_on(&mut tx, id, charge, claimed.given_back).await?;
                if is_open(charge) {
                    again(&claimed.state, None)
                } else {
                    // The key of a refused one is used up, so another method cannot be charged under it.
                    let state = if claimed.state == "refused" {
                        "unpaid"
                    } else {
                        &claimed.state
                    };
                    if told {
                        Next::end(state, None)
                    } else {
                        again(state, Some("payments does not tell what went back of the charge"))
                    }
                }
            }
            Ok(Told::Charge(charge)) => match charge.state {
                ChargeState::NeedsCustomer if !claimed.cancelling() => Next {
                    after_secs: Some(0.0),
                    ..again("cancelling", None)
                },
                ChargeState::Waiting | ChargeState::NeedsCustomer => {
                    let asked = claimed.state == "asked";
                    again(if asked { "standing" } else { &claimed.state }, None)
                }
                ChargeState::Succeeded => {
                    let fact = payment_of(id, charge);
                    if self.mark_paid_on(&mut tx, &fact).await? == PaidOutcome::Mismatch {
                        if pending {
                            keep_mismatch_on(&mut tx, &fact, true).await?;
                        }
                        self.end_unpaid_on(&mut tx, claimed, pending, false, None).await?
                    } else {
                        Next::end("paid", None)
                    }
                }
                ChargeState::Declined | ChargeState::Cancelled | ChargeState::NotMade => {
                    let by_hand = claimed.state == "cancelling" && !claimed.give_up;
                    let reason = charge.decline_reason.map(decline_word);
                    let next = self.end_unpaid_on(&mut tx, claimed, pending, by_hand, reason).await?;
                    if charge.paid_late {
                        keep_mismatch_on(&mut tx, &payment_of(id, charge), true).await?;
                    }
                    next
                }
            },
            Ok(Told::Nothing) if claimed.ended() => Next::end(&claimed.state, None),
            Ok(Told::Nothing) if claimed.cancelling() && claimed.settled => {
                self.end_unpaid_on(&mut tx, claimed, pending, false, None).await?
            }
            Ok(Told::Nothing) => again(&claimed.state, Some("payments knows no charge of the order")),
            Ok(Told::Refused(refusal)) => {
                self.let_go_on(&mut tx, id).await?;
                sqlx::query(GIVE_TIME_BACK_SQL)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
                Next::end("refused", Some(refusal_word(*refusal)))
            }
        };
        let next = match &told {
            // Its end is written down; the next pass takes over what went back of it.
            Ok(Told::Charge(charge)) if !claimed.ended() && may_be_returned(charge) => Next {
                after_secs: Some(0.0),
                ..next
            },
            _ => next,
        };
        sqlx::query(MOVE_SQL)
            .bind(id)
            .bind(claimed.generation)
            .bind(next.state)
            .bind(next.reason)
            .bind(next.after_secs)
            .bind(next.error)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }

    /// The charge can surely bring no payment: the order is opened for paying by hand, or given up.
    async fn end_unpaid_on(
        &self,
        conn: &mut PgConnection,
        claimed: &Claimed,
        pending: bool,
        by_hand: bool,
        reason: Option<&'static str>,
    ) -> Result<Next<'static>, Error> {
        self.let_go_on(conn, &claimed.order_id).await?;
        if pending && by_hand && self.leave_to_hand_on(conn, &claimed.order_id).await? {
            return Ok(Next::end("by_hand", None));
        }
        if pending {
            sqlx::query(CANCEL_ORDER_SQL)
                .bind(&claimed.order_id)
                .execute(conn)
                .await
                .map_err(internal)?;
        }
        Ok(Next::end("unpaid", reason))
    }

    async fn let_go_on(&self, conn: &mut PgConnection, order_id: &str) -> Result<(), Error> {
        sqlx::query(LET_GO_SQL)
            .bind(order_id)
            .bind(CHARGED)
            .execute(conn)
            .await
            .map_err(internal)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "recurring_charges_tests.rs"]
pub(crate) mod tests;
