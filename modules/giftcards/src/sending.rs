//! The job that mails the code of a bought card on its day, looks after the purchases nobody paid and has money given back
//! (`returning`), and the buyer's call that mails a new code.
//!
//! The code is made in the transaction that requests its mail, so nobody has a code that was not sent and no card has the digest of a lost
//! one. Neither a code nor an address is logged.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use bus::AnyTx;
use futures::FutureExt as _;
use giftcardsapi::{
    FoundPurchase, CARD_ADDED, CARD_STOPPED, MAX_SENDS_AGAIN, NOT_SENT_YET, NO_SENDS_LEFT, SENT_MEANWHILE, SWITCHED_OFF,
};
use mailevents::SendRequested;
use opsapi::{Error, Status};
use sqlx::PgConnection;
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;
use url::Url;

use crate::code::Code;
use crate::issuing::{card_mail, Bought};
use crate::reading::{can_be_a_card, unavailable};
use crate::selling::{not_paid, one, recipient, refused};
use crate::Service;

const TICK: Duration = Duration::from_secs(10);
const BATCH: i64 = 50;
/// When a card that could not be sent is tried again.
const TRY_AGAIN_SECS: f64 = 300.0;
/// When a page that is still open is asked about again.
const LOOK_AGAIN_SECS: f64 = 600.0;

const DUE_SQL: &str = "\
SELECT id FROM giftcards.purchases WHERE state = 'paid' AND due_at <= now() ORDER BY due_at LIMIT $1";

/// `$1` is the purchase, `$2` and `$3` the topic and version of a mail.
macro_rules! to_send {
    ($which:literal) => {
        concat!(
            "SELECT p.state, p.card_id, p.amount, p.currency, p.recipient_email, p.recipient_name, p.message, \
                    p.language = 'pl' AS polish, p.sendings, giftcards.switched_on() AS on, \
                    asyncevents.has_subscriber($2, $3) AS mailed \
               FROM giftcards.purchases p WHERE p.id = $1 AND ",
            $which
        )
    };
}

const CLAIM_SQL: &str = to_send!("p.state = 'paid' AND p.due_at <= now() FOR UPDATE SKIP LOCKED");
const AGAIN_SQL: &str = to_send!("p.user_id = $4 FOR UPDATE");

const GIVE_CODE_SQL: &str = "\
UPDATE giftcards.cards SET code_digest = $2 \
 WHERE id = $1 AND user_id IS NULL AND blocked_at IS NULL AND closed_at IS NULL";

const SENT_SQL: &str = "\
UPDATE giftcards.purchases \
   SET state = 'sent', recipient_email = $2, sendings = sendings + 1, sent_at = now(), due_at = 'infinity', last_error = NULL \
 WHERE id = $1";

const ADDED_SQL: &str = "SELECT user_id IS NOT NULL OR closed_at IS NOT NULL FROM giftcards.cards WHERE id = $1";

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
    state: String,
    /// Set once the purchase was paid.
    card_id: Option<String>,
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
    pub(crate) async fn send_due(&self) -> Result<(), Error> {
        loop {
            let due: Vec<String> = sqlx::query_scalar(DUE_SQL)
                .bind(BATCH)
                .fetch_all(&self.pool)
                .await
                .map_err(unavailable)?;
            for purchase in &due {
                let why = match self.send(purchase).await {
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
    async fn send(&self, purchase: &str) -> anyhow::Result<Option<&'static str>> {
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
        if !self.mail_new_code(&mut tx, shop, purchase, p).await? {
            return Ok(Some("the card is blocked"));
        }
        tx.commit().await?;
        Ok(None)
    }

    /// Gives the card of a locked purchase a new code, which ends the one before, and requests its mail; `false` when nobody can add the
    /// card any more, and then nothing was written.
    async fn mail_new_code(
        &self,
        tx: &mut PgConnection,
        shop: &Url,
        purchase: &str,
        p: ToSend,
    ) -> anyhow::Result<bool> {
        let code = Code::random();
        let given = sqlx::query(GIVE_CODE_SQL)
            .bind(&p.card_id)
            .bind(code.digest())
            .execute(&mut *tx)
            .await?;
        if given.rows_affected() == 0 {
            return Ok(false);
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
        self.bus
            .emit_tx(AnyTx::new(&mut *tx), &mailevents::SEND_REQUESTED, &command)
            .await
            .map_err(|e| anyhow::anyhow!("the mail was not requested: {e}"))?;
        let sent = sqlx::query(SENT_SQL).bind(purchase).bind(&command.to);
        sent.execute(&mut *tx).await?;
        Ok(true)
    }

    /// Mails a new code of a card nobody has added, also to another address. `left` is how often the buyer saw that it can be
    /// done, so a repeat of the call is known and sends nothing.
    pub(crate) async fn mail_again(
        &self,
        user: &str,
        id: &str,
        email: &str,
        left: i32,
    ) -> Result<FoundPurchase, Error> {
        let email = recipient(email)?;
        if !can_be_a_card(id) {
            return Ok(FoundPurchase::default());
        }
        let conflict = |word, why| Err(refused(Status::Conflict, word, why));
        let contract = mailevents::SEND_REQUESTED.contract();
        let mut tx = self.pool.begin().await.map_err(unavailable)?;
        let found: Option<ToSend> = sqlx::query_as(AGAIN_SQL)
            .bind(id)
            .bind(contract.topic)
            .bind(contract.version as i32)
            .bind(user)
            .fetch_optional(&mut *tx)
            .await
            .map_err(unavailable)?;
        let Some(p) = found else {
            return Ok(FoundPurchase::default());
        };
        let now_left = (MAX_SENDS_AGAIN + 1 - p.sendings).max(0);
        match p.state.as_str() {
            "sent" if i64::from(left) == i64::from(now_left) + 1 && p.recipient_email == email => {
                let purchase = one(&mut *tx, user, id).await?;
                return Ok(FoundPurchase { purchase });
            }
            "sent" => {}
            "taken_back" => return conflict(CARD_STOPPED, "the shop took this gift card back"),
            _ => return conflict(NOT_SENT_YET, "this gift card was not sent yet"),
        }
        if left != now_left {
            return conflict(SENT_MEANWHILE, "it was sent again meanwhile, read the purchase again");
        }
        if now_left == 0 {
            return conflict(NO_SENDS_LEFT, "this gift card cannot be sent again any more");
        }
        if !p.on {
            return conflict(SWITCHED_OFF, "gift cards are switched off");
        }
        let (Some(shop), true) = (&self.shop, p.mailed) else {
            tracing::warn!(
                "giftcards: a gift card is not sent again, as the shop's address or the mail module is missing"
            );
            return Err(Error::unavailable("no mail can be sent now, try again later"));
        };
        let card = p.card_id.clone();
        let p = ToSend {
            recipient_email: email,
            ..p
        };
        let sent = self.mail_new_code(&mut tx, shop, id, p).await.map_err(|e| {
            tracing::error!(purchase = id, error = %e, "giftcards: a gift card was not sent again");
            Error::unavailable("the gift card was not sent, try again in a moment")
        })?;
        if !sent {
            let added = sqlx::query_scalar(ADDED_SQL).bind(card).fetch_one(&mut *tx).await;
            return match added.map_err(unavailable)? {
                true => conflict(CARD_ADDED, "somebody added this gift card already"),
                false => conflict(CARD_STOPPED, "this gift card is stopped"),
            };
        }
        let purchase = one(&mut *tx, user, id).await?;
        tx.commit().await.map_err(unavailable)?;
        Ok(FoundPurchase { purchase })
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

pub(crate) async fn run(svc: Arc<Service>, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        let pass = async {
            let sent = svc.send_due().await;
            let looked = svc.look_at_unpaid().await;
            sent.and(looked).and(svc.give_money_back().await)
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
