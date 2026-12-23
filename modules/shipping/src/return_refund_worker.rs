//! Asks store for the refunds of returns, each under its own key until store gives a definite answer, and reads the
//! accepted ones again so that a parked one shows. Whether a refund was made or has failed comes only from
//! `store.partial_refund_settled`, which tells it in order; an answer read here can be older than an event.

use std::time::Duration;

use opsapi::Error;
use storeapi::{PartialRefundAnswer, PartialRefundByKey, PartialRefundState, RefundPieces, RefundRefusal};

use crate::fulfil::{backoff_secs, JOB_LEASE};
use crate::service::{internal, Service};

/// Well inside the lease, so a hung store does not outlive it.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How often an accepted refund is read again.
const LOOK_AGAIN: Duration = Duration::from_secs(300);

const CLAIM_SQL: &str = "\
SELECT outcome, key, of_order, now_state, claim, tries, for_lines, for_delivery, idx, pieces \
  FROM shipping.claim_return_refund($1)";

const RECORD_SQL: &str = "SELECT shipping.record_refund_answer($1, $2, $3, $4, $5, $6, $7)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimedRefund {
    pub(crate) key: String,
    order_id: String,
    /// Store has not answered yet; else it accepted the refund.
    asking: bool,
    claim: i32,
    tries: i32,
    lines_amount: i64,
    delivery_amount: i64,
    lines: Vec<RefundPieces>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    Refund(ClaimedRefund),
    /// The row that was due is settled or another worker's; there may be more.
    Next,
    Idle,
}

#[derive(sqlx::FromRow)]
struct ClaimRow {
    outcome: String,
    key: Option<String>,
    of_order: Option<String>,
    now_state: Option<String>,
    claim: Option<i32>,
    tries: Option<i32>,
    for_lines: Option<i64>,
    for_delivery: Option<i64>,
    idx: Option<Vec<i32>>,
    pieces: Option<Vec<i64>>,
}

impl ClaimRow {
    fn refund(self) -> Option<ClaimedRefund> {
        Some(ClaimedRefund {
            key: self.key?,
            order_id: self.of_order?,
            asking: self.now_state? == "asking",
            claim: self.claim?,
            tries: self.tries?,
            lines_amount: self.for_lines?,
            delivery_amount: self.for_delivery?,
            lines: self
                .idx?
                .into_iter()
                .zip(self.pieces?)
                .map(|(idx, quantity)| RefundPieces {
                    index: idx as u32,
                    quantity,
                })
                .collect(),
        })
    }
}

/// What one call to store told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Told {
    Accepted {
        refund_id: String,
        state: PartialRefundState,
    },
    /// Store asks for nothing under this key, ever; the word for why.
    Refused(&'static str),
    /// Store may hold the refund.
    Unclear(String),
}

pub(crate) fn refusal_word(reason: RefundRefusal) -> &'static str {
    match reason {
        RefundRefusal::Malformed => "malformed",
        RefundRefusal::KeyUsed => "key_used",
        RefundRefusal::ChargedBack => "charged_back",
        RefundRefusal::NotPaid => "not_paid",
        RefundRefusal::WholeRefund => "whole_refund",
        RefundRefusal::NoSuchLine => "no_such_line",
        RefundRefusal::Quantity => "quantity",
        RefundRefusal::LinesAmount => "lines_amount",
        RefundRefusal::DeliveryAmount => "delivery_amount",
        RefundRefusal::Amount => "amount",
    }
}

fn state_word(state: PartialRefundState) -> &'static str {
    match state {
        PartialRefundState::Asked => "asked",
        PartialRefundState::Made => "made",
        PartialRefundState::Failed => "failed",
        PartialRefundState::WaitingForOperator => "waiting_for_operator",
    }
}

impl Service {
    /// Runs the refunds that are due, at most `max`. One that store does not answer is put off, so it holds up no other.
    pub(crate) async fn drain_return_refunds(&self, max: usize) -> Result<usize, Error> {
        let mut ran = 0;
        while ran < max {
            match self.claim_return_refund().await? {
                Claim::Idle => break,
                Claim::Next => {}
                Claim::Refund(refund) => {
                    let told = self.ask_store(&refund).await;
                    self.record_told(&refund, told).await?;
                }
            }
            ran += 1;
        }
        Ok(ran)
    }

    pub(crate) async fn claim_return_refund(&self) -> Result<Claim, Error> {
        let row: ClaimRow = sqlx::query_as(CLAIM_SQL)
            .bind(JOB_LEASE.as_secs_f64())
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        match row.outcome.as_str() {
            "none" => Ok(Claim::Idle),
            "lost" | "dropped" => Ok(Claim::Next),
            _ => row
                .refund()
                .map(Claim::Refund)
                .ok_or_else(|| internal("a claimed refund of a return has no content")),
        }
    }

    /// No `Err` of store is an answer: the refund may have been taken, or store is older than the call.
    pub(crate) async fn ask_store(&self, refund: &ClaimedRefund) -> Told {
        let told = tokio::time::timeout(CALL_TIMEOUT, async {
            if refund.asking {
                self.ask_for_refund(refund).await
            } else {
                self.read_refund(refund).await
            }
        });
        match told.await {
            Ok(Ok(told)) => told,
            Ok(Err(e)) => Told::Unclear(e.msg),
            Err(_) => Told::Unclear("store did not answer in time".into()),
        }
    }

    async fn ask_for_refund(&self, refund: &ClaimedRefund) -> Result<Told, Error> {
        let answer = self
            .refunds()?
            .ask_partial_refund(
                refund.order_id.clone(),
                refund.key.clone(),
                refund.lines.clone(),
                refund.lines_amount,
                refund.delivery_amount,
            )
            .await?;
        Ok(match answer {
            PartialRefundAnswer::Accepted { refund_id, state } => Told::Accepted { refund_id, state },
            PartialRefundAnswer::Refused(reason) => Told::Refused(refusal_word(reason)),
            PartialRefundAnswer::UnknownOrder => Told::Refused("unknown_order"),
        })
    }

    async fn read_refund(&self, refund: &ClaimedRefund) -> Result<Told, Error> {
        Ok(
            match self.refunds()?.find_partial_refund_by_key(refund.key.clone()).await? {
                Some(PartialRefundByKey::Accepted(held)) => Told::Accepted {
                    refund_id: held.id,
                    state: held.state,
                },
                Some(PartialRefundByKey::Refused(_)) | None => {
                    Told::Unclear("store no longer finds the refund it had accepted".into())
                }
            },
        )
    }

    pub(crate) async fn record_told(&self, refund: &ClaimedRefund, told: Told) -> Result<(), Error> {
        let (state, refund_id, answer, error) = match told {
            Told::Accepted { refund_id, state } => {
                let next = match state {
                    PartialRefundState::WaitingForOperator => "parked",
                    PartialRefundState::Asked | PartialRefundState::Made | PartialRefundState::Failed => "asked",
                };
                (Some(next), Some(refund_id), Some(state_word(state)), None)
            }
            Told::Refused(why) => {
                tracing::warn!(order_id = %refund.order_id, key = %refund.key, why, "shipping: store refused the refund of a return");
                (Some("refused"), None, Some(why), None)
            }
            Told::Unclear(e) => {
                tracing::warn!(
                    order_id = %refund.order_id, key = %refund.key, tries = refund.tries, error = %e,
                    "shipping: store gave no clear answer about the refund of a return; it is asked again"
                );
                (None, None, None, Some(e))
            }
        };
        let wait = if refund.asking && state.is_none() {
            backoff_secs(refund.tries)
        } else {
            LOOK_AGAIN.as_secs_f64()
        };
        sqlx::query(RECORD_SQL)
            .bind(&refund.key)
            .bind(refund.claim)
            .bind(state)
            .bind(refund_id)
            .bind(answer)
            .bind(error)
            .bind(wait)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}
