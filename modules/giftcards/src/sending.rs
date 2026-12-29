//! The job that mails the code of a bought card on its day, and looks after the purchases nobody paid.
//!
//! The code is made in the transaction that requests its mail, so nobody has a code that was not sent and no card has the digest of a lost
//! one. Neither a code nor an address is logged.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use bus::{AnyTx, Bus};
use futures::FutureExt as _;
use mailevents::SendRequested;
use opsapi::Error;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::code::Code;
use crate::issuing::{card_mail, Bought};
use crate::reading::unavailable;
use crate::selling::not_paid;
use crate::Service;

const TICK: Duration = Duration::from_secs(10);
const BATCH: i64 = 50;
/// When a card that could not be sent is tried again.
const TRY_AGAIN_SECS: f64 = 300.0;
/// When a page that is still open is asked about again.
const LOOK_AGAIN_SECS: f64 = 600.0;

const DUE_SQL: &str = "\
SELECT id FROM giftcards.purchases WHERE state = 'paid' AND due_at <= now() ORDER BY due_at LIMIT $1";

const CLAIM_SQL: &str = "\
SELECT p.card_id, p.amount, p.currency, p.recipient_email, p.recipient_name, p.message, p.language = 'pl' AS polish, \
       p.sendings, giftcards.switched_on() AS on, asyncevents.has_subscriber($2, $3) AS mailed \
  FROM giftcards.purchases p \
 WHERE p.id = $1 AND p.state = 'paid' AND p.due_at <= now() FOR UPDATE SKIP LOCKED";

const GIVE_CODE_SQL: &str = "\
UPDATE giftcards.cards SET code_digest = $2 \
 WHERE id = $1 AND user_id IS NULL AND blocked_at IS NULL AND closed_at IS NULL";

const SENT_SQL: &str = "\
UPDATE giftcards.purchases \
   SET state = 'sent', sendings = sendings + 1, sent_at = now(), due_at = 'infinity', last_error = NULL WHERE id = $1";

/// Tells whether the reason is a new one.
const LATER_SQL: &str = "\
UPDATE giftcards.purchases p SET due_at = now() + make_interval(secs => $3), last_error = $2 \
  FROM (SELECT id, last_error FROM giftcards.purchases WHERE id = $1 FOR UPDATE) was \
 WHERE p.id = was.id AND p.state = 'paid' RETURNING was.last_error IS DISTINCT FROM $2";

const LOOK_SQL: &str = "\
UPDATE giftcards.purchases SET due_at = now() + make_interval(secs => $1) \
 WHERE id = (SELECT id FROM giftcards.purchases WHERE state = 'unpaid' AND due_at <= now() \
              ORDER BY due_at LIMIT 1 FOR UPDATE SKIP LOCKED) \
RETURNING id";

#[derive(sqlx::FromRow)]
struct ToSend {
    card_id: String,
    amount: i64,
    currency: String,
    recipient_email: String,
    recipient_name: String,
    message: String,
    polish: bool,
    sendings: i32,
    on: bool,
    mailed: bool,
}

impl Service {
    /// Sends every card that is due.
    pub(crate) async fn send_due(&self, bus: &Bus) -> Result<(), Error> {
        loop {
            let due: Vec<String> = sqlx::query_scalar(DUE_SQL)
                .bind(BATCH)
                .fetch_all(&self.pool)
                .await
                .map_err(unavailable)?;
            for purchase in &due {
                let why = match self.send(bus, purchase).await {
                    Ok(None) => continue,
                    Ok(Some(why)) => why.to_owned(),
                    Err(e) => format!("{e:#}"),
                };
                // It leaves the front of the queue either way, so it keeps nobody else's card back.
                let new: Option<bool> = sqlx::query_scalar(LATER_SQL)
                    .bind(purchase)
                    .bind(&why)
                    .bind(TRY_AGAIN_SECS)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(unavailable)?;
                if new == Some(true) {
                    tracing::warn!(purchase, error = %why, "giftcards: a bought gift card was not sent, it is tried again");
                }
            }
            if (due.len() as i64) < BATCH {
                return Ok(());
            }
        }
    }

    /// Mails the code of one card; why it could not, `None` also when somebody else has it.
    async fn send(&self, bus: &Bus, purchase: &str) -> anyhow::Result<Option<&'static str>> {
        let contract = mailevents::SEND_REQUESTED.contract();
        let mut tx = self.pool.begin().await?;
        let claimed: Option<ToSend> = sqlx::query_as(CLAIM_SQL)
            .bind(purchase)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(p) = claimed else {
            return Ok(None);
        };
        let Some(shop) = &self.shop else {
            return Ok(Some("the address of the shop is not set"));
        };
        if !p.on {
            return Ok(Some("gift cards are switched off"));
        }
        if !p.mailed {
            return Ok(Some("the mail module does not run"));
        }
        let code = Code::random();
        let given = sqlx::query(GIVE_CODE_SQL)
            .bind(&p.card_id)
            .bind(code.digest())
            .execute(&mut *tx)
            .await?;
        if given.rows_affected() == 0 {
            return Ok(Some("the card is blocked"));
        }
        let bought = Bought {
            name: &p.recipient_name,
            message: &p.message,
        };
        let (subject, body) = card_mail(shop, p.polish, (p.amount, &p.currency), &code, Some(bought));
        let command = SendRequested {
            idempotency_key: format!("giftcards-sold-{purchase}-{}", p.sendings + 1),
            to: p.recipient_email,
            subject,
            body,
            kind: "gift-card".into(),
        };
        bus.emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(|e| anyhow::anyhow!("the mail was not requested: {e}"))?;
        sqlx::query(SENT_SQL).bind(purchase).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(None)
    }

    /// Asks `payments` about the purchases whose page should have ended, as no event tells an end without a payment. After one without
    /// an answer the others wait for the next pass.
    pub(crate) async fn look_at_unpaid(&self) -> Result<(), Error> {
        loop {
            let purchase: Option<String> = sqlx::query_scalar(LOOK_SQL)
                .bind(LOOK_AGAIN_SECS)
                .fetch_optional(&self.pool)
                .await
                .map_err(unavailable)?;
            let Some(purchase) = purchase else {
                return Ok(());
            };
            if crate::selling::has_ended(self.page_of(&purchase).await?.as_ref()) {
                not_paid(&self.pool, &purchase).await.map_err(unavailable)?;
            }
        }
    }
}

pub(crate) async fn run(svc: Arc<Service>, bus: Arc<Bus>, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        let pass = async {
            let sent = svc.send_due(&bus).await;
            sent.and(svc.look_at_unpaid().await)
        };
        // A panic ends the pass and not the job.
        match AssertUnwindSafe(pass).catch_unwind().await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e.msg, "giftcards: a pass over the purchases was not finished"),
            Err(_) => tracing::error!("giftcards: a pass over the purchases panicked"),
        }
    }
}

#[cfg(test)]
#[path = "sending_tests.rs"]
mod tests;
