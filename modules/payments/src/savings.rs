//! Saving a payment method: the page of the provider is opened for a person who agreed to it, and what became of it is
//! learned from the provider alone.
//!
//! A saving is settled in one place, [`Savings::settle`]. The person who comes back, the job that asks about open
//! savings ([`Savings::ask_due`]) and a webhook, which only makes a saving due ([`saving_moved`]), all end there.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use bus::{AnyTx, Bus};
use opsapi::{Error, Identity, Status};
use paymentsapi::{
    MethodState, Methods, PaymentMethod, Saving, SavingConsent, StartedSaving, CONSENT_CHANGED, EMAIL_NOT_VERIFIED,
    GUEST_ACCOUNT, MAX_METHODS_PER_PERSON, MAX_RETURN_URL_BYTES, MAX_SAVINGS_PER_HOUR, NO_PROVIDER, SAVING_PARAMETER,
    TOO_MANY_METHODS, TOO_MANY_SAVINGS,
};
use paymentsevents::{MethodChange, MethodChanged, METHOD_CHANGED};
use serde::Deserialize;
use sqlx::PgConnection;
use tokio::sync::Semaphore;

use crate::border::{Mode, ProviderAccount, ProviderError, SavedMethod, SavingPage, SavingRequest, SavingState};
use crate::consent;
use crate::facts::Taken;
use crate::registry::{internal, Armed, Registry};
use crate::settings::{load_setting, return_origins};

const ACCOUNTS_DEADLINE: Duration = Duration::from_secs(5);

/// How many savings this process asks providers about at once, and how long one waits for its turn.
const CALLS_AT_ONCE: usize = 16;
const TURN_DEADLINE: Duration = Duration::from_secs(5);

/// A start without an answer is sent again for so long; providers forget a key after 24 hours.
const REPEAT_HOURS: i64 = 23;
/// An open saving is asked about for so long, and then `asks_left` times more; its page is open for a day.
const ASK_HOURS: i64 = 72;

const DUE_BATCH: i64 = 20;

const BEGIN_SQL: &str = "\
SELECT payments.begin_saving($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, make_interval(hours => $14::int))::text";

const DUE_SQL: &str = "\
SELECT payments.due_savings($1, $2, make_interval(hours => $3::int), make_interval(hours => $4::int))::text";

const SETTLE_SQL: &str = "SELECT payments.settle_saving($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)::text";

/// A saving that nobody keeps is surely not ours unless one of ours waits for the answer with its reference.
const MOVED_SQL: &str = "\
WITH ours AS ( \
  SELECT id, state, saving_ref FROM payments.savings WHERE (provider, account, mode) = ($1, $2, $3) \
     AND (saving_ref = $4 OR state = 'starting') \
), due AS ( \
  UPDATE payments.savings s SET next_ask_at = now(), asks_left = 5 FROM ours \
   WHERE s.id = ours.id AND ours.saving_ref = $4 AND s.state IN ('open', 'not_known') \
) \
SELECT EXISTS (SELECT 1 FROM ours WHERE saving_ref = $4) OR NOT EXISTS (SELECT 1 FROM ours)";

/// A method that nobody keeps is surely not ours unless a saving of ours can still bring it, one that was given up
/// included.
const REMOVED_SQL: &str = "\
SELECT NOT EXISTS (SELECT 1 FROM payments.methods WHERE (provider, account, mode, method_ref) = ($1, $2, $3, $4)) \
   AND NOT EXISTS (SELECT 1 FROM payments.savings \
                    WHERE (provider, account, mode) = ($1, $2, $3) AND state IN ('starting', 'open', 'not_known'))";

/// A card is good to the end of its month.
const READ_SQL: &str = "\
SELECT s.state, s.provider, s.account, s.mode, s.saving_ref, m.id AS method_id, m.brand, m.last_four, m.expiry_month, \
       m.expiry_year, make_date(m.expiry_year, m.expiry_month, 1) + interval '1 month' <= now() AT TIME ZONE 'UTC' AS expired \
  FROM payments.savings s LEFT JOIN payments.methods m ON m.id = s.method_id AND m.state = 'active' \
 WHERE s.id = $1 AND s.user_id = $2";

/// The start of a saving as `payments.saving_request` gives it.
#[derive(Clone, Deserialize)]
struct Start {
    id: String,
    provider: String,
    account: ProviderAccount,
    /// Emptied when the page is open.
    email: Option<String>,
    return_url: String,
    language: String,
    saving_ref: Option<String>,
    customer_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum NotBegun {
    Purged,
    TooManySavings,
    TooManyMethods,
    SecretsChanged,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Begun {
    Refused {
        refused: NotBegun,
    },
    Begun {
        saving: Box<Start>,
        founder: Option<Box<Start>>,
    },
}

#[derive(Deserialize)]
struct SavedNow {
    method_id: String,
    user_id: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Settled {
    Refused { refused: String },
    Settled { settled: String, saved: Option<SavedNow> },
}

#[derive(sqlx::FromRow)]
struct SavingRow {
    state: String,
    provider: String,
    account: String,
    mode: String,
    saving_ref: Option<String>,
    method_id: Option<String>,
    brand: Option<String>,
    last_four: Option<String>,
    expiry_month: Option<i16>,
    expiry_year: Option<i16>,
    expired: Option<bool>,
}

impl SavingRow {
    fn method(self) -> Option<PaymentMethod> {
        Some(PaymentMethod {
            id: self.method_id?,
            brand: self.brand?,
            last_four: self.last_four?,
            expiry_month: self.expiry_month?.try_into().ok()?,
            expiry_year: self.expiry_year?.try_into().ok()?,
            state: if self.expired? {
                MethodState::Expired
            } else {
                MethodState::Active
            },
        })
    }
}

pub(crate) struct Savings {
    registry: Arc<Registry>,
    contacts: OnceLock<Arc<dyn Contacts>>,
    bus: Arc<Bus>,
    calls: Semaphore,
}

fn refused(status: Status, word: &str, why: &str) -> Error {
    Error::new(status, format!("{word}: {why}"))
}

fn no_provider() -> Error {
    refused(
        Status::Unavailable,
        NO_PROVIDER,
        "no payment method can be saved here now",
    )
}

fn not_now() -> Error {
    Error::unavailable("payments: the payment provider did not answer as expected; try again")
}

fn no_such_saving() -> Error {
    Error::not_found("no such saving")
}

fn is_uuid(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

fn caller(identity: &Identity) -> Result<&str, Error> {
    identity
        .user_id()
        .ok_or_else(|| Error::invalid("missing user identity"))
}

/// `url` in two parts with the saving's id to go between them, in the query and before the fragment.
fn around_the_id(url: &str) -> (String, String) {
    let (page, fragment) = match url.split_once('#') {
        Some((page, fragment)) => (page, format!("#{fragment}")),
        None => (url, String::new()),
    };
    let sign = if page.contains('?') { '&' } else { '?' };
    (format!("{page}{sign}{SAVING_PARAMETER}="), fragment)
}

impl Savings {
    pub(crate) fn new(registry: Arc<Registry>, bus: Arc<Bus>) -> Savings {
        Savings {
            registry,
            contacts: OnceLock::new(),
            bus,
            calls: Semaphore::new(CALLS_AT_ONCE),
        }
    }

    pub(crate) fn set_contacts(&self, contacts: Arc<dyn Contacts>) {
        let _ = self.contacts.set(contacts);
    }

    /// The verified email of somebody who is surely no guest.
    async fn email_of(&self, user: &str) -> Result<String, Error> {
        let contacts = self
            .contacts
            .get()
            .ok_or_else(|| Error::internal("payments: the contacts of accounts are not wired"))?;
        let asked = tokio::time::timeout(ACCOUNTS_DEADLINE, contacts.contact_of(user.to_owned())).await;
        let failure = match asked {
            Ok(Ok(UserContact::Address { guest: Some(true), .. })) => {
                return Err(refused(
                    Status::Forbidden,
                    GUEST_ACCOUNT,
                    "a guest cannot save a payment method",
                ))
            }
            Ok(Ok(UserContact::Address {
                email,
                verified: true,
                guest: Some(false),
                ..
            })) => return Ok(email),
            Ok(Ok(UserContact::Address { verified: true, .. })) => "it does not know who is a guest".to_owned(),
            Ok(Ok(_)) => {
                return Err(refused(
                    Status::Forbidden,
                    EMAIL_NOT_VERIFIED,
                    "verify the email address of the account first",
                ))
            }
            // Every error is no answer, NotFound included: a process that does not know the call gives it.
            Ok(Err(e)) => format!("{:?}: {}", e.status, e.msg),
            Err(_) => format!("no answer within {ACCOUNTS_DEADLINE:?}"),
        };
        tracing::warn!(error = %failure, "payments: accounts did not say who saves a payment method");
        Err(Error::unavailable("the account cannot be checked now; try again"))
    }

    /// Waits for a turn to ask a provider. Without one nothing was sent.
    async fn turn(&self) -> Result<tokio::sync::SemaphorePermit<'_>, ProviderError> {
        match tokio::time::timeout(TURN_DEADLINE, self.calls.acquire()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => Err(ProviderError::NotSent("too many calls to providers at once".into())),
        }
    }

    async fn start(
        &self,
        user: &str,
        consent_version: &str,
        language: &str,
        return_url: &str,
    ) -> Result<StartedSaving, Error> {
        if return_url.len() > MAX_RETURN_URL_BYTES {
            return Err(Error::invalid(format!(
                "return_url is longer than {MAX_RETURN_URL_BYTES} bytes"
            )));
        }
        let consent = consent::current(language)?;
        if consent.version != consent_version {
            return Err(refused(
                Status::Conflict,
                CONSENT_CHANGED,
                "the text was changed; read it again",
            ));
        }
        let email = self.email_of(user).await?;
        let origins = load_setting(&self.registry.pool, &self.registry.origins_setting)
            .await
            .map_err(internal)?;
        return_origins(origins.as_ref().map(|s| &s.value))
            .check(return_url, MAX_RETURN_URL_BYTES)
            .map_err(Error::invalid)?;
        // Again once: the operator may change the secrets between the reading and the writing.
        for _ in 0..2 {
            let armed = self.registry.current().await?.ok_or_else(no_provider)?;
            match self.begin(user, &armed, &email, return_url, &consent).await? {
                Begun::Begun { mut saving, founder } => {
                    if let Some(founder) = founder {
                        match self.open(&armed, &founder).await {
                            Ok(page) => saving.customer_ref = Some(page.customer_ref),
                            Err(e) => {
                                self.not_opened(&saving.id, true, "another saving had to be answered first")
                                    .await?;
                                return Err(e);
                            }
                        }
                    }
                    let page = self.open(&armed, &saving).await?;
                    return Ok(StartedSaving {
                        saving_id: saving.id,
                        url: page.url,
                    });
                }
                Begun::Refused { refused: why } => match why {
                    NotBegun::SecretsChanged => {}
                    NotBegun::Purged => return Err(Error::forbidden("the account was deleted")),
                    NotBegun::TooManySavings => {
                        return Err(refused(
                            Status::Conflict,
                            TOO_MANY_SAVINGS,
                            "too many were started in the last hour",
                        ))
                    }
                    NotBegun::TooManyMethods => {
                        return Err(refused(
                            Status::Conflict,
                            TOO_MANY_METHODS,
                            &format!("a person has at most {MAX_METHODS_PER_PERSON}, open pages included"),
                        ))
                    }
                },
            }
        }
        Err(not_now())
    }

    async fn begin(
        &self,
        user: &str,
        armed: &Armed,
        email: &str,
        return_url: &str,
        consent: &SavingConsent,
    ) -> Result<Begun, Error> {
        let (head, tail) = around_the_id(return_url);
        let begun: String = sqlx::query_scalar(BEGIN_SQL)
            .bind(user)
            .bind(armed.name)
            .bind(&armed.account.id)
            .bind(armed.account.mode.word())
            .bind(armed.version)
            .bind(email)
            .bind(head)
            .bind(tail)
            .bind(&consent.language)
            .bind(&consent.version)
            .bind(&consent.text)
            .bind(MAX_METHODS_PER_PERSON)
            .bind(MAX_SAVINGS_PER_HOUR)
            .bind(REPEAT_HOURS)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        serde_json::from_str(&begun).map_err(internal)
    }

    /// Sends the start of a saving that is recorded as sent, and records the answer.
    async fn open(&self, armed: &Armed, start: &Start) -> Result<SavingPage, Error> {
        let request = SavingRequest {
            saving_id: start.id.clone(),
            customer_ref: start.customer_ref.clone(),
            email: start.email.clone().unwrap_or_default(),
            return_url: start.return_url.clone(),
            language: start.language.clone(),
        };
        let asked = match self.turn().await {
            Ok(_turn) => armed.provider.start_saving(&request).await,
            Err(e) => Err(e),
        };
        let (surely, why) = match asked {
            Ok(page) => {
                let opened: bool = sqlx::query_scalar("SELECT payments.saving_opened($1, $2, $3)")
                    .bind(&start.id)
                    .bind(&page.saving_ref)
                    .bind(&page.customer_ref)
                    .fetch_one(&self.registry.pool)
                    .await
                    .map_err(internal)?;
                return if opened { Ok(page) } else { Err(not_now()) };
            }
            Err(ProviderError::Refused(why) | ProviderError::NotSent(why)) => (true, why),
            Err(ProviderError::Unclear(why)) => (false, why),
        };
        tracing::warn!(provider = armed.name, saving = %start.id, error = %why, "payments: no page to save a method was opened");
        self.not_opened(&start.id, surely, &why).await?;
        Err(not_now())
    }

    async fn not_opened(&self, saving: &str, surely: bool, why: &str) -> Result<(), Error> {
        sqlx::query("SELECT payments.saving_not_opened($1, $2, $3)")
            .bind(saving)
            .bind(surely)
            .bind(why)
            .execute(&self.registry.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }

    /// Asks the provider how the saving `saving_ref` of its account stands and keeps the end, once however often and
    /// from wherever it is asked. The state then; [`paymentsapi::SavingState::Open`] when it has not ended.
    pub(crate) async fn settle(&self, armed: &Armed, saving_ref: &str) -> Result<paymentsapi::SavingState, Error> {
        let asked = match self.turn().await {
            Ok(_turn) => armed.provider.saving_state(saving_ref).await,
            Err(e) => Err(e),
        };
        let (state, method) = match asked {
            Ok(SavingState::Open) => return Ok(paymentsapi::SavingState::Open),
            Ok(SavingState::Saved(method)) => ("saved", Some(method)),
            Ok(SavingState::Declined) => ("declined", None),
            Ok(SavingState::Ended) => ("ended", None),
            Err(e) => {
                tracing::warn!(provider = armed.name, saving_ref, error = ?e, "payments: the provider did not say how a saving stands");
                return Err(not_now());
            }
        };
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let answer: String = settle_query(armed, saving_ref, state, method.as_ref())
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        let settled = match serde_json::from_str(&answer).map_err(internal)? {
            Settled::Settled { settled, saved } => {
                if let Some(saved) = saved {
                    let changed = MethodChanged {
                        method_id: saved.method_id,
                        user_id: saved.user_id,
                        change: MethodChange::Saved,
                        provider: armed.name.to_owned(),
                    };
                    self.bus
                        .emit_tx(AnyTx::new(&mut *tx), &METHOD_CHANGED, &changed)
                        .await
                        .map_err(internal)?;
                }
                settled
            }
            Settled::Refused { refused } => {
                tracing::warn!(
                    provider = armed.name,
                    saving_ref,
                    refused,
                    "payments: a saving was not settled"
                );
                return Err(not_now());
            }
        };
        tx.commit().await.map_err(internal)?;
        Ok(shown_state(&settled))
    }

    /// Asks about the savings that are due and sends the starts without an answer again; how many.
    pub(crate) async fn ask_due(&self) -> Result<usize, Error> {
        let providers: Vec<&str> = self.registry.kinds.iter().map(|k| k.name()).collect();
        let due: Vec<String> = sqlx::query_scalar(DUE_SQL)
            .bind(providers)
            .bind(DUE_BATCH)
            .bind(REPEAT_HOURS)
            .bind(ASK_HOURS)
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        for start in &due {
            let start: Start = serde_json::from_str(start).map_err(internal)?;
            if let Err(e) = self.follow(&start).await {
                tracing::warn!(saving = %start.id, error = %e.msg, "payments: an open saving waits on");
            }
        }
        Ok(due.len())
    }

    async fn follow(&self, start: &Start) -> Result<(), Error> {
        let armed = self.registry.of(&start.provider, &start.account).await;
        match (&start.saving_ref, armed) {
            (Some(saving_ref), armed) => self.settle(&armed?, saving_ref).await.map(drop),
            (None, Ok(armed)) => self.open(&armed, start).await.map(drop),
            // Claimed as sent, and it was not.
            (None, Err(e)) => self.not_opened(&start.id, true, &e.msg).await,
        }
    }

    async fn row(&self, user: &str, saving: &str) -> Result<SavingRow, Error> {
        let row = sqlx::query_as(READ_SQL).bind(saving).bind(user);
        let row = row.fetch_optional(&self.registry.pool).await.map_err(internal)?;
        row.ok_or_else(no_such_saving)
    }

    async fn read(&self, user: &str, saving: &str) -> Result<Saving, Error> {
        if !is_uuid(saving) {
            return Err(no_such_saving());
        }
        let mut row = self.row(user, saving).await?;
        if let ("open" | "not_known", Some(saving_ref)) = (row.state.as_str(), &row.saving_ref) {
            let account = ProviderAccount {
                id: row.account.clone(),
                mode: Mode::of(&row.mode).ok_or_else(|| internal(format!("unknown mode {:?}", row.mode)))?,
            };
            let armed = self.registry.of(&row.provider, &account).await?;
            if self.settle(&armed, saving_ref).await? != paymentsapi::SavingState::Open {
                row = self.row(user, saving).await?;
            }
        }
        Ok(Saving {
            id: saving.to_owned(),
            state: shown_state(&row.state),
            method: row.method(),
        })
    }
}

/// A webhook told that a saving moved: it is asked about with the next pass.
pub(crate) async fn saving_moved(
    conn: &mut PgConnection,
    provider: &str,
    account: &ProviderAccount,
    saving_ref: &str,
) -> Result<Taken, Error> {
    let done = told(conn, MOVED_SQL, provider, account, saving_ref).await?;
    Ok(if done {
        Taken::Done
    } else {
        Taken::NotYet("a saving that was started has no answer yet; it may be this one".into())
    })
}

/// A webhook told that a method was removed at the provider. One that is kept here waits, as nothing takes it out of
/// use yet.
pub(crate) async fn method_removed(
    conn: &mut PgConnection,
    provider: &str,
    account: &ProviderAccount,
    method_ref: &str,
) -> Result<Taken, Error> {
    let not_ours = told(conn, REMOVED_SQL, provider, account, method_ref).await?;
    Ok(if not_ours {
        Taken::Done
    } else {
        Taken::NotYet("the method is kept here or a saving may still bring it".into())
    })
}

async fn told(
    conn: &mut PgConnection,
    sql: &'static str,
    provider: &str,
    account: &ProviderAccount,
    reference: &str,
) -> Result<bool, Error> {
    sqlx::query_scalar(sql)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(reference)
        .fetch_one(conn)
        .await
        .map_err(internal)
}

fn shown_state(state: &str) -> paymentsapi::SavingState {
    match state {
        "saved" => paymentsapi::SavingState::Saved,
        "declined" => paymentsapi::SavingState::Declined,
        "ended" => paymentsapi::SavingState::Ended,
        _ => paymentsapi::SavingState::Open,
    }
}

type Scalar<'q> = sqlx::query::QueryScalar<'q, sqlx::Postgres, String, sqlx::postgres::PgArguments>;

fn settle_query<'q>(
    armed: &'q Armed,
    saving_ref: &'q str,
    state: &'static str,
    method: Option<&'q SavedMethod>,
) -> Scalar<'q> {
    sqlx::query_scalar(SETTLE_SQL)
        .bind(armed.name)
        .bind(&armed.account.id)
        .bind(armed.account.mode.word())
        .bind(armed.version)
        .bind(saving_ref)
        .bind(state)
        .bind(method.map(|m| &m.method_ref))
        .bind(method.map(|m| &m.customer_ref))
        .bind(method.map(|m| &m.brand))
        .bind(method.map(|m| &m.last_four))
        .bind(method.map(|m| i16::from(m.expiry_month)))
        .bind(method.map(|m| m.expiry_year as i16))
}

#[async_trait]
impl Methods for Savings {
    async fn saving_consent(&self, language: String) -> Result<SavingConsent, Error> {
        consent::current(&language)
    }

    async fn start_saving(
        &self,
        identity: Identity,
        consent_version: String,
        language: String,
        return_url: String,
    ) -> Result<StartedSaving, Error> {
        self.start(caller(&identity)?, &consent_version, &language, &return_url)
            .await
    }

    async fn saving(&self, identity: Identity, saving_id: String) -> Result<Saving, Error> {
        self.read(caller(&identity)?, &saving_id).await
    }
}

#[cfg(test)]
#[path = "savings_tests.rs"]
mod tests;
