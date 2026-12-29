//! A payment on the provider's page, once per key of a caller.
//!
//! [`Paging::open`] writes a page down before the provider is asked, so a lost answer is asked for again under the same key.
//! [`Paging::ask`] is the one way a page ends: by what the provider says of it. The caller, the job ([`run`]) and a webhook, which
//! only makes a page due, all end there. A paid page becomes an ordinary paid charge in the same transaction, and `charges` and
//! `refunds` know no page. The table is in `pages_schema`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bus::Bus;
use opsapi::{Error, Status};
use paymentsapi::{
    ClosePageAnswer, NewPage, Page, PageAnswer, PageState, Pages, MAX_CALLER_BYTES, MAX_CHARGE_AMOUNT,
    MAX_CHARGE_KEY_BYTES, MAX_PAGE_EMAIL_BYTES, MAX_PAGE_TITLE_BYTES, MAX_RETURN_URL_BYTES, NO_PROVIDER, PAGE_HOURS,
};
use serde::Deserialize;
use sqlx::{PgConnection, PgPool};
use tokio::sync::watch;
use tokio::time::MissedTickBehavior;

use crate::border::{ChargeState, HeldCharge, Mode, PayPageRequest, PayPageState, ProviderAccount, ProviderError};
use crate::charges::{is_currency, is_name, other_payment, read, tell_paid, words};
use crate::registry::{internal, Armed, Registry};
use crate::settings::{load_setting, return_origins};

const TICK: Duration = Duration::from_secs(5);

const DUE_BATCH: i64 = 20;

/// How long a claimed page is left to the one who claimed it.
const LEASE: Duration = Duration::from_secs(120);

/// Under [`LEASE`], so nobody works on after it.
const ASK_LIMIT: Duration = Duration::from_secs(60);

/// So long after its time an unended page goes to the operator.
const TOO_LONG_HOURS: i32 = 72;

const BEGIN_SQL: &str = "\
SELECT payments.begin_page($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, make_interval(hours => $14))::text";

const OPENED_SQL: &str = "SELECT payments.page_opened($1, $2, $3)::text";

const NOT_OPENED_SQL: &str = "SELECT payments.page_not_opened($1, $2, $3)::text";

const READ_SQL: &str = "SELECT payments.page_json(p)::text FROM payments.pages p WHERE caller = $1 AND key = $2";

const CLOSE_SQL: &str = "\
SELECT payments.page_json(p)::text \
  FROM payments.close_pages(ARRAY(SELECT id FROM payments.pages WHERE caller = $1 AND key = $2)) p";

const DUE_SQL: &str = "SELECT payments.due_pages($1, $2, make_interval(secs => $3))::text";

const WAITS_SQL: &str = "SELECT payments.page_waits_on($1, $2, $3, $4, make_interval(hours => $5))";

const ENDED_SQL: &str = "SELECT payments.page_ended($1)::text";

const PAID_SQL: &str = "SELECT payments.page_paid($1, $2)::text";

const SETTLE_SQL: &str = "SELECT payments.settle_page($1, $2)";

const FORGET_SQL: &str = "SELECT payments.forget_pages($1)";

/// A row of `payments.pages`, by `payments.page_json`.
#[derive(Deserialize)]
struct Row {
    id: String,
    caller: String,
    key: String,
    amount: i64,
    currency: String,
    title: String,
    email: Option<String>,
    language: String,
    return_url: Option<String>,
    provider: String,
    account: String,
    mode: Mode,
    state: String,
    page_ref: Option<String>,
    url: Option<String>,
    expires_secs: i64,
    close_asked_at: Option<String>,
    tries: i32,
}

impl Row {
    fn is_open(&self) -> bool {
        matches!(self.state.as_str(), "opening" | "open")
    }

    fn account(&self) -> ProviderAccount {
        ProviderAccount {
            id: self.account.clone(),
            mode: self.mode,
        }
    }

    /// Whether the payment is what the page asked for.
    fn is_paid_by(&self, held: &HeldCharge) -> bool {
        held.state == ChargeState::Succeeded
            && held.charge_id.as_deref() == Some(self.id.as_str())
            && (held.amount, &held.currency) == (self.amount, &self.currency)
    }

    fn shown(self) -> Page {
        let closing = self.is_open() && self.close_asked_at.is_some();
        Page {
            state: match self.state.as_str() {
                "opening" | "open" => PageState::Open,
                "paid" => PageState::Paid,
                "closed" | "settled" => PageState::Closed,
                "expired" => PageState::Expired,
                "not_opened" => PageState::NotOpened,
                _ => PageState::Other,
            },
            url: self.url.filter(|_| self.state == "open" && !closing),
            closing,
            id: self.id,
            amount: self.amount,
            currency: self.currency,
            provider: self.provider,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum NotBegun {
    OtherContents,
    AccountDeleted,
    SecretsChanged,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Begun {
    Page(Box<Row>),
    Refused(NotBegun),
    /// Nothing is under the key, and nothing was to be made.
    #[expect(dead_code, reason = "it says no more than its name")]
    None(bool),
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PaidNow {
    Charge(serde_json::Value),
    KeyTaken,
}

pub(crate) struct Paging {
    registry: Arc<Registry>,
    bus: Arc<Bus>,
}

fn is_line(text: &str, max: usize) -> bool {
    (1..=max).contains(&text.len()) && !text.trim().is_empty() && !text.chars().any(char::is_control)
}

fn check(new: &NewPage) -> Result<(), Error> {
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
    if !is_currency(&new.currency) {
        return refused("currency is three capital letters".into());
    }
    if !is_line(&new.title, MAX_PAGE_TITLE_BYTES) {
        return refused(format!("title is one line of 1 to {MAX_PAGE_TITLE_BYTES} bytes"));
    }
    if !is_line(&new.email, MAX_PAGE_EMAIL_BYTES) || !new.email.contains('@') || new.email.contains(char::is_whitespace)
    {
        return refused(format!("email is an address of at most {MAX_PAGE_EMAIL_BYTES} bytes"));
    }
    if !matches!(new.language.as_str(), "pl" | "en") {
        return refused("language is pl or en".into());
    }
    if new.return_url.len() > MAX_RETURN_URL_BYTES {
        return refused(format!("return_url is longer than {MAX_RETURN_URL_BYTES} bytes"));
    }
    Ok(())
}

fn not_now() -> Error {
    Error::unavailable("payments: the payment provider did not answer as expected; ask again with the same key")
}

impl Paging {
    pub(crate) fn new(registry: Arc<Registry>, bus: Arc<Bus>) -> Paging {
        Paging { registry, bus }
    }

    /// Writes the page down at `armed`; without one it only looks for the key.
    async fn begin(&self, new: &NewPage, armed: Option<&Armed>) -> Result<Begun, Error> {
        let begun: String = sqlx::query_scalar(BEGIN_SQL)
            .bind(&new.caller)
            .bind(&new.key)
            .bind(&new.user_id)
            .bind(new.amount)
            .bind(&new.currency)
            .bind(&new.title)
            .bind(&new.email)
            .bind(&new.language)
            .bind(&new.return_url)
            .bind(armed.map(|a| a.name))
            .bind(armed.map(|a| &a.account.id))
            .bind(armed.map(|a| a.account.mode.word()))
            .bind(armed.map(|a| a.version))
            .bind(PAGE_HOURS)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)?;
        read(&begun)
    }

    /// The row a statement gives for a page, by its id and more; `None` when it changed nothing.
    async fn row(&self, query: Scalar<'_>) -> Result<Option<Row>, Error> {
        let row: Option<Option<String>> = query.fetch_optional(&self.registry.pool).await.map_err(internal)?;
        row.flatten().as_deref().map(read).transpose()
    }

    async fn by_key(&self, caller: &str, key: &str) -> Result<Option<Row>, Error> {
        self.row(sqlx::query_scalar(READ_SQL).bind(caller).bind(key)).await
    }

    /// Sends the request for a page that is written down, the same in every repeat, and keeps the answer.
    async fn open(&self, page: Row) -> Result<Page, Error> {
        let armed = self.registry.of(&page.provider, &page.account()).await?;
        let request = PayPageRequest {
            page_id: page.id.clone(),
            amount: page.amount,
            currency: page.currency.clone(),
            title: page.title.clone(),
            email: page.email.clone().unwrap_or_default(),
            language: page.language.clone(),
            return_url: page.return_url.clone().unwrap_or_default(),
            expires_at: page.expires_secs,
        };
        let (ended, why) = match armed.provider.open_page(&request).await {
            Ok(opened) => {
                let opened = sqlx::query_scalar(OPENED_SQL)
                    .bind(&page.id)
                    .bind(opened.page_ref)
                    .bind(opened.url);
                return self.row(opened).await?.map(Row::shown).ok_or_else(not_now);
            }
            // An earlier request without an answer may have opened one, whose address nobody has: it cannot be paid.
            Err(e @ (ProviderError::Refused(_) | ProviderError::Stuck(_))) => (true, words(e)),
            Err(e @ (ProviderError::NotSent(_) | ProviderError::Unclear(_))) => (false, words(e)),
        };
        tracing::warn!(provider = armed.name, page = %page.id, error = %why, "payments: no payment page was opened");
        let kept = sqlx::query_scalar(NOT_OPENED_SQL).bind(&page.id).bind(ended).bind(why);
        let kept = self.row(kept).await?;
        if ended {
            // None: another request for the page was answered meanwhile.
            let now = match kept {
                Some(row) => Some(row),
                None => self.by_key(&page.caller, &page.key).await?,
            };
            return now.map(Row::shown).ok_or_else(not_now);
        }
        Err(not_now())
    }

    /// Asks the provider how the page stands, to close it when that is wanted, and keeps an end. Why it waits on when it has
    /// not ended.
    async fn ask(&self, page: &Row) -> Result<Option<String>, Error> {
        let Some(page_ref) = &page.page_ref else {
            return Ok(None);
        };
        let armed = self.registry.of(&page.provider, &page.account()).await?;
        let answer = match page.close_asked_at {
            Some(_) => armed.provider.close_page(page_ref).await,
            None => armed.provider.page_state(page_ref).await,
        };
        match answer {
            Ok(PayPageState::Open) if page.close_asked_at.is_some() => {
                Ok(Some("a payment on it is not decided, so it is not closed".into()))
            }
            Ok(PayPageState::Open) => Ok(Some("it is not paid yet".into())),
            Ok(PayPageState::Ended) => {
                self.row(sqlx::query_scalar(ENDED_SQL).bind(&page.id)).await?;
                Ok(None)
            }
            Ok(PayPageState::Paid(held)) if page.is_paid_by(&held) => self.paid(page, &held).await,
            Ok(PayPageState::Paid(held)) => self.needs_operator(page, "other_payment", other_payment(&held)).await,
            Err(e) => Ok(Some(words(e))),
        }
    }

    /// Makes the charge of a paid page and tells it, once.
    async fn paid(&self, page: &Row, held: &HeldCharge) -> Result<Option<String>, Error> {
        let mut tx = self.registry.pool.begin().await.map_err(internal)?;
        let paid: Option<String> = sqlx::query_scalar(PAID_SQL)
            .bind(&page.id)
            .bind(&held.payment_ref)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
        match paid.as_deref().map(read).transpose()? {
            None => Ok(None),
            Some(PaidNow::Charge(charge)) => {
                tell_paid(&self.bus, &mut tx, charge).await?;
                tx.commit().await.map_err(internal)?;
                if !page.is_open() || page.close_asked_at.is_some() {
                    tracing::warn!(page = %page.id, caller = %page.caller, key = %page.key, "payments: a page was paid after it was closed or ran out");
                }
                Ok(None)
            }
            Some(PaidNow::KeyTaken) => {
                drop(tx);
                let why = format!("it was paid with {}, and a charge has its key", held.payment_ref);
                self.needs_operator(page, "key_taken", why).await
            }
        }
    }

    async fn needs_operator(&self, page: &Row, attention: &str, why: String) -> Result<Option<String>, Error> {
        self.waits(page, Some(attention), &why).await?;
        Ok(Some(why))
    }

    async fn waits(&self, page: &Row, attention: Option<&str>, why: &str) -> Result<(), Error> {
        let attention: Option<Option<String>> = sqlx::query_scalar(WAITS_SQL)
            .bind(&page.id)
            .bind(page.tries)
            .bind(attention)
            .bind(why)
            .bind(TOO_LONG_HOURS)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        if let Some(attention) = attention.flatten() {
            let Row { id, caller, key, .. } = page;
            tracing::error!(page = %id, caller, key, attention, why, "payments: a payment page needs the operator");
        }
        Ok(())
    }

    /// Asks about a page that is open and gives it as it stands then; as it was kept when nobody answers.
    async fn now(&self, page: Row) -> Result<Page, Error> {
        if page.state != "open" {
            return Ok(page.shown());
        }
        match self.ask(&page).await {
            Ok(None) => {}
            Ok(Some(_)) => return Ok(page.shown()),
            Err(e) => {
                tracing::warn!(page = %page.id, error = %e.msg, "payments: a payment page is shown as it was kept");
                return Ok(page.shown());
            }
        }
        let now = self.by_key(&page.caller, &page.key).await?;
        Ok(now.unwrap_or(page).shown())
    }

    /// Asks about the pages that are due; how many.
    pub(crate) async fn ask_due(&self) -> Result<usize, Error> {
        let providers: Vec<&str> = self.registry.kinds.iter().map(|k| k.name()).collect();
        let due: Vec<String> = sqlx::query_scalar(DUE_SQL)
            .bind(providers)
            .bind(DUE_BATCH)
            .bind(LEASE.as_secs_f64())
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        let asked = due.iter().map(|page| async {
            let page: Row = read(page)?;
            let asked = tokio::time::timeout(ASK_LIMIT, self.ask(&page)).await;
            let why = match asked.unwrap_or_else(|_| Err(Error::internal("it was not answered in time"))) {
                Ok(None) => return Ok(()),
                Ok(Some(why)) => why,
                Err(e) => e.msg,
            };
            self.waits(&page, None, &why).await
        });
        for asked in futures::future::join_all(asked).await {
            asked?;
        }
        Ok(due.len())
    }
}

type Scalar<'q> = sqlx::query::QueryScalar<'q, sqlx::Postgres, Option<String>, sqlx::postgres::PgArguments>;

/// Ends a page whose money made no charge, for an operator who gave that money back at the provider; `false` when the page
/// is none of those any more.
pub(crate) async fn settle(pool: &PgPool, id: &str, by: &str) -> Result<bool, Error> {
    sqlx::query_scalar(SETTLE_SQL)
        .bind(id)
        .bind(by)
        .fetch_one(pool)
        .await
        .map_err(internal)
}

/// The account was deleted: its pages are closed, by the job where the provider has to be asked.
pub(crate) async fn forget_person(conn: &mut PgConnection, user: &str) -> Result<(), bus::Error> {
    sqlx::query(FORGET_SQL)
        .bind(user)
        .execute(conn)
        .await
        .map_err(bus::Error::transport)?;
    Ok(())
}

/// The job that asks the provider about every page that has not ended.
pub(crate) async fn run(paging: Arc<Paging>, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        if let Err(e) = paging.ask_due().await {
            tracing::warn!(error = %e.msg, "payments: a pass over the payment pages failed");
        }
    }
}

#[async_trait]
impl Pages for Paging {
    async fn open_page(&self, page: NewPage) -> Result<PageAnswer, Error> {
        check(&page)?;
        let origins = load_setting(&self.registry.pool, &self.registry.origins_setting);
        let origins = origins.await.map_err(internal)?;
        return_origins(origins.as_ref().map(|s| &s.value))
            .check(&page.return_url, MAX_RETURN_URL_BYTES)
            .map_err(Error::invalid)?;
        // Twice: the operator may change the secrets between the reading and the writing.
        for _ in 0..2 {
            let current = self.registry.current().await?;
            let offering = current.as_ref().filter(|armed| armed.provider.offers_pages());
            return match self.begin(&page, offering).await? {
                Begun::Page(row) if row.state == "opening" => self.open(*row).await.map(PageAnswer::Page),
                Begun::Page(row) => Ok(PageAnswer::Page(row.shown())),
                Begun::Refused(NotBegun::SecretsChanged) => continue,
                Begun::Refused(NotBegun::OtherContents) => Ok(PageAnswer::OtherContents),
                Begun::Refused(NotBegun::AccountDeleted) => Ok(PageAnswer::AccountDeleted),
                Begun::None(_) if current.is_some() => Ok(PageAnswer::NotOffered),
                Begun::None(_) => Err(Error::new(
                    Status::Unavailable,
                    format!("{NO_PROVIDER}: nothing can be paid here now"),
                )),
            };
        }
        Err(Error::unavailable("payments: the provider is being set up; ask again"))
    }

    async fn page_by_key(&self, caller: String, key: String) -> Result<Option<Page>, Error> {
        match self.by_key(&caller, &key).await? {
            Some(page) => self.now(page).await.map(Some),
            None => Ok(None),
        }
    }

    async fn close_page(&self, caller: String, key: String) -> Result<ClosePageAnswer, Error> {
        let Some(page) = self.row(sqlx::query_scalar(CLOSE_SQL).bind(caller).bind(key)).await? else {
            return Ok(ClosePageAnswer::NoSuchPage);
        };
        let page = self.now(page).await?;
        Ok(match page.state {
            PageState::Open | PageState::Other => ClosePageAnswer::Asked(page),
            _ => ClosePageAnswer::Ended(page),
        })
    }
}

#[cfg(test)]
#[path = "pages_tests.rs"]
pub(crate) mod tests;
