//! The money of a sale that was taken back, and what `payments` tells of money that went back by itself.
//!
//! Taking back is one transaction (`returns_schema`), by the operator or, for a `stranded` sale, by the job. Only then does the job ask
//! `payments` for the refund, under a key of the attempt, so a lost answer is asked for again and gives nothing back twice. An event
//! only makes the job ask again: `payments` says how a refund stands, and a return is made only once the whole price is back.

use std::future::Future;

use opsapi::Error;
use paymentsapi::{Charge, Charges, DisputeState, RefundAnswer, RefundState};
use paymentsevents::{ChargeReversed, ReversalKind, ReversalState};
use sqlx::PgConnection;

use crate::reading::unavailable;
use crate::selling::{CALLER, PAYMENTS_DEADLINE};
use crate::Service;

/// Who takes a stranded sale back, in the ledger and among the changes of the card.
const BY_ITSELF: &str = "the shop itself";
const STRANDED: &str = "The buyer's account was deleted before the card was sent";
const BATCH: i64 = 50;
/// Longer than the two questions of one turn take.
const LEASE_SECS: f64 = 60.0;
const ASK_AGAIN_SECS: f64 = 300.0;
/// An event tells the end sooner.
const LOOK_AGAIN_SECS: f64 = 1800.0;

pub(crate) const CHARGE_REVERSED_SUB: bus::SubscriptionSpec = bus::SubscriptionSpec {
    id: "giftcards.payments-charge-reversed.v1",
    start: bus::StartPosition::Genesis,
};

const STRANDED_SQL: &str = "\
SELECT s.id, giftcards.take_sale_back(s.id, 'stranded', $1, $2) \
  FROM (SELECT p.id FROM giftcards.purchases p WHERE p.state = 'stranded' ORDER BY p.n LIMIT $3) s";

const CLAIM_SQL: &str = "\
UPDATE giftcards.sale_returns SET turn = turn + 1, due_at = now() + make_interval(secs => $1) \
 WHERE purchase_id = (SELECT purchase_id FROM giftcards.sale_returns WHERE due_at <= now() \
                       ORDER BY due_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
RETURNING purchase_id, attempt, turn, amount, asked, last_error";

const SETTLE_SQL: &str = "\
UPDATE giftcards.sale_returns \
   SET state = $3, attempt = $7, asked = $4, last_error = $5, ended_at = CASE WHEN $3 <> 'waiting' THEN now() END, \
       due_at = CASE WHEN $6::float8 IS NULL THEN 'infinity' ELSE now() + make_interval(secs => $6) END \
 WHERE purchase_id = $1 AND turn = $2";

#[derive(sqlx::FromRow)]
struct Due {
    purchase_id: String,
    attempt: i32,
    turn: i64,
    /// The price that is owed.
    amount: i64,
    /// What this attempt gives back of it.
    asked: i64,
    last_error: Option<String>,
}

/// How a return stands after `payments` was asked.
#[derive(Debug, PartialEq, Eq)]
enum Stands {
    Made,
    Failed(String),
    /// `payments` has the refund.
    OnItsWay,
    /// The refund cannot be made yet.
    Later(String),
    /// `payments` kept nothing of this attempt: it is asked for this instead.
    Left(i64),
    /// This attempt is made and so much is still owed: the next one asks for it.
    Rest(i64),
}

/// How much of the price the buyer has back.
#[derive(Debug, PartialEq, Eq)]
enum Back {
    All,
    /// The bank still decides about a part.
    Undecided,
    Owed(i64),
    /// An older process does not tell, and that is never "nothing".
    Unknown,
}

async fn answer<T>(asked: impl Future<Output = Result<T, Error>>) -> Result<T, Error> {
    let answer = tokio::time::timeout(PAYMENTS_DEADLINE, asked).await;
    answer.unwrap_or_else(|_| Err(Error::unavailable("payments gave no answer in time")))
}

fn back(charge: Option<&Charge>, price: i64) -> Back {
    let told = charge.and_then(|c| Some((c, c.returned?, c.disputes.as_ref()?)));
    let Some((charge, returned, disputes)) = told else {
        return Back::Unknown;
    };
    let opened = disputes.iter().filter(|d| d.state == DisputeState::Opened);
    let counted = opened.map(|d| {
        if d.currency == charge.currency {
            d.amount
        } else {
            charge.amount
        }
    });
    let undecided: i64 = counted.sum();
    if returned - undecided >= price {
        Back::All
    } else if undecided > 0 {
        Back::Undecided
    } else {
        Back::Owed(price - returned)
    }
}

impl Service {
    fn charges(&self) -> Result<&dyn Charges, Error> {
        let charges = self.charges.get().map(|charges| charges.as_ref());
        charges.ok_or_else(|| Error::internal("giftcards: the charges of payments are not wired"))
    }

    /// Takes back the sales whose cards nobody can be sent.
    async fn take_stranded_back(&self) -> Result<(), Error> {
        let taken: Vec<(String, String)> = sqlx::query_as(STRANDED_SQL)
            .bind(STRANDED)
            .bind(BY_ITSELF)
            .bind(BATCH)
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        for (purchase, outcome) in taken.iter().filter(|(_, o)| !matches!(o.as_str(), "done" | "already")) {
            tracing::error!(
                purchase,
                outcome,
                "giftcards: a card that cannot be sent was not taken back"
            );
        }
        Ok(())
    }

    /// Asks `payments` about every return that is due. After one without an answer the others wait for the next pass.
    pub(crate) async fn give_money_back(&self) -> Result<(), Error> {
        self.take_stranded_back().await?;
        loop {
            let due: Option<Due> = sqlx::query_as(CLAIM_SQL)
                .bind(LEASE_SECS)
                .fetch_optional(&self.pool)
                .await
                .map_err(unavailable)?;
            let Some(due) = due else { return Ok(()) };
            let (stands, silent) = match self.ask_for(&due).await {
                Ok(stands) => (stands, None),
                Err(e) => (Stands::Later(format!("{:?}: {}", e.status, e.msg)), Some(e)),
            };
            self.settle(&due, stands).await?;
            if let Some(silent) = silent {
                return Err(silent);
            }
        }
    }

    async fn ask_for(&self, due: &Due) -> Result<Stands, Error> {
        let (charges, key) = (self.charges()?, || due.purchase_id.clone());
        let refund_key = format!("sale-{}", due.attempt);
        let asked = charges.refund_charge(CALLER.to_owned(), key(), refund_key, due.asked);
        let refund = answer(asked).await?;
        match &refund {
            RefundAnswer::Refund(refund) if refund.state == RefundState::Waiting => return Ok(Stands::OnItsWay),
            RefundAnswer::Refund(_) | RefundAnswer::TooMuch { .. } => {}
            other => return Ok(Stands::Failed(format!("payments refused the refund: {other:?}"))),
        }
        // Money of the payment goes back in other ways too, and what went back can come again.
        let charge = answer(charges.charge_by_key(CALLER.to_owned(), key())).await?;
        Ok(match (back(charge.as_ref(), due.amount), refund) {
            (Back::All, _) => Stands::Made,
            (Back::Undecided, _) => Stands::Later("the bank has not decided a dispute of the payment".into()),
            (Back::Unknown, _) => Stands::Later("payments does not tell what of the payment went back".into()),
            (Back::Owed(rest), RefundAnswer::TooMuch { left }) if left > 0 => Stands::Left(left.min(rest)),
            (Back::Owed(_), RefundAnswer::TooMuch { .. }) => {
                Stands::Later("another refund of the payment is on its way".into())
            }
            (Back::Owed(rest), RefundAnswer::Refund(refund)) if refund.state == RefundState::Made => Stands::Rest(rest),
            (Back::Owed(_), _) => {
                Stands::Failed("the refund failed at the payment provider and can be tried again".into())
            }
        })
    }

    async fn settle(&self, due: &Due, stands: Stands) -> Result<(), Error> {
        let (state, why, again) = match &stands {
            Stands::Made => ("made", None, None),
            Stands::Failed(why) => ("failed", Some(why), None),
            Stands::OnItsWay => ("waiting", None, Some(LOOK_AGAIN_SECS)),
            Stands::Later(why) => ("waiting", Some(why), Some(ASK_AGAIN_SECS)),
            Stands::Left(_) | Stands::Rest(_) => ("waiting", None, Some(0.0)),
        };
        let (attempt, asked) = match stands {
            Stands::Left(left) => (due.attempt, left),
            Stands::Rest(rest) => (due.attempt + 1, rest),
            _ => (due.attempt, due.asked),
        };
        let written = sqlx::query(SETTLE_SQL)
            .bind(&due.purchase_id)
            .bind(due.turn)
            .bind(state)
            .bind(asked)
            .bind(why)
            .bind(again)
            .bind(attempt)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        if let (1, Some(why)) = (
            written.rows_affected(),
            why.filter(|why| due.last_error.as_ref() != Some(why)),
        ) {
            tracing::warn!(purchase = %due.purchase_id, state, error = %why, "giftcards: the money of a sale is not back yet");
        }
        Ok(())
    }
}

/// Money of a charge of the module went back, or came again: a dispute blocks the card, and a return is looked at again.
pub(crate) async fn charge_reversed(conn: &mut PgConnection, e: &ChargeReversed) -> Result<(), bus::Error> {
    if e.caller != CALLER {
        return Ok(());
    }
    let kind = match e.kind {
        ReversalKind::Refund => "refund",
        ReversalKind::Dispute => "dispute",
        ReversalKind::Other => return unknown(e),
    };
    let state = match e.state {
        ReversalState::Made => "made",
        ReversalState::Failed => "failed",
        ReversalState::Opened => "opened",
        ReversalState::Won => "won",
        ReversalState::Lost => "lost",
        ReversalState::Other => return unknown(e),
    };
    let done: String = sqlx::query_scalar("SELECT giftcards.sale_reversed($1, $2, $3, $4, $5, $6, $7)")
        .bind(&e.key)
        .bind(&e.charge_id)
        .bind(e.refund_key.is_some())
        .bind(kind)
        .bind(e.reference.as_deref().unwrap_or(""))
        .bind(state)
        .bind(e.amount)
        .fetch_one(conn)
        .await
        .map_err(bus::Error::transport)?;
    match done.as_str() {
        "kept" => {}
        "blocked" => {
            tracing::warn!(purchase = %e.key, kind, state, "giftcards: the money of a sold card went back, the card is blocked");
        }
        _ => tracing::error!(charge = %e.charge_id, key = %e.key, "giftcards: money of no purchase went back"),
    }
    Ok(())
}

fn unknown(e: &ChargeReversed) -> Result<(), bus::Error> {
    tracing::error!(purchase = %e.key, "giftcards: money of a sale went back in a way this process does not know, its card is not blocked");
    Ok(())
}

#[cfg(test)]
#[path = "returning_tests.rs"]
mod tests;
