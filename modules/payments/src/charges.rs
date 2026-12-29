//! Charging a saved method without the person, once per key of a caller.
//!
//! [`Charging::charge`] only writes a charge down; the job ([`run`]) takes it to its end. [`Charging::follow`] is the
//! one way a charge moves: it is looked up when a request may have worked, sent when surely none did, and ended by what
//! the provider holds. So a lost answer, a restart and a webhook, which only makes a charge due ([`told`]), all end
//! there. The table and what is written together are in `charges_schema`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bus::{AnyTx, Bus};
use opsapi::Error;
use paymentsapi::{
    Charge, ChargeAnswer, ChargeState as Stands, Charges, DeclineReason as Reason, NewCharge, MAX_CALLER_BYTES,
    MAX_CHARGE_AMOUNT, MAX_CHARGE_KEY_BYTES, MAX_STATEMENT_BYTES,
};
use paymentsevents::{ChargeChange, ChargeChanged, CHARGE_CHANGED};
use serde::Deserialize;
use sqlx::PgConnection;
use tokio::sync::{watch, Notify};
use tokio::time::MissedTickBehavior;

use crate::border::{
    ChargeQuery, ChargeRequest, ChargeState, DeclineReason, HeldCharge, Mode, PaymentProvider, ProviderAccount,
    ProviderError,
};
use crate::facts::Taken;
use crate::registry::{internal, Registry};

/// How many charges this process takes to a provider at once.
const LANES: usize = 4;

const TICK: Duration = Duration::from_secs(5);

/// How long a claimed charge is left to the one who claimed it.
const LEASE: Duration = Duration::from_secs(120);

/// Under [`LEASE`], so nobody works on after it.
const FOLLOW_LIMIT: Duration = Duration::from_secs(90);

/// A request is sent again for so long after the first one; providers forget a key after 24 hours.
const REPEAT_HOURS: i32 = 23;
/// A charge nobody could send in this time is given up: nobody expects it any more.
const SEND_HOURS: i32 = 72;
/// After this time a charge the provider does not decide goes to the operator.
const TOO_LONG_HOURS: i32 = 72;

const MAKE_SQL: &str = "SELECT payments.make_charge($1, $2, $3, $4, $5, $6, $7, $8)::text";

const READ_SQL: &str = "SELECT to_jsonb(c)::text FROM payments.charges c WHERE caller = $1 AND key = $2";

/// Only charges of the providers this build knows, `$1`. One that waits for its turn is not claimed.
const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT c.id FROM payments.charges c \
   WHERE c.state = 'waiting' AND c.next_at <= now() AND c.leased_until <= now() AND c.provider = ANY($1) \
     AND (c.first_sent_at IS NOT NULL \
          OR NOT EXISTS (SELECT 1 FROM payments.charges h WHERE h.method_id = c.method_id AND h.holds_turn)) \
   ORDER BY c.next_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE payments.charges c SET tries = c.tries + 1, leased_until = now() + make_interval(secs => $2), \
       next_at = now() + make_interval(secs => $2) \
  FROM due WHERE c.id = due.id \
RETURNING jsonb_build_object('charge', to_jsonb(c), \
  'given_up', c.first_sent_at IS NULL AND c.created_at <= now() - make_interval(hours => $3))::text";

const SEND_SQL: &str = "SELECT payments.send_charge($1, $2, make_interval(hours => $3))";

const WAITS_SQL: &str = "SELECT payments.charge_waits($1, $2, $3, $4, $5, $6, make_interval(hours => $7))";

const DECLINED_SQL: &str = "\
UPDATE payments.charges SET payment_ref = $2, decline_reason = $3 WHERE id = $1 AND state = 'waiting'";

const END_SQL: &str = "SELECT payments.end_charge($1, $2, $3, $4, $5)::text";

const TOLD_SQL: &str = "SELECT payments.charge_told($1, $2, $3, $4, $5, $6)";

/// A row of `payments.charges`.
#[derive(Clone, Deserialize)]
struct Row {
    id: String,
    caller: String,
    key: String,
    user_id: String,
    method_id: String,
    amount: i64,
    currency: String,
    statement: String,
    provider: String,
    account: String,
    mode: Mode,
    customer_ref: String,
    method_ref: String,
    payment_ref: Option<String>,
    state: Stands,
    decline_reason: Option<Reason>,
    unanswered: i32,
    tries: i32,
    late_paid_at: Option<String>,
}

impl Row {
    fn shown(self) -> Charge {
        Charge {
            id: self.id,
            state: self.state,
            decline_reason: self.decline_reason.filter(|_| self.state == Stands::Declined),
            method_id: self.method_id,
            amount: self.amount,
            currency: self.currency,
            provider: self.provider,
            payment_ref: self.payment_ref,
            paid_late: self.late_paid_at.is_some(),
        }
    }

    fn changed(self, change: ChargeChange) -> ChargeChanged {
        ChargeChanged {
            charge_id: self.id,
            caller: self.caller,
            key: self.key,
            user_id: self.user_id,
            change,
            provider: self.provider,
            amount: self.amount,
            currency: self.currency,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum NotMade {
    OtherContents,
    NoSuchMethod,
    MethodExpired,
    AccountDeleted,
    SecretsChanged,
}

#[derive(Deserialize)]
struct At {
    provider: String,
    account: ProviderAccount,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Made {
    Charge(Box<Row>),
    Refused(NotMade),
    At(At),
}

#[derive(Deserialize)]
struct Claimed {
    charge: Row,
    /// It was never sent, and nobody expects it any more.
    given_up: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Ending {
    Ended(Box<Row>),
    /// The end it had before.
    Before(Stands),
    /// A request may still have made a payment.
    #[expect(dead_code, reason = "it says no more than its name")]
    Open(bool),
}

/// Why a claimed charge waits on.
#[derive(Default)]
struct Waits<'a> {
    /// The last request surely did nothing.
    undone: bool,
    payment_ref: Option<&'a str>,
    attention: Option<&'static str>,
    why: &'a str,
}

/// An end without a payment.
struct Unpaid<'a> {
    change: ChargeChange,
    undone: bool,
    why: &'a str,
    /// What the charge waits with when a request may still have made a payment.
    else_attention: Option<&'static str>,
}

pub(crate) struct Charging {
    registry: Arc<Registry>,
    bus: Arc<Bus>,
    /// A charge was made here, so nobody waits for the next tick.
    made: Notify,
}

fn is_name(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_graphic())
}

fn is_statement(text: &str) -> bool {
    (1..=MAX_STATEMENT_BYTES).contains(&text.len())
        && text
            .bytes()
            .all(|b| (b' '..=b'~').contains(&b) && !b"<>\\'\"*".contains(&b))
        && text.bytes().any(|b| b.is_ascii_alphabetic())
}

fn check(new: &NewCharge) -> Result<(), Error> {
    let refused = |why: String| Err(Error::invalid(why));
    if !is_name(&new.caller, MAX_CALLER_BYTES) {
        return refused(format!("caller is ASCII without spaces, 1 to {MAX_CALLER_BYTES} bytes"));
    }
    if !is_name(&new.key, MAX_CHARGE_KEY_BYTES) {
        return refused(format!(
            "key is ASCII without spaces, 1 to {MAX_CHARGE_KEY_BYTES} bytes"
        ));
    }
    if !(1..=MAX_CHARGE_AMOUNT).contains(&new.amount) {
        return refused(format!("amount is from 1 to {MAX_CHARGE_AMOUNT}"));
    }
    if new.currency.len() != 3 || !new.currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return refused("currency is three capital letters".into());
    }
    if !is_statement(&new.statement) {
        return refused(format!(
            "statement is printable ASCII with a letter and without < > \\ ' \" *, 1 to {MAX_STATEMENT_BYTES} bytes"
        ));
    }
    Ok(())
}

fn words(error: ProviderError) -> String {
    match error {
        ProviderError::Refused(why) => format!("refused: {why}"),
        ProviderError::NotSent(why) => format!("not sent: {why}"),
        ProviderError::Unclear(why) => format!("no clear answer: {why}"),
        ProviderError::Stuck(why) => format!("a failure that a repeat brings again: {why}"),
    }
}

/// The state a change leaves, as it is stored.
fn state_word(change: ChargeChange) -> &'static str {
    match change {
        ChargeChange::Succeeded => "succeeded",
        ChargeChange::Declined => "declined",
        ChargeChange::NeedsCustomer => "needs_customer",
        ChargeChange::Cancelled => "cancelled",
        ChargeChange::NotMade => "not_made",
        ChargeChange::SucceededLate => unreachable!("a late success is no state"),
    }
}

fn reason_word(reason: DeclineReason) -> &'static str {
    match reason {
        DeclineReason::NoFunds => "no_funds",
        DeclineReason::Expired => "expired",
        DeclineReason::Refused => "refused",
    }
}

fn read<'a, T: Deserialize<'a>>(answer: &'a str) -> Result<T, Error> {
    serde_json::from_str(answer).map_err(internal)
}

impl Charging {
    pub(crate) fn new(registry: Arc<Registry>, bus: Arc<Bus>) -> Charging {
        Charging {
            registry,
            bus,
            made: Notify::new(),
        }
    }

    async fn make(&self, new: &NewCharge, version: Option<i64>) -> Result<Made, Error> {
        let answer: String = sqlx::query_scalar(MAKE_SQL)
            .bind(&new.caller)
            .bind(&new.key)
            .bind(&new.user_id)
            .bind(&new.method_id)
            .bind(new.amount)
            .bind(&new.currency)
            .bind(&new.statement)
            .bind(version)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        read(&answer)
    }

    /// Claims the charge that is due longest and takes it as far as it goes now; `false` when none is due.
    pub(crate) async fn next(&self) -> Result<bool, Error> {
        let Some(claimed) = self.claim().await? else {
            return Ok(false);
        };
        let followed = tokio::time::timeout(FOLLOW_LIMIT, self.follow(&claimed)).await;
        if let Err(e) = followed.unwrap_or_else(|_| Err(Error::internal("it was not done in time"))) {
            tracing::warn!(charge = %claimed.charge.id, error = %e.msg, "payments: a charge waits on");
            let why = e.msg.as_str();
            self.waits(
                &claimed.charge,
                Waits {
                    why,
                    ..Waits::default()
                },
            )
            .await?;
        }
        Ok(true)
    }

    async fn claim(&self) -> Result<Option<Claimed>, Error> {
        let providers: Vec<&str> = self.registry.kinds.iter().map(|k| k.name()).collect();
        let claimed: Option<String> = sqlx::query_scalar(CLAIM_SQL)
            .bind(providers)
            .bind(LEASE.as_secs_f64())
            .bind(SEND_HOURS)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        claimed.as_deref().map(read).transpose()
    }

    async fn follow(&self, claimed: &Claimed) -> Result<(), Error> {
        let charge = &claimed.charge;
        if claimed.given_up {
            let unpaid = Unpaid {
                change: ChargeChange::NotMade,
                undone: false,
                why: "it could not be sent in time",
                else_attention: None,
            };
            return self.end_unpaid(charge, unpaid).await;
        }
        let account = ProviderAccount {
            id: charge.account.clone(),
            mode: charge.mode,
        };
        let armed = self.registry.of(&charge.provider, &account).await?;
        let provider = armed.provider.as_ref();
        let query = match &charge.payment_ref {
            Some(payment_ref) => Some(ChargeQuery::Payment {
                payment_ref: payment_ref.clone(),
            }),
            None if charge.unanswered > 0 => Some(ChargeQuery::Mark {
                charge_id: charge.id.clone(),
                customer_ref: charge.customer_ref.clone(),
            }),
            None => None,
        };
        let found = match query {
            None => None,
            Some(query) => match provider.find_charge(&query).await {
                Ok(None) if charge.payment_ref.is_some() => {
                    let why = "the provider does not know its own payment";
                    return self
                        .waits(
                            charge,
                            Waits {
                                why,
                                ..Waits::default()
                            },
                        )
                        .await;
                }
                Ok(found) => found,
                Err(e) => {
                    let why = words(e);
                    return self
                        .waits(
                            charge,
                            Waits {
                                why: &why,
                                ..Waits::default()
                            },
                        )
                        .await;
                }
            },
        };
        let held = match found {
            Some(held) => Some(held),
            None => self.send(charge, provider).await?,
        };
        match held {
            Some(held) => self.take(charge, provider, held).await,
            None => Ok(()),
        }
    }

    /// Sends a charge no request of which has made a payment, as far as anybody knows; the payment, or `None` when the
    /// charge was ended or waits.
    async fn send(&self, charge: &Row, provider: &dyn PaymentProvider) -> Result<Option<HeldCharge>, Error> {
        let sent: String = sqlx::query_scalar(SEND_SQL)
            .bind(&charge.id)
            .bind(charge.tries)
            .bind(REPEAT_HOURS)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        let not_sent = |change, why| Unpaid {
            change,
            undone: false,
            why,
            else_attention: Some("unanswered"),
        };
        match sent.as_str() {
            "go" => {}
            "over" => {
                let unpaid = not_sent(ChargeChange::NotMade, "too old to be sent again");
                return self.end_unpaid(charge, unpaid).await.map(|()| None);
            }
            "unusable" => {
                let unpaid = not_sent(ChargeChange::Cancelled, "the payment method is out of use");
                return self.end_unpaid(charge, unpaid).await.map(|()| None);
            }
            "turn" => {
                let why = "another charge of the method is on its way";
                return self
                    .waits(
                        charge,
                        Waits {
                            why,
                            ..Waits::default()
                        },
                    )
                    .await
                    .map(|()| None);
            }
            _ => return Ok(None),
        }
        let request = ChargeRequest {
            charge_id: charge.id.clone(),
            customer_ref: charge.customer_ref.clone(),
            method_ref: charge.method_ref.clone(),
            amount: charge.amount,
            currency: charge.currency.clone(),
            statement: charge.statement.clone(),
        };
        let error = match provider.charge(&request).await {
            Ok(held) => return Ok(Some(held)),
            Err(e) => e,
        };
        let refused = matches!(error, ProviderError::Refused(_));
        let undone = matches!(error, ProviderError::Refused(_) | ProviderError::NotSent(_));
        let why = words(error);
        if refused {
            let unpaid = Unpaid {
                change: ChargeChange::NotMade,
                undone,
                why: &why,
                else_attention: None,
            };
            self.end_unpaid(charge, unpaid).await?;
        } else {
            let waits = Waits {
                undone,
                why: &why,
                ..Waits::default()
            };
            self.waits(charge, waits).await?;
        }
        Ok(None)
    }

    /// Takes over what the provider holds for the charge.
    async fn take(&self, charge: &Row, provider: &dyn PaymentProvider, mut held: HeldCharge) -> Result<(), Error> {
        let ours = held.charge_id.as_deref() == Some(charge.id.as_str());
        if !ours || held.amount != charge.amount || held.currency != charge.currency {
            tracing::error!(charge = %charge.id, payment_ref = %held.payment_ref, "payments: the provider holds another payment for a charge");
            let waits = Waits {
                attention: Some("other_payment"),
                why: "the provider holds another payment under its mark",
                ..Waits::default()
            };
            return self.waits(charge, waits).await;
        }
        let payment_ref = held.payment_ref.clone();
        let mut waits = Waits {
            payment_ref: Some(&payment_ref),
            ..Waits::default()
        };
        let mut declined = charge.decline_reason.is_some();
        if let ChargeState::Declined(reason) = held.state {
            // Kept before the cancellation: afterwards the provider only tells of a cancelled payment.
            sqlx::query(DECLINED_SQL)
                .bind(&charge.id)
                .bind(&payment_ref)
                .bind(reason_word(reason))
                .execute(&self.registry.pool)
                .await
                .map_err(internal)?;
            declined = true;
            held = match provider.cancel_charge(&payment_ref).await {
                Ok(held) => held,
                Err(e) => {
                    let why = words(e);
                    waits.why = &why;
                    return self.waits(charge, waits).await;
                }
            };
        }
        let change = match held.state {
            ChargeState::Succeeded => ChargeChange::Succeeded,
            ChargeState::Cancelled if declined => ChargeChange::Declined,
            ChargeState::Cancelled => ChargeChange::Cancelled,
            ChargeState::Pending => {
                waits.why = "the provider has not decided";
                return self.waits(charge, waits).await;
            }
            ChargeState::NeedsCustomer => {
                waits.why = "the customer is needed";
                waits.attention = Some("needs_customer");
                return self.waits(charge, waits).await;
            }
            ChargeState::Declined(_) => {
                waits.why = "it was declined and is not cancelled yet";
                return self.waits(charge, waits).await;
            }
        };
        self.end(charge, change, Some(&payment_ref), false, None)
            .await
            .map(drop)
    }

    async fn waits(&self, charge: &Row, waits: Waits<'_>) -> Result<(), Error> {
        sqlx::query(WAITS_SQL)
            .bind(&charge.id)
            .bind(charge.tries)
            .bind(waits.undone)
            .bind(waits.payment_ref)
            .bind(waits.attention)
            .bind(waits.why)
            .bind(TOO_LONG_HOURS)
            .execute(&self.registry.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    async fn end_unpaid(&self, charge: &Row, unpaid: Unpaid<'_>) -> Result<(), Error> {
        let ended = self
            .end(charge, unpaid.change, None, unpaid.undone, Some(unpaid.why))
            .await?;
        if ended {
            return Ok(());
        }
        let waits = Waits {
            undone: unpaid.undone,
            attention: unpaid.else_attention,
            why: unpaid.why,
            ..Waits::default()
        };
        self.waits(charge, waits).await
    }

    /// Ends the charge and tells it, once; `false` when a request may still have made a payment.
    async fn end(
        &self,
        charge: &Row,
        change: ChargeChange,
        payment_ref: Option<&str>,
        undone: bool,
        why: Option<&str>,
    ) -> Result<bool, Error> {
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let answer: String = sqlx::query_scalar(END_SQL)
            .bind(&charge.id)
            .bind(state_word(change))
            .bind(payment_ref)
            .bind(undone)
            .bind(why)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        match read(&answer)? {
            Ending::Ended(row) => {
                self.bus
                    .emit_tx(AnyTx::new(&mut *tx), &CHARGE_CHANGED, &row.changed(change))
                    .await
                    .map_err(internal)?;
                tx.commit().await.map_err(internal)?;
                Ok(true)
            }
            Ending::Before(state) => {
                if change == ChargeChange::Succeeded && state != Stands::Succeeded {
                    tracing::error!(charge = %charge.id, payment_ref, ?state, "payments: a charge was paid after it had ended");
                }
                Ok(true)
            }
            Ending::Open(_) => Ok(false),
        }
    }
}

/// A webhook told of a payment: its charge is looked up with the next pass. One that was paid after its charge had
/// ended another way waits, as nothing takes it here.
pub(crate) async fn told(
    conn: &mut PgConnection,
    provider: &str,
    account: &ProviderAccount,
    held: &HeldCharge,
) -> Result<Taken, Error> {
    let done: bool = sqlx::query_scalar(TOLD_SQL)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(&held.charge_id)
        .bind(&held.payment_ref)
        .bind(held.state == ChargeState::Succeeded)
        .fetch_one(conn)
        .await
        .map_err(internal)?;
    Ok(if done {
        Taken::Done
    } else {
        Taken::NotYet("it was paid after its charge had ended another way".into())
    })
}

/// The job that takes the charges to their ends.
pub(crate) async fn run(charging: Arc<Charging>, stop: watch::Receiver<bool>) {
    futures::future::join_all((0..LANES).map(|_| lane(&charging, stop.clone()))).await;
}

async fn lane(charging: &Charging, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = charging.made.notified() => {}
            _ = tick.tick() => {}
        }
        while !*stop.borrow() {
            match charging.next().await {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    tracing::warn!(error = %e.msg, "payments: a pass over the charges failed");
                    break;
                }
            }
        }
    }
}

#[async_trait]
impl Charges for Charging {
    async fn charge(&self, charge: NewCharge) -> Result<ChargeAnswer, Error> {
        check(&charge)?;
        let mut version = None;
        // Twice around: the operator may change the secrets between the reading and the writing.
        for _ in 0..4 {
            match self.make(&charge, version).await? {
                Made::Charge(row) => {
                    self.made.notify_one();
                    return Ok(ChargeAnswer::Charge(row.shown()));
                }
                Made::At(at) => version = Some(self.registry.of(&at.provider, &at.account).await?.version),
                Made::Refused(NotMade::SecretsChanged) => version = None,
                Made::Refused(NotMade::OtherContents) => return Ok(ChargeAnswer::OtherContents),
                Made::Refused(NotMade::NoSuchMethod) => return Ok(ChargeAnswer::NoSuchMethod),
                Made::Refused(NotMade::MethodExpired) => return Ok(ChargeAnswer::MethodExpired),
                Made::Refused(NotMade::AccountDeleted) => return Ok(ChargeAnswer::AccountDeleted),
            }
        }
        Err(Error::unavailable("payments: the provider is being set up; ask again"))
    }

    async fn charge_by_key(&self, caller: String, key: String) -> Result<Option<Charge>, Error> {
        let row: Option<String> = sqlx::query_scalar(READ_SQL)
            .bind(caller)
            .bind(key)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let row: Option<Row> = row.as_deref().map(read).transpose()?;
        Ok(row.map(Row::shown))
    }
}

#[cfg(test)]
#[path = "charges_tests.rs"]
mod tests;
