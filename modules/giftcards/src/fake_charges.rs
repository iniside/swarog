//! The charges of `payments` as a test wants them: every purchase of 50 PLN was paid, and money of one goes back by the rules of the contract.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use async_trait::async_trait;
use opsapi::Error;
use paymentsapi::{
    CancelAnswer, Charge, ChargeAnswer, ChargeState, Charges, Dispute, DisputeState, NewCharge, Refund, RefundAnswer,
    RefundState,
};
use paymentsevents::{ChargeReversed, ReversalKind, ReversalState};

const PAID: i64 = 5_000;

#[derive(Default)]
pub(crate) struct FakeCharges {
    /// Of all charges together, as a test gives the money of one back.
    pub(crate) refunds: Mutex<Vec<Refund>>,
    pub(crate) disputes: Mutex<Vec<Dispute>>,
    /// The refund is kept and nobody hears of it.
    pub(crate) loses_answers: AtomicBool,
}

impl FakeCharges {
    /// The latest refund ends, or changes its end.
    pub(crate) fn becomes(&self, state: RefundState) {
        self.refunds.lock().unwrap().last_mut().expect("a refund").state = state;
    }

    /// Somebody gave a part back at the provider.
    pub(crate) fn outside(&self, state: RefundState, amount: i64) {
        self.refunds.lock().unwrap().push(Refund {
            id: "outside".into(),
            key: None,
            state,
            amount,
            currency: "PLN".into(),
            refund_ref: None,
        });
    }

    pub(crate) fn disputed(&self, state: DisputeState) {
        self.disputed_of(PAID, state);
    }

    pub(crate) fn disputed_of(&self, amount: i64, state: DisputeState) {
        *self.disputes.lock().unwrap() = vec![Dispute {
            dispute_ref: "dp".into(),
            state,
            amount,
            currency: "PLN".into(),
        }];
    }

    /// The keys and amounts of the refunds asked for.
    pub(crate) fn asked(&self) -> Vec<(String, i64)> {
        let refunds = self.refunds.lock().unwrap();
        refunds
            .iter()
            .map(|r| (r.key.clone().unwrap_or_default(), r.amount))
            .collect()
    }

    fn gone(&self, counts: impl Fn(RefundState) -> bool) -> i64 {
        let refunds = self.refunds.lock().unwrap();
        let refunds: i64 = refunds.iter().filter(|r| counts(r.state)).map(|r| r.amount).sum();
        let disputes = self.disputes.lock().unwrap();
        let disputed = disputes.iter().filter(|d| d.state != DisputeState::Won);
        refunds + disputed.map(|d| d.amount).sum::<i64>()
    }
}

#[async_trait]
impl Charges for FakeCharges {
    async fn charge(&self, _: NewCharge) -> Result<ChargeAnswer, Error> {
        unreachable!("giftcards charges no saved method")
    }

    async fn cancel_charge(&self, _: String, _: String) -> Result<CancelAnswer, Error> {
        unreachable!("giftcards cancels no charge")
    }

    async fn charge_by_key(&self, _: String, key: String) -> Result<Option<Charge>, Error> {
        Ok(Some(Charge {
            id: format!("charge of {key}"),
            state: ChargeState::Succeeded,
            decline_reason: None,
            method_id: String::new(),
            amount: PAID,
            currency: "PLN".into(),
            provider: "fake".into(),
            payment_ref: None,
            paid_late: false,
            returned: Some(self.gone(|state| state == RefundState::Made)),
            refunds: Some(self.refunds.lock().unwrap().clone()),
            disputes: Some(self.disputes.lock().unwrap().clone()),
        }))
    }

    async fn refund_charge(&self, caller: String, _: String, key: String, amount: i64) -> Result<RefundAnswer, Error> {
        assert_eq!(caller, "giftcards");
        let left = PAID - self.gone(|state| state != RefundState::Failed);
        let mut refunds = self.refunds.lock().unwrap();
        let there = refunds.iter().find(|r| r.key.as_ref() == Some(&key)).cloned();
        let answer = match there {
            Some(refund) if refund.amount != amount => RefundAnswer::OtherContents,
            Some(refund) => RefundAnswer::Refund(refund),
            None if amount > left => RefundAnswer::TooMuch { left },
            None => {
                refunds.push(Refund {
                    id: key.clone(),
                    key: Some(key),
                    state: RefundState::Waiting,
                    amount,
                    currency: "PLN".into(),
                    refund_ref: None,
                });
                RefundAnswer::Refund(refunds.last().unwrap().clone())
            }
        };
        match self.loses_answers.load(Ordering::SeqCst) {
            true => Err(Error::unavailable("lost")),
            false => Ok(answer),
        }
    }
}

/// What `payments` tells of the money of a purchase; without the key of a refund it is a dispute or a refund at the provider.
pub(crate) fn reversed(id: &str, kind: ReversalKind, state: ReversalState, refund_key: Option<&str>) -> ChargeReversed {
    ChargeReversed {
        charge_id: format!("charge of {id}"),
        caller: "giftcards".into(),
        key: id.into(),
        user_id: "whoever".into(),
        kind,
        state,
        refund_key: refund_key.map(Into::into),
        reference: Some("dp".into()),
        provider: "fake".into(),
        amount: PAID,
        currency: "PLN".into(),
        returned: PAID,
    }
}
