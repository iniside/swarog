//! What a caller or an operator does to a charge that was made: cancel it, look at it again, end it by hand or on the word
//! of a webhook.

use std::time::Duration;

use super::*;

const CANCEL_KEY_SQL: &str =
    "SELECT payments.ask_cancel(id, NULL, NULL)::text FROM payments.charges WHERE caller = $1 AND key = $2";

const CANCEL_SEEN_SQL: &str = "SELECT payments.ask_cancel($1, $2, $3)::text";

const LOOK_AGAIN_SQL: &str = "SELECT payments.look_at_charge($1)";

const SEEN_SQL: &str = "\
SELECT jsonb_build_object('charge', to_jsonb(c), 'settled', payments.nothing_on_its_way(c), \
       'forgotten', coalesce(c.first_sent_at <= now() - interval '24 hours', false))::text \
  FROM payments.charges c \
 WHERE c.id = $1 AND c.state IN ('waiting', 'needs_customer') AND payments.charge_seen(c) = $2";

const END_BY_HAND_SQL: &str = "SELECT payments.end_by_hand($1, $2, $3, $4)::text";

const END_BY_WORD_SQL: &str = "SELECT payments.end_by_word($1, $2, $3, $4)::text";

/// Under the limit of the portal for one action.
pub(super) const LOOK_LIMIT: Duration = Duration::from_secs(8);

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Cancelling {
    Ended(Box<Row>),
    Before(Box<Row>),
    Asked(Box<Row>),
    /// There is no such charge, or it is not as the operator saw it.
    #[expect(dead_code, reason = "it says no more than its name")]
    Changed(bool),
}

/// What became of the operator's end.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum HandEnding {
    Ended(Box<Row>),
    ToldPaid(String),
    #[expect(dead_code, reason = "it says no more than its name")]
    Changed(bool),
}

/// An open charge as the operator saw it.
#[derive(Deserialize)]
struct Seen {
    charge: Row,
    /// No request can be on its way any more.
    settled: bool,
    /// It is so old that the provider has forgotten its key too.
    forgotten: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ByHand {
    Done,
    /// It ended or changed since the operator saw it; nothing is done.
    Changed,
    /// Nothing is done, for this reason.
    NotNow(String),
}

impl Charging {
    /// Cancels, and tells the end when it came with this call.
    async fn cancelling(
        &self,
        asked: sqlx::query::QueryScalar<'_, sqlx::Postgres, String, sqlx::postgres::PgArguments>,
    ) -> Result<Option<Cancelling>, Error> {
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let answer = asked.fetch_optional(&mut *tx).await.map_err(internal)?;
        let answer: Option<Cancelling> = answer.as_deref().map(read).transpose()?;
        if let Some(Cancelling::Ended(row)) = &answer {
            emit(&self.bus, &mut tx, Row::clone(row), ChargeChange::Cancelled).await?;
        }
        tx.commit().await.map_err(internal)?;
        if let Some(Cancelling::Asked(_)) = &answer {
            self.made.notify_one();
        }
        Ok(answer)
    }

    pub(super) async fn cancel_by_key(&self, caller: &str, key: &str) -> Result<CancelAnswer, Error> {
        let asked = sqlx::query_scalar(CANCEL_KEY_SQL).bind(caller).bind(key);
        Ok(match self.cancelling(asked).await? {
            Some(Cancelling::Ended(row) | Cancelling::Before(row)) => CancelAnswer::Ended(row.shown()),
            Some(Cancelling::Asked(row)) => CancelAnswer::Asked(row.shown()),
            Some(Cancelling::Changed(_)) | None => CancelAnswer::NoSuchCharge,
        })
    }

    /// Cancels the charge `id` for an operator who saw it as `seen`; the charge, `None` when it changed since.
    pub(crate) async fn cancel_seen(&self, id: &str, seen: &str, by: &str) -> Result<Option<Charge>, Error> {
        let asked = sqlx::query_scalar(CANCEL_SEEN_SQL).bind(id).bind(seen).bind(by);
        Ok(match self.cancelling(asked).await? {
            Some(Cancelling::Ended(row) | Cancelling::Before(row) | Cancelling::Asked(row)) => Some(row.shown()),
            Some(Cancelling::Changed(_)) | None => None,
        })
    }

    /// Has the charge, or what went back of a paid one, looked up at the provider with the next pass; `false` when it is
    /// neither open nor paid.
    pub(crate) async fn look_again(&self, id: &str) -> Result<bool, Error> {
        let due: bool = sqlx::query_scalar(LOOK_AGAIN_SQL)
            .bind(id)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        self.made.notify_one();
        Ok(due)
    }

    /// Ends the charge `id` as not made for an operator who saw it as `seen`, when nothing can come of it any more: no
    /// request is on its way, and the provider holds no payment that is or can be the charge's. A provider that cannot be
    /// asked stops only a charge of the last day, or one a webhook told to be paid.
    pub(crate) async fn end_by_hand(&self, id: &str, seen: &str, by: &str, why: &str) -> Result<ByHand, Error> {
        let not_now = |why: String| Ok(ByHand::NotNow(why));
        let open: Option<String> = sqlx::query_scalar(SEEN_SQL)
            .bind(id)
            .bind(seen)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let Some(open) = open else { return Ok(ByHand::Changed) };
        let open: Seen = read(&open)?;
        if !open.settled {
            return not_now(
                "A request can still be on its way. It can be ended an hour after its cancellation was asked for, or a \
                 day after it was first sent."
                    .into(),
            );
        }
        let mut why = format!("ended by hand: {why}");
        match tokio::time::timeout(LOOK_LIMIT, self.look_up(&open.charge)).await {
            Ok(Ok(None)) => {}
            Ok(Ok(Some(held))) if open.charge.is_paid_by(&held) => {
                self.look_again(id).await?;
                return not_now(format!(
                    "The provider holds the payment {} for it, so its end comes from there; it is looked at now.",
                    held.payment_ref
                ));
            }
            // Another payment under our mark, and nothing more can become of it.
            Ok(Ok(Some(held))) if held.state == ChargeState::Succeeded => {
                why = format!("{why}; {}", other_payment(&held));
            }
            Ok(Ok(Some(held))) if held.state == ChargeState::Cancelled => {}
            Ok(Ok(Some(held))) => {
                return not_now(format!(
                    "The payment {} at the provider can still be paid: cancel it there first.",
                    held.payment_ref
                ))
            }
            Ok(Err(_)) | Err(_) if open.forgotten => {}
            Ok(Err(why)) => return not_now(format!("The provider does not tell whether it was paid: {why}")),
            Err(_) => return not_now("The provider did not answer in time whether it was paid.".into()),
        }
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let ended: String = sqlx::query_scalar(END_BY_HAND_SQL)
            .bind(id)
            .bind(seen)
            .bind(by)
            .bind(why)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let row = match read(&ended)? {
            HandEnding::Ended(row) => *row,
            HandEnding::Changed(_) => return Ok(ByHand::Changed),
            HandEnding::ToldPaid(payment_ref) => {
                drop(tx);
                self.look_again(id).await?;
                return not_now(format!(
                    "The provider told by a webhook that it was paid with {payment_ref}. It ends as paid as soon as the \
                     provider answers a lookup; when it refuses, enter a key it takes."
                ));
            }
        };
        emit(&self.bus, &mut tx, row, ChargeChange::NotMade).await?;
        tx.commit().await.map_err(internal)?;
        Ok(ByHand::Done)
    }

    /// Ends the charge `id` as succeeded on the word of a signed webhook that told of its payment, for an operator who saw
    /// it as `seen`. Only while no lookup is answered: else the provider's own answer ends it.
    pub(crate) async fn take_word(&self, id: &str, seen: &str, by: &str, why: &str) -> Result<ByHand, Error> {
        let open: Option<String> = sqlx::query_scalar(SEEN_SQL)
            .bind(id)
            .bind(seen)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let Some(open) = open else { return Ok(ByHand::Changed) };
        let open: Seen = read(&open)?;
        if let Ok(Ok(_)) = tokio::time::timeout(LOOK_LIMIT, self.look_up(&open.charge)).await {
            self.look_again(id).await?;
            return Ok(ByHand::NotNow(
                "The provider answers lookups, so the end comes from there; it is looked at now.".into(),
            ));
        }
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let ended: String = sqlx::query_scalar(END_BY_WORD_SQL)
            .bind(id)
            .bind(seen)
            .bind(by)
            .bind(format!("ended by hand on the word of a webhook: {why}"))
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let HandEnding::Ended(row) = read(&ended)? else {
            return Ok(ByHand::Changed);
        };
        emit(&self.bus, &mut tx, *row, ChargeChange::Succeeded).await?;
        tx.commit().await.map_err(internal)?;
        Ok(ByHand::Done)
    }

    /// The payment the provider holds for the charge.
    async fn look_up(&self, charge: &Row) -> Result<Option<HeldCharge>, String> {
        let Some(query) = charge.query() else { return Ok(None) };
        let armed = self.registry.of(&charge.provider, &charge.account()).await;
        let provider = armed.map_err(|e| e.msg)?.provider;
        provider.find_charge(&query).await.map_err(words)
    }
}

#[cfg(test)]
#[path = "charge_acts_tests.rs"]
mod tests;
