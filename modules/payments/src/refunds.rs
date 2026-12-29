//! Money of a charge that goes back: refunds its caller asks for, refunds made at the provider, and disputes.
//!
//! [`Charging::refund`] only writes a refund down. [`Charging::next_return`] works on one charge at a time: it lists what the
//! provider holds, takes that over, tells what changed, and only then sends what is still wanted. So a lost answer, a
//! restart, a refund that fails later and a webhook, which only makes a charge due ([`told`]), all end there. The tables and
//! what keeps the sum under what was paid are in `refunds_schema`.

use paymentsapi::{RefundAnswer, MAX_REFUND_KEY_BYTES};
use paymentsevents::{ChargeReversed, ReversalKind, ReversalState, CHARGE_REVERSED};
use serde::Serialize;

use super::acts::{ByHand, LOOK_LIMIT};
use super::*;
use crate::border::{DisputeState, HeldDispute, HeldRefund, RefundRequest};

const ASK_SQL: &str = "SELECT payments.ask_refund($1, $2, $3, $4, $5)::text";

/// Only charges of the providers this build knows, `$1`.
const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT r.charge_id FROM payments.charge_returns r JOIN payments.charges c ON c.id = r.charge_id \
   WHERE r.next_at <= now() AND r.leased_until <= now() AND c.provider = ANY($1) \
   ORDER BY r.next_at LIMIT 1 FOR UPDATE OF r SKIP LOCKED \
) \
UPDATE payments.charge_returns r SET tries = r.tries + 1, claimed_at = now(), \
       leased_until = now() + make_interval(secs => $2), next_at = now() + make_interval(secs => $2) \
  FROM due JOIN payments.charges c ON c.id = due.charge_id WHERE r.charge_id = due.charge_id \
RETURNING jsonb_build_object('charge', to_jsonb(c), 'tries', r.tries)::text";

const TAKE_SQL: &str = "SELECT payments.take_returns($1, $2, $3::jsonb, $4::jsonb)::text";

const WAIT_SQL: &str = "SELECT payments.returns_wait($1, $2, $3, $4, make_interval(hours => $5))";

const STOP_SQL: &str = "\
UPDATE payments.charge_returns SET next_at = 'infinity', leased_until = '-infinity' WHERE charge_id = $1 AND tries = $2";

const END_SQL: &str = "SELECT payments.end_refund($1, $2, $3, $4, $5)::text";

const TOLD_SQL: &str = "SELECT payments.take_told_return($1, $2, $3, $4, $5, $6)";

/// A refund that waits, for the operator who wants to end it. "forgotten" as for a charge.
const SEEN_SQL: &str = "\
SELECT jsonb_build_object('charge', to_jsonb(c), 'refund', to_jsonb(r), \
       'settled', NOT r.unanswered OR r.last_sent_at <= now() - interval '1 hour', \
       'forgotten', coalesce(r.last_sent_at, r.created_at) <= now() - interval '24 hours')::text \
  FROM payments.refunds r JOIN payments.charges c ON c.id = r.charge_id WHERE r.id = $1 AND r.state = 'waiting'";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Asked {
    Answer(RefundAnswer),
    At(At),
    SecretsChanged,
}

#[derive(Deserialize)]
struct Claimed {
    charge: Row,
    /// Of the claim, not of the charge.
    tries: i32,
}

#[derive(Deserialize)]
struct Change {
    kind: ReversalKind,
    state: ReversalState,
    refund_key: Option<String>,
    reference: Option<String>,
    amount: i64,
    currency: String,
}

#[derive(Deserialize)]
struct Waiting {
    id: String,
    amount: i64,
    currency: String,
    refund_ref: Option<String>,
    /// As the database writes it, to be compared there.
    last_sent_at: Option<String>,
}

#[derive(Deserialize)]
struct TakenOver {
    changes: Vec<Change>,
    returned: i64,
    #[serde(default)]
    send: Option<Waiting>,
}

#[derive(Deserialize)]
struct EndedRefund {
    charge: Row,
    taken: TakenOver,
}

#[derive(Deserialize)]
struct Seen {
    charge: Row,
    refund: Waiting,
    /// No request can be on its way any more.
    settled: bool,
    forgotten: bool,
}

fn json(held: &impl Serialize) -> Result<String, Error> {
    serde_json::to_string(held).map_err(internal)
}

impl Charging {
    pub(super) async fn refund(
        &self,
        caller: &str,
        key: &str,
        refund_key: &str,
        amount: i64,
    ) -> Result<RefundAnswer, Error> {
        if !is_name(refund_key, MAX_REFUND_KEY_BYTES) {
            return Err(Error::invalid(format!(
                "refund_key is ASCII without spaces, 1 to {MAX_REFUND_KEY_BYTES} bytes"
            )));
        }
        if amount < 1 {
            return Err(Error::invalid("amount is at least 1"));
        }
        let mut version = None;
        // Twice around: the operator may change the secrets between the reading and the writing.
        for _ in 0..4 {
            let answer: String = sqlx::query_scalar(ASK_SQL)
                .bind(caller)
                .bind(key)
                .bind(refund_key)
                .bind(amount)
                .bind(version)
                .fetch_one(&self.registry.pool)
                .await
                .map_err(internal)?;
            match read(&answer)? {
                Asked::Answer(answer) => {
                    self.made.notify_one();
                    return Ok(answer);
                }
                Asked::At(at) => version = Some(self.registry.of(&at.provider, &at.account).await?.version),
                Asked::SecretsChanged => version = None,
            }
        }
        Err(Error::unavailable("payments: the provider is being set up; ask again"))
    }

    /// Claims the charge whose refunds and disputes are due longest and takes them as far as they go now; `false` when
    /// none is due.
    pub(crate) async fn next_return(&self) -> Result<bool, Error> {
        let providers: Vec<&str> = self.registry.kinds.iter().map(|k| k.name()).collect();
        let claimed: Option<String> = sqlx::query_scalar(CLAIM_SQL)
            .bind(providers)
            .bind(LEASE.as_secs_f64())
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let Some(claimed) = claimed else { return Ok(false) };
        let claimed: Claimed = read(&claimed)?;
        let done = tokio::time::timeout(FOLLOW_LIMIT, self.follow_returns(&claimed)).await;
        if let Err(e) = done.unwrap_or_else(|_| Err(Error::internal("it was not done in time"))) {
            tracing::warn!(charge = %claimed.charge.id, error = %e.msg, "payments: the refunds of a charge wait on");
            self.returns_wait(&claimed, None, Some(&e.msg)).await?;
        }
        Ok(true)
    }

    async fn follow_returns(&self, claimed: &Claimed) -> Result<(), Error> {
        let charge = &claimed.charge;
        let Some(payment_ref) = &charge.payment_ref else {
            return Err(Error::internal("a paid charge has no payment"));
        };
        let Some(armed) = self.registry.armed(&charge.provider).await? else {
            return Err(Error::unavailable("the provider is not available"));
        };
        if armed.account != charge.account() {
            tracing::warn!(charge = %charge.id, "payments: the account of a charge was replaced, so what became of its refunds and disputes stays unknown");
            let stopped = sqlx::query(STOP_SQL).bind(&charge.id).bind(claimed.tries);
            return stopped.execute(&self.registry.pool).await.map(|_| ()).map_err(internal);
        }
        let provider = armed.provider.as_ref();
        let away = |e| Error::unavailable(words(e));
        let mut refunds = provider.refunds_of(payment_ref).await.map_err(away)?;
        let mut disputes = provider.disputes_of(payment_ref).await.map_err(away)?;
        // A refund that was refused because of a dispute, and why.
        let mut held_up: Option<(String, String)> = None;
        loop {
            let Some(taken) = self.take_returns(claimed, &refunds, &disputes).await? else {
                return Ok(());
            };
            let Some(send) = taken.send else {
                let (undone, why) = held_up.unzip();
                return self.returns_wait(claimed, undone.as_deref(), why.as_deref()).await;
            };
            let request = RefundRequest {
                refund_id: send.id.clone(),
                payment_ref: payment_ref.clone(),
                amount: send.amount,
                currency: send.currency.clone(),
            };
            disputes = Vec::new();
            match provider.refund(&request).await {
                Ok(held) => refunds = vec![held],
                Err(ProviderError::Refused(why)) => {
                    // An earlier request may be the reason of the refusal.
                    refunds = provider.refunds_of(payment_ref).await.map_err(away)?;
                    disputes = provider.disputes_of(payment_ref).await.map_err(away)?;
                    if refunds.iter().any(|r| r.refund_id.as_ref() == Some(&send.id)) {
                        continue;
                    }
                    let why = words(ProviderError::Refused(why));
                    if disputes.iter().any(|d| d.state == DisputeState::Opened) {
                        held_up = Some((send.id, why));
                    } else {
                        self.end_refund(&send, None, &why).await?;
                    }
                }
                Err(e @ ProviderError::NotSent(_)) => {
                    return self.returns_wait(claimed, Some(&send.id), Some(&words(e))).await
                }
                Err(e) => return self.returns_wait(claimed, None, Some(&words(e))).await,
            }
        }
    }

    /// Takes over what is held and tells what changed; `None` when the claim is lost.
    async fn take_returns(
        &self,
        claimed: &Claimed,
        refunds: &[HeldRefund],
        disputes: &[HeldDispute],
    ) -> Result<Option<TakenOver>, Error> {
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let taken: Option<String> = sqlx::query_scalar(TAKE_SQL)
            .bind(&claimed.charge.id)
            .bind(claimed.tries)
            .bind(json(&refunds)?)
            .bind(json(&disputes)?)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(taken) = taken else { return Ok(None) };
        let taken: TakenOver = read(&taken)?;
        self.tell_reversed(&mut tx, &claimed.charge, &taken).await?;
        tx.commit().await.map_err(internal)?;
        Ok(Some(taken))
    }

    async fn tell_reversed(&self, conn: &mut PgConnection, charge: &Row, taken: &TakenOver) -> Result<(), Error> {
        for change in &taken.changes {
            let told = ChargeReversed {
                charge_id: charge.id.clone(),
                caller: charge.caller.clone(),
                key: charge.key.clone(),
                user_id: charge.user_id.clone(),
                kind: change.kind,
                state: change.state,
                refund_key: change.refund_key.clone(),
                reference: change.reference.clone(),
                provider: charge.provider.clone(),
                amount: change.amount,
                currency: change.currency.clone(),
                returned: taken.returned,
            };
            self.bus
                .emit_tx(AnyTx::new(&mut *conn), &CHARGE_REVERSED, &told)
                .await
                .map_err(internal)?;
        }
        Ok(())
    }

    async fn returns_wait(&self, claimed: &Claimed, undone: Option<&str>, why: Option<&str>) -> Result<(), Error> {
        let too_long: Vec<String> = sqlx::query_scalar(WAIT_SQL)
            .bind(&claimed.charge.id)
            .bind(claimed.tries)
            .bind(undone)
            .bind(why)
            .bind(TOO_LONG_HOURS)
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        for refund in too_long {
            let Row { id, caller, key, .. } = &claimed.charge;
            tracing::warn!(refund, charge = %id, caller, key, why, "payments: a refund needs the operator");
        }
        Ok(())
    }

    /// Ends a refund as failed and tells it; `false` when it is not as `seen` any more.
    async fn end_refund(&self, seen: &Waiting, by: Option<&str>, why: &str) -> Result<bool, Error> {
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let ended: Option<String> = sqlx::query_scalar(END_SQL)
            .bind(&seen.id)
            .bind(by)
            .bind(why)
            .bind(&seen.refund_ref)
            .bind(&seen.last_sent_at)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let Some(ended) = ended else { return Ok(false) };
        let EndedRefund { charge, taken } = read(&ended)?;
        self.tell_reversed(&mut tx, &charge, &taken).await?;
        tx.commit().await.map_err(internal)?;
        Ok(true)
    }

    /// Ends the refund `id` as failed for an operator, when no request is on its way and the provider does not hold it. A
    /// provider that cannot be asked stops only one of the last day.
    pub(crate) async fn end_refund_by_hand(&self, id: &str, by: &str, why: &str) -> Result<ByHand, Error> {
        let not_now = |why: String| Ok(ByHand::NotNow(why));
        let seen: Option<String> = sqlx::query_scalar(SEEN_SQL)
            .bind(id)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let Some(seen) = seen else { return Ok(ByHand::Changed) };
        let seen: Seen = read(&seen)?;
        if !seen.settled {
            return not_now(
                "A request can still be on its way. It can be ended an hour after it was last sent.".into(),
            );
        }
        match tokio::time::timeout(LOOK_LIMIT, self.refunds_at_provider(&seen.charge)).await {
            Ok(Ok(held)) => {
                let known = |r: &&HeldRefund| {
                    r.refund_id.as_deref() == Some(id) || Some(&r.refund_ref) == seen.refund.refund_ref.as_ref()
                };
                if let Some(held) = held.iter().find(known) {
                    self.look_again(&seen.charge.id).await?;
                    return not_now(format!(
                        "The provider holds it as {}, so its end comes from there; it is looked at now.",
                        held.refund_ref
                    ));
                }
            }
            Ok(Err(_)) | Err(_) if seen.forgotten => {}
            Ok(Err(why)) => return not_now(format!("The provider does not tell whether it was made: {why}")),
            Err(_) => return not_now("The provider did not answer in time whether it was made.".into()),
        }
        Ok(
            match self
                .end_refund(&seen.refund, Some(by), &format!("ended by hand: {why}"))
                .await?
            {
                true => ByHand::Done,
                false => ByHand::Changed,
            },
        )
    }

    async fn refunds_at_provider(&self, charge: &Row) -> Result<Vec<HeldRefund>, String> {
        let armed = self.registry.of(&charge.provider, &charge.account()).await;
        let provider = armed.map_err(|e| e.msg)?.provider;
        let payment_ref = charge.payment_ref.as_deref().unwrap_or_default();
        provider.refunds_of(payment_ref).await.map_err(words)
    }
}

/// A webhook told of a refund or a dispute of the payment: the paid charge it belongs to is looked at with the next pass.
/// `given_back` is a refund that is made, with its currency.
pub(crate) async fn told(
    conn: &mut PgConnection,
    provider: &str,
    account: &ProviderAccount,
    payment_ref: &str,
    given_back: Option<(i64, &str)>,
) -> Result<Taken, Error> {
    let taken: bool = sqlx::query_scalar(TOLD_SQL)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(payment_ref)
        .bind(given_back.map(|(amount, _)| amount))
        .bind(given_back.map(|(_, currency)| currency))
        .fetch_one(&mut *conn)
        .await
        .map_err(internal)?;
    Ok(match taken {
        true => Taken::Done,
        false => Taken::NotYet("no charge that was paid has its payment".into()),
    })
}

#[cfg(test)]
#[path = "refunds_tests.rs"]
mod tests;
