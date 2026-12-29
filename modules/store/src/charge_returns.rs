//! What went back of a charge: refunds the store asks `payments` for, refunds made at the provider behind it, and disputes.
//! They go the ways of every other provider, by [`Charged`](crate::recurring_charges); here is what `payments` says in the
//! words of those ways, and what the worker of the charges does with it.

use opsapi::Error;
use paymentsapi::{Charge, Charges, Dispute, DisputeState, Refund, RefundAnswer, RefundState};
use sqlx::PgConnection;
use storeevents::RefundReason;

use crate::payments::{
    PartRefusal, PaymentStatus, ProviderError, ProviderRefund, RefundRequest, RefundStanding, VerifiedReversal,
};
use crate::recurring_charges::{answer, is_paid, CALLER, CHARGED};
use crate::refund_problems::settle_attention_on;
use crate::service::{internal, Service};

/// Payments whose whole refund was made and failed later: the order stays refunded, the money is with us again. Gone once it
/// is given back.
pub(crate) const FAILED_RETURNS_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.failed_returns (
	provider    text        NOT NULL,
	payment_ref text        NOT NULL,
	order_id    text        NOT NULL REFERENCES store.orders (id),
	amount      bigint      NOT NULL,
	currency    text        NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT failed_returns_pkey PRIMARY KEY (provider, payment_ref)
);
"#;

pub(crate) const FAILED_RETURNS_FUNCTIONS_DDL: &str = r#"
-- The whole refund of a payment that had gone back failed: its job is parked, so an operator sees it and can ask again, and
-- a mismatched payment is held again. A job that is on its way stays. The caller holds the order's lock and settles its
-- attention.
CREATE OR REPLACE FUNCTION store.whole_refund_failed(
	p_order text, p_provider text, p_ref text, p_amount bigint, p_currency text, p_why text
) RETURNS void
LANGUAGE plpgsql VOLATILE AS $fn$
BEGIN
	IF EXISTS (SELECT 1 FROM store.orders o
	            WHERE o.id = p_order AND o.paid_provider = p_provider AND o.payment_ref = p_ref) THEN
		INSERT INTO store.failed_returns (provider, payment_ref, order_id, amount, currency)
		VALUES (p_provider, p_ref, p_order, p_amount, p_currency) ON CONFLICT DO NOTHING;
	ELSE
		INSERT INTO store.payment_mismatches (provider, payment_ref, order_id, amount, currency, created_at)
		SELECT r.provider, r.payment_ref, r.order_id, r.amount, r.currency, r.received_at
		  FROM store.mismatch_returns r WHERE r.provider = p_provider AND r.payment_ref = p_ref
		ON CONFLICT DO NOTHING;
		INSERT INTO store.order_attention (order_id, reason) VALUES (p_order, 'payment_mismatch') ON CONFLICT DO NOTHING;
	END IF;
	INSERT INTO store.payment_jobs (kind, order_id, provider, ref, amount, currency, state, last_error)
	VALUES ('refund', p_order, p_provider, p_ref, p_amount, p_currency, 'parked', p_why)
	ON CONFLICT (kind, provider, ref) DO UPDATE SET state = 'parked', last_error = p_why, updated_at = now()
	 WHERE payment_jobs.state = 'done';
END
$fn$;
"#;

/// Keeps `$3`, returned at the provider of a paid order's charge, for the operator. A lookup of the whole that is open
/// finds it by itself.
const OUTSIDE_SQL: &str = "\
INSERT INTO store.returned_payments (provider, payment_ref, order_id, reversal_ref, state, outside_amount) \
SELECT $1::text, $2::text, o.id, $4, 'settled', $3::bigint FROM store.orders o \
 WHERE o.paid_provider = $1 AND o.payment_ref = $2 \
   AND ($3::bigint > 0 OR EXISTS (SELECT 1 FROM store.returned_payments t WHERE t.provider = $1 AND t.payment_ref = $2)) \
ON CONFLICT (provider, payment_ref) DO UPDATE SET outside_amount = EXCLUDED.outside_amount, updated_at = now() \
 WHERE returned_payments.state = 'settled' AND returned_payments.outside_amount <> EXCLUDED.outside_amount";

fn away(e: Error) -> ProviderError {
    ProviderError::Unavailable(e.msg)
}

fn untold() -> ProviderError {
    ProviderError::Unavailable("payments does not tell what went back of the charge".into())
}

/// What went back of a charge.
struct Returns<'a> {
    refunds: &'a [Refund],
    disputes: &'a [Dispute],
    /// Refunds made and disputes not won.
    gone: i64,
}

impl<'a> Returns<'a> {
    /// `None` when the answer does not tell.
    fn of(charge: &'a Charge) -> Option<Returns<'a>> {
        Some(Returns {
            refunds: charge.refunds.as_ref()?,
            disputes: charge.disputes.as_ref()?,
            gone: charge.returned?,
        })
    }

    fn sum(&self, state: RefundState) -> i64 {
        self.refunds.iter().filter(|r| r.state == state).map(|r| r.amount).sum()
    }

    fn dispute(&self, state: DisputeState) -> Option<&'a Dispute> {
        self.disputes.iter().find(|d| d.state == state)
    }

    /// The refund that brought the whole payment back.
    fn whole(&self, key: &str, charge: &Charge) -> Option<VerifiedReversal> {
        let last = self.refunds.iter().rfind(|r| r.state == RefundState::Made)?;
        (self.sum(RefundState::Made) >= charge.amount).then(|| reversal(key, reference(last), RefundReason::Refund))
    }
}

fn reversal(key: &str, reversal_ref: String, reason: RefundReason) -> VerifiedReversal {
    VerifiedReversal {
        order_id: key.to_owned(),
        provider: CHARGED.to_owned(),
        payment_ref: key.to_owned(),
        reversal_ref,
        reason,
    }
}

/// The provider's reference, and until it is known that of `payments`.
fn reference(refund: &Refund) -> String {
    refund.refund_ref.as_ref().unwrap_or(&refund.id).clone()
}

fn held(key: &str, refund: &Refund) -> ProviderRefund {
    ProviderRefund {
        refund_id: refund.key.clone(),
        provider_ref: reference(refund),
        payment_ref: key.to_owned(),
        amount: refund.amount,
        currency: refund.currency.clone(),
        standing: match refund.state {
            RefundState::Waiting => RefundStanding::Pending,
            RefundState::Made => RefundStanding::Made,
            RefundState::Failed => RefundStanding::Failed("payments says that the refund failed".into()),
        },
    }
}

/// Whether something of the paid charge went back, or the answer does not tell.
pub(crate) fn may_be_returned(charge: &Charge) -> bool {
    is_paid(charge) && Returns::of(charge).is_none_or(|r| !r.refunds.is_empty() || !r.disputes.is_empty())
}

/// How the payment of a paid charge stands. An open dispute is not told: it can be won, and then a refund goes on.
pub(crate) fn standing(key: &str, charge: &Charge, paid: PaymentStatus) -> Result<PaymentStatus, ProviderError> {
    let returns = Returns::of(charge).ok_or_else(untold)?;
    let lost = || {
        let dispute = returns.dispute(DisputeState::Lost)?;
        Some(reversal(key, dispute.dispute_ref.clone(), RefundReason::Chargeback))
    };
    Ok(returns
        .whole(key, charge)
        .or_else(lost)
        .map_or(paid, PaymentStatus::Reversed))
}

async fn paid_charge(charges: &dyn Charges, key: &str) -> Result<Charge, ProviderError> {
    let found = answer(charges.charge_by_key(CALLER.to_owned(), key.to_owned())).await;
    found
        .map_err(away)?
        .ok_or_else(|| ProviderError::Unavailable("payments knows no charge of the order".into()))
}

async fn ask(charges: &dyn Charges, request: &RefundRequest) -> Result<RefundAnswer, Error> {
    answer(charges.refund_charge(
        CALLER.to_owned(),
        request.payment_ref.clone(),
        request.idempotency_key.clone(),
        request.amount,
    ))
    .await
}

/// The refund of an answer, else why this request moved no money.
fn asked(answer: RefundAnswer) -> Result<Refund, String> {
    Err(match answer {
        RefundAnswer::Refund(refund) => return Ok(refund),
        RefundAnswer::TooMuch { left } => format!("payments can give back only {left} of the charge, in minor units"),
        RefundAnswer::OtherContents => "payments has another refund under this key".into(),
        RefundAnswer::NotPaid => "payments says that the charge was not paid".into(),
        RefundAnswer::NoSuchCharge => "payments knows no such charge".into(),
    })
}

/// Asks for the whole refund. Also `Ok` while the money is held up by a dispute or is going back under another key: the
/// same request is then made again later.
pub(crate) async fn refund(charges: &dyn Charges, request: &RefundRequest) -> Result<String, ProviderError> {
    let answered = ask(charges, request).await.map_err(away)?;
    let too_much = matches!(answered, RefundAnswer::TooMuch { .. });
    match asked(answered) {
        Ok(refund) if refund.state == RefundState::Failed => {
            Err(ProviderError::Rejected("payments could not make the refund".into()))
        }
        Ok(refund) => Ok(reference(&refund)),
        Err(why) => {
            if too_much {
                let charge = paid_charge(charges, &request.payment_ref).await?;
                let returns = Returns::of(&charge).ok_or_else(untold)?;
                if returns.sum(RefundState::Waiting) > 0
                    || returns.dispute(DisputeState::Opened).is_some()
                    || returns.whole(&request.payment_ref, &charge).is_some()
                {
                    return Ok(request.payment_ref.clone());
                }
            }
            Err(ProviderError::Rejected(why))
        }
    }
}

pub(crate) async fn refund_part(charges: &dyn Charges, request: &RefundRequest) -> Result<ProviderRefund, PartRefusal> {
    let answered = ask(charges, request).await.map_err(|e| PartRefusal::Unclear(e.msg))?;
    let refund = asked(answered).map_err(PartRefusal::Refused)?;
    Ok(held(&request.payment_ref, &refund))
}

pub(crate) async fn list_refunds(charges: &dyn Charges, key: &str) -> Result<Vec<ProviderRefund>, ProviderError> {
    let charge = paid_charge(charges, key).await?;
    let refunds = charge.refunds.as_ref().ok_or_else(untold)?;
    Ok(refunds.iter().map(|r| held(key, r)).collect())
}

impl Service {
    /// Records how the partial refunds of the order stand at `payments`, in a transaction of its own. `failed` are those that
    /// had failed before it was asked.
    pub(crate) async fn record_parts(&self, order_id: &str, charge: &Charge, failed: &[String]) -> Result<(), Error> {
        let refunds = charge.refunds.iter().flatten().filter(|r| r.key.is_some());
        let refunds: Vec<ProviderRefund> = refunds.map(|r| held(order_id, r)).collect();
        if refunds.is_empty() {
            return Ok(());
        }
        let listed = self.record_listed(order_id, failed, &refunds).await?;
        listed.map(|_| ()).map_err(internal)
    }

    /// Applies what went back of the paid charge of an order, but for its partial refunds; `false` when the answer does not
    /// tell. `given_back`: the whole was known to be back with the customer before `payments` was asked. The caller locks the
    /// order.
    pub(crate) async fn apply_returns_on(
        &self,
        conn: &mut PgConnection,
        order_id: &str,
        charge: &Charge,
        given_back: bool,
    ) -> Result<bool, Error> {
        let Some(returns) = Returns::of(charge) else {
            return Ok(false);
        };
        if let Some(whole) = returns.whole(order_id, charge) {
            self.apply_reversal_on(conn, &whole).await?;
        } else {
            let outside = returns.refunds.iter().filter(|r| r.key.is_none());
            if let Some(last) = outside.clone().next_back() {
                let standing = outside.filter(|r| r.state != RefundState::Failed);
                sqlx::query(OUTSIDE_SQL)
                    .bind(CHARGED)
                    .bind(order_id)
                    .bind(standing.map(|r| r.amount).sum::<i64>())
                    .bind(reference(last))
                    .execute(&mut *conn)
                    .await
                    .map_err(internal)?;
            }
            if given_back && returns.gone + returns.sum(RefundState::Waiting) < charge.amount {
                tracing::warn!(
                    order_id,
                    "store: a refund that was made has failed; it needs the operator"
                );
                sqlx::query("SELECT store.whole_refund_failed($1, $2, $1, $3, $4, $5)")
                    .bind(order_id)
                    .bind(CHARGED)
                    .bind(charge.amount)
                    .bind(&charge.currency)
                    .bind("the refund failed after it was made: the customer does not have the money")
                    .execute(&mut *conn)
                    .await
                    .map_err(internal)?;
            }
        }
        settle_attention_on(conn, order_id).await?;
        let dispute = returns
            .dispute(DisputeState::Opened)
            .or_else(|| returns.dispute(DisputeState::Lost));
        if let Some(dispute) = dispute {
            let fact = reversal(order_id, dispute.dispute_ref.clone(), RefundReason::Chargeback);
            self.apply_reversal_on(conn, &fact).await?;
        }
        Ok(true)
    }
}

#[cfg(test)]
#[path = "charge_returns_tests.rs"]
mod tests;
