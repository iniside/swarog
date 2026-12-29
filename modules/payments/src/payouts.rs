//! Reads what a provider has paid out, line by line, for whoever has to find the payments behind a transfer.
//!
//! A webhook or the daily sweep makes a row ([`told`]); the job ([`run`]) reads its lines page by page, each page in a
//! transaction with the place to go on. A start from the beginning is a new reading, and only the lines of the reading
//! that has just ended make a payout close. Every change of a state or a reason is told as `payments.payout_changed` in
//! its transaction ([`tell`]). The tables and the rules of their writers are in `payouts_schema`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use bus::{AnyTx, Bus};
use opsapi::Error;
use paymentsevents::{PayoutChanged, PAYOUT_CHANGED};
use sqlx::{PgConnection, PgPool};
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};

use crate::border::{
    HeldPayout, Mode, NoPayouts, PayoutPage, PayoutState, PayoutTrouble, ProviderAccount, ProviderError,
};
use crate::registry::{internal, Armed, Registry};

const TICK: Duration = Duration::from_secs(30);

/// Pages read in one pass.
const BATCH: usize = 64;

/// Of one reading. One that has not ended by then goes round in a circle.
const MAX_PAGES: i32 = 1000;

const SWEEP_EVERY: Duration = Duration::from_secs(24 * 3600);

/// After a list that gave no answer.
const SWEEP_AGAIN: Duration = Duration::from_secs(600);

const SWEEP_DAYS: i32 = 30;

/// Of a list in one pass, so that a long one does not hold the job. The next pass goes on.
const LIST_BATCH: usize = 50;

/// Of one list; one that has not ended by then goes round in a circle.
const MAX_LIST_PAGES: usize = 1000;

/// How long a claimed payout is left to the one who claimed it.
const LEASE: Duration = Duration::from_secs(60);

/// Under [`LEASE`], for one question to a provider.
const ASK_LIMIT: Duration = Duration::from_secs(30);

const READY_SQL: &str = "\
INSERT INTO payments.payouts AS p (provider, account, mode, payout_ref, currency, net, arrives_on, state) \
VALUES ($1, $2, $3, $4, $5, $6, (to_timestamp($7::bigint) AT TIME ZONE 'UTC')::date, 'reading') \
ON CONFLICT ON CONSTRAINT payouts_ref_key DO NOTHING \
RETURNING p.id, p.provider, p.state, true AS news";

/// One that is not known yet is kept too: its earlier signal may still come, and must not have it read.
const FAILED_SQL: &str = "\
INSERT INTO payments.payouts AS p (provider, account, mode, payout_ref, currency, net, arrives_on, state, failed_at) \
VALUES ($1, $2, $3, $4, $5, $6, (to_timestamp($7::bigint) AT TIME ZONE 'UTC')::date, 'failed', now()) \
ON CONFLICT ON CONSTRAINT payouts_ref_key DO UPDATE \
   SET state = 'failed', failed_at = now(), reason = NULL, detail = NULL WHERE p.state <> 'failed' \
RETURNING p.id, p.provider, p.state, true AS news";

/// The due payouts of the providers `$1` that are of none of the armed accounts `$2`, `$3`, `$4`. They stay due, so
/// they are read as soon as a key of theirs is back.
const NO_KEY_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM payments.payouts \
   WHERE state = 'reading' AND next_attempt_at <= now() AND provider = ANY ($1) AND reason IS DISTINCT FROM 'no_key' \
     AND (provider, account, mode) NOT IN (SELECT * FROM unnest($2::text[], $3::text[], $4::text[])) \
   FOR UPDATE SKIP LOCKED \
) \
UPDATE payments.payouts p SET reason = 'no_key', detail = NULL FROM due WHERE p.id = due.id \
RETURNING p.id, p.provider, p.state, true AS news";

const CLAIM_SQL: &str = "\
WITH due AS ( \
  SELECT id FROM payments.payouts \
   WHERE state = 'reading' AND next_attempt_at <= now() \
     AND (provider, account, mode) IN (SELECT * FROM unnest($1::text[], $2::text[], $3::text[])) \
   ORDER BY next_attempt_at LIMIT 1 FOR UPDATE SKIP LOCKED \
) \
UPDATE payments.payouts p SET claims = p.claims + 1, next_attempt_at = now() + make_interval(secs => $4) \
  FROM due WHERE p.id = due.id \
RETURNING p.id, p.provider, p.account, p.mode, p.payout_ref, p.place, p.claims";

const HOLD_SQL: &str = "\
SELECT reading, pages, reason FROM payments.payouts WHERE id = $1 AND claims = $2 AND state = 'reading' FOR UPDATE";

const SEEN_SQL: &str = "\
SELECT count(*) FROM payments.payout_lines WHERE payout_id = $1 AND reading = $2 AND line_ref = ANY ($3)";

/// The lines `$2` of the payout `$1`. A charge is told by its payment, and by our mark only while its payment is not
/// known: a second payment under the mark is not the charge's. A paid page whose charge is not made yet has the id its charge will have.
const LINES_SQL: &str = "\
INSERT INTO payments.payout_lines AS o \
  (payout_id, line_ref, reading, kind, provider_kind, amount, fee, net, own_amount, own_currency, payment_ref, refund_ref, \
   charge_id, charge_caller, charge_key, made_at) \
SELECT p.id, l.line_ref, p.reading, l.kind, l.provider_kind, l.amount, l.fee, l.net, l.own_amount, l.own_currency, \
       l.payment_ref, l.refund_ref, c.id, c.caller, c.key, to_timestamp(l.made_at) \
  FROM payments.payouts p \
 CROSS JOIN jsonb_to_recordset($2::jsonb) AS l ( \
         line_ref text, kind text, provider_kind text, amount bigint, fee bigint, net bigint, own_amount bigint, \
         own_currency text, payment_ref text, refund_ref text, charge_id text, made_at bigint) \
  LEFT JOIN LATERAL ( \
       SELECT c.id, c.caller, c.key, c.payment_ref FROM payments.charges c \
        WHERE (c.provider, c.account, c.mode) = (p.provider, p.account, p.mode) \
          AND (c.payment_ref = l.payment_ref OR (c.id = l.charge_id AND c.payment_ref IS NULL)) \
        UNION ALL \
       SELECT g.id, g.caller, g.key, NULL FROM payments.pages g \
        WHERE (g.provider, g.account, g.mode) = (p.provider, p.account, p.mode) AND g.id = l.charge_id \
          AND g.state <> 'paid' \
        ORDER BY payment_ref NULLS LAST LIMIT 1) c ON true \
 WHERE p.id = $1 \
ON CONFLICT ON CONSTRAINT payout_lines_pkey DO UPDATE \
   SET reading = excluded.reading, kind = excluded.kind, provider_kind = excluded.provider_kind, amount = excluded.amount, \
       fee = excluded.fee, net = excluded.net, own_amount = excluded.own_amount, \
       own_currency = excluded.own_currency, payment_ref = excluded.payment_ref, refund_ref = excluded.refund_ref, \
       charge_id = excluded.charge_id, charge_caller = excluded.charge_caller, charge_key = excluded.charge_key, \
       made_at = excluded.made_at";

/// What ended an earlier reading stays the reason until a reading ends otherwise.
macro_rules! lasting {
    () => {
        "p.reason IN ('not_adding_up', 'no_end')"
    };
}

/// `$3` is the reason it had, as in [`NOT_ADDING_UP_SQL`].
const GO_ON_SQL: &str = concat!(
    "\
UPDATE payments.payouts p \
   SET place = $2, pages = p.pages + 1, failures = 0, next_attempt_at = now(), \
       reason = CASE WHEN ",
    lasting!(),
    " THEN p.reason END, detail = CASE WHEN ",
    lasting!(),
    " THEN p.detail END \
 WHERE p.id = $1 \
RETURNING p.id, p.provider, p.state, p.reason IS DISTINCT FROM $3 AS news"
);

/// The pause that doubles with `$n`, a number that is 1 the first time.
macro_rules! pause {
    ($n:literal) => {
        concat!(
            "now() + least(interval '1 minute' * power(2, least(",
            $n,
            ", 11) - 1), interval '6 hours')"
        )
    };
}

/// Only the lines of the reading that ends with this count.
const CLOSE_SQL: &str = "\
UPDATE payments.payouts p \
   SET state = 'closed', closed_at = now(), place = NULL, failures = 0, reason = NULL, detail = NULL \
 WHERE p.id = $1 \
   AND p.net = (SELECT coalesce(sum(l.net), 0) FROM payments.payout_lines l \
                 WHERE l.payout_id = p.id AND l.reading = p.reading) \
RETURNING p.id, p.provider, p.state, true AS news";

const FORGET_SQL: &str = "DELETE FROM payments.payout_lines WHERE payout_id = $1 AND reading <> $2";

/// Read again from the beginning after a pause, which grows with the readings.
const NOT_ADDING_UP_SQL: &str = concat!(
    "\
UPDATE payments.payouts p \
   SET reading = p.reading + 1, place = NULL, pages = 0, failures = 0, reason = 'not_adding_up', \
       detail = format('%s lines add up to %s, the payout is %s, in minor units', t.lines, t.net, p.net), \
       next_attempt_at = ",
    pause!("p.reading"),
    " \
  FROM (SELECT count(*) AS lines, coalesce(sum(net), 0) AS net FROM payments.payout_lines \
         WHERE payout_id = $1 AND reading = $2) t \
 WHERE p.id = $1 \
RETURNING p.id, p.provider, p.state, p.reason IS DISTINCT FROM $3 AS news"
);

/// The payout `$1` while it is still held by the claim `$2`, with the reason it had.
macro_rules! held {
    () => {
        " \
  FROM (SELECT id, reason FROM payments.payouts \
         WHERE id = $1 AND claims = $2 AND state = 'reading' FOR UPDATE) held \
 WHERE p.id = held.id \
RETURNING p.id, p.provider, p.state, p.reason IS DISTINCT FROM held.reason AS news"
    };
}

/// Asked again at the same place, after a pause that grows with the failures in a row.
const NO_ANSWER_SQL: &str = concat!(
    "\
UPDATE payments.payouts p \
   SET failures = p.failures + 1, reason = CASE WHEN ",
    lasting!(),
    " THEN p.reason ELSE 'no_answer' END, detail = CASE WHEN ",
    lasting!(),
    " THEN p.detail ELSE $3 END, next_attempt_at = ",
    pause!("p.failures + 1"),
    held!()
);

/// Read again from the beginning, for the reason `$4`.
const START_AGAIN_SQL: &str = concat!(
    "\
UPDATE payments.payouts p \
   SET reading = p.reading + 1, place = NULL, pages = 0, failures = 0, reason = $4, detail = $3, next_attempt_at = ",
    pause!("p.reading"),
    held!()
);

const LOOKED_SQL: &str = "\
INSERT INTO payments.payout_looks AS k (provider, account, mode, ended_at) VALUES ($1, $2, $3, now()) \
ON CONFLICT ON CONSTRAINT payout_looks_pkey DO UPDATE SET ended_at = now(), failed_at = NULL, trouble = NULL";

const LOOK_FAILED_SQL: &str = "\
INSERT INTO payments.payout_looks AS k (provider, account, mode, failed_at, trouble) VALUES ($1, $2, $3, now(), $4) \
ON CONFLICT ON CONSTRAINT payout_looks_pkey DO UPDATE SET failed_at = now(), trouble = excluded.trouble";

const LINES_FAILED_SQL: &str = "\
INSERT INTO payments.payout_looks AS k (provider, account, mode, lines_failed_at, lines_trouble) \
VALUES ($1, $2, $3, now(), $4) \
ON CONFLICT ON CONSTRAINT payout_looks_pkey DO UPDATE SET lines_failed_at = now(), lines_trouble = excluded.lines_trouble";

/// How a payout stands after a statement.
#[derive(sqlx::FromRow)]
struct Stands {
    id: String,
    provider: String,
    state: String,
    /// Whether the statement changed its state or its reason.
    news: bool,
}

/// Tells of the payout when there is news of it, in the transaction of the change.
async fn tell(conn: &mut PgConnection, bus: &Bus, stands: Stands) -> Result<(), Error> {
    if !stands.news {
        return Ok(());
    }
    let changed = PayoutChanged {
        payout_id: stands.id,
        provider: stands.provider,
        state: serde_json::from_value(stands.state.into()).map_err(internal)?,
    };
    bus.emit_tx(AnyTx::new(conn), &PAYOUT_CHANGED, &changed)
        .await
        .map_err(internal)
}

/// Keeps what the provider told of a payout and tells of the change; whether there was one. `conn` is in a transaction. One made by hand is left out, as its lines
/// can never be read, and one whose lines are not final yet is told of again.
pub(crate) async fn told(
    conn: &mut PgConnection,
    bus: &Bus,
    provider: &str,
    account: &ProviderAccount,
    held: &HeldPayout,
) -> Result<bool, Error> {
    let statement = match held.state {
        _ if held.by_hand => return Ok(false),
        PayoutState::NotReady => return Ok(false),
        PayoutState::Ready => READY_SQL,
        PayoutState::Failed => FAILED_SQL,
    };
    let written: Option<Stands> = sqlx::query_as(statement)
        .bind(provider)
        .bind(&account.id)
        .bind(account.mode.word())
        .bind(&held.payout_ref)
        .bind(&held.currency)
        .bind(held.net)
        .bind(held.arrives_at)
        .fetch_optional(&mut *conn)
        .await
        .map_err(internal)?;
    let Some(stands) = written else { return Ok(false) };
    tell(conn, bus, stands).await?;
    Ok(true)
}

#[derive(sqlx::FromRow)]
struct Claimed {
    id: String,
    provider: String,
    account: String,
    mode: String,
    payout_ref: String,
    place: Option<String>,
    claims: i32,
}

/// Why a page was not taken, in words for the operator.
enum NoPage {
    /// The same place can be asked for again.
    NoAnswer(PayoutTrouble, String),
    /// The provider does not take the place.
    Refused(String),
    /// The pages go on without an end.
    NoEnd(String),
}

impl NoPage {
    fn why(&self) -> &str {
        match self {
            NoPage::NoAnswer(_, why) | NoPage::Refused(why) | NoPage::NoEnd(why) => why,
        }
    }

    fn trouble(&self) -> PayoutTrouble {
        match self {
            NoPage::NoAnswer(trouble, _) => *trouble,
            NoPage::Refused(_) | NoPage::NoEnd(_) => PayoutTrouble::Other,
        }
    }
}

impl From<NoPayouts> for NoPage {
    fn from(NoPayouts { trouble, error }: NoPayouts) -> NoPage {
        match error {
            ProviderError::Refused(_) => NoPage::Refused(format!("{error:?}")),
            _ => NoPage::NoAnswer(trouble, format!("{error:?}")),
        }
    }
}

impl From<Error> for NoPage {
    fn from(e: Error) -> NoPage {
        NoPage::NoAnswer(PayoutTrouble::Other, e.msg)
    }
}

/// How far the look through the payouts of one provider is.
pub(crate) struct Look {
    account: ProviderAccount,
    due: Instant,
    /// Of a list that has not come to its end.
    place: Option<ListPlace>,
}

struct ListPlace {
    since: i64,
    after: Option<String>,
    pages: usize,
}

/// The looks by the name of the provider.
pub(crate) type Looks = HashMap<&'static str, Look>;

async fn in_time<T>(asked: impl std::future::Future<Output = Result<T, NoPayouts>>) -> Result<T, NoPayouts> {
    tokio::time::timeout(ASK_LIMIT, asked)
        .await
        .unwrap_or_else(|_| Err(ProviderError::Unclear("no answer in time".to_owned()).into()))
}

pub(crate) struct Payouts {
    pub(crate) registry: Arc<Registry>,
    pub(crate) bus: Arc<Bus>,
}

impl Payouts {
    fn pool(&self) -> &PgPool {
        &self.registry.pool
    }

    /// Reads the pages that are due, `max` at most; how many were asked for.
    pub(crate) async fn read_due(&self, max: usize) -> Result<usize, Error> {
        for asked in 0..max {
            // Anew for every page, as a changed key counts at once.
            let armed = self.registry.all_armed().await?;
            let Some(claimed) = self.claim(&armed).await? else {
                return Ok(asked);
            };
            if let Err(no_page) = self.read_page(&armed, &claimed).await {
                let (provider, payout, why) = (&claimed.provider, &claimed.id, no_page.why());
                tracing::warn!(provider, payout, error = %why, "payments: a page of a payout was not read; trying again");
                let failed = match &no_page {
                    NoPage::NoAnswer(..) => sqlx::query_as(NO_ANSWER_SQL),
                    NoPage::Refused(_) | NoPage::NoEnd(_) => sqlx::query_as(START_AGAIN_SQL),
                };
                let failed = failed.bind(&claimed.id).bind(claimed.claims).bind(why);
                let failed = match &no_page {
                    NoPage::NoAnswer(..) => failed,
                    NoPage::Refused(_) => failed.bind("no_answer"),
                    NoPage::NoEnd(_) => failed.bind("no_end"),
                };
                let mut tx = self.pool().begin().await.map_err(internal)?;
                let stands: Option<Stands> = failed.fetch_optional(&mut *tx).await.map_err(internal)?;
                if let Some(stands) = stands {
                    tell(&mut tx, &self.bus, stands).await?;
                    if !matches!(no_page, NoPage::NoEnd(_)) {
                        sqlx::query(LINES_FAILED_SQL)
                            .bind(&claimed.provider)
                            .bind(&claimed.account)
                            .bind(&claimed.mode)
                            .bind(no_page.trouble().word())
                            .execute(&mut *tx)
                            .await
                            .map_err(internal)?;
                    }
                }
                tx.commit().await.map_err(internal)?;
            }
        }
        Ok(max)
    }

    async fn claim(&self, armed: &[Armed]) -> Result<Option<Claimed>, Error> {
        let known: Vec<&str> = self.registry.kinds.iter().map(|k| k.name()).collect();
        let providers: Vec<&str> = armed.iter().map(|a| a.name).collect();
        let accounts: Vec<&str> = armed.iter().map(|a| a.account.id.as_str()).collect();
        let modes: Vec<&str> = armed.iter().map(|a| a.account.mode.word()).collect();
        let mut tx = self.pool().begin().await.map_err(internal)?;
        let no_key: Vec<Stands> = sqlx::query_as(NO_KEY_SQL)
            .bind(known)
            .bind(&providers)
            .bind(&accounts)
            .bind(&modes)
            .fetch_all(&mut *tx)
            .await
            .map_err(internal)?;
        for stands in no_key {
            tell(&mut tx, &self.bus, stands).await?;
        }
        let claimed = sqlx::query_as(CLAIM_SQL)
            .bind(&providers)
            .bind(&accounts)
            .bind(&modes)
            .bind(LEASE.as_secs_f64())
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
        Ok(claimed)
    }

    async fn read_page(&self, armed: &[Armed], claimed: &Claimed) -> Result<(), NoPage> {
        let account = Mode::of(&claimed.mode).map(|mode| ProviderAccount {
            id: claimed.account.clone(),
            mode,
        });
        let of = |a: &&Armed| a.name == claimed.provider && Some(&a.account) == account.as_ref();
        let armed = armed
            .iter()
            .find(of)
            .ok_or_else(|| NoPage::NoAnswer(PayoutTrouble::Other, "no key of its account".into()))?;
        let place = claimed.place.as_deref();
        let page = in_time(armed.provider.payout_page(&claimed.payout_ref, place)).await?;
        if page.next.is_some() && page.next == claimed.place {
            return Err(NoPage::NoEnd("a page names itself as the next".to_owned()));
        }
        self.keep_page(claimed, page).await
    }

    /// Writes the lines with the place to go on, or with the end when the page was the last. Nothing when somebody
    /// else has claimed the payout since, or it has failed.
    async fn keep_page(&self, claimed: &Claimed, page: PayoutPage) -> Result<(), NoPage> {
        let PayoutPage { mut lines, next } = page;
        // A line that is twice on a page counts as it stands last; one statement can write a row only once.
        let mut refs = HashSet::new();
        lines.reverse();
        lines.retain(|line| refs.insert(line.line_ref.clone()));
        lines.reverse();
        let refs: Vec<String> = refs.into_iter().collect();
        let lines = serde_json::to_string(&lines).map_err(internal)?;

        let mut tx = self.pool().begin().await.map_err(internal)?;
        let held: Option<(i32, i32, Option<String>)> = sqlx::query_as(HOLD_SQL)
            .bind(&claimed.id)
            .bind(claimed.claims)
            .fetch_optional(&mut *tx)
            .await
            .map_err(internal)?;
        let Some((reading, pages, reason)) = held else {
            return Ok(());
        };
        if next.is_some() {
            let seen: i64 = sqlx::query_scalar(SEEN_SQL)
                .bind(&claimed.id)
                .bind(reading)
                .bind(&refs)
                .fetch_one(&mut *tx)
                .await
                .map_err(internal)?;
            // An empty page is none of these: the provider part may have left out all that was on it.
            if !refs.is_empty() && seen == refs.len() as i64 {
                return Err(NoPage::NoEnd("a page that is not the last has no new line".to_owned()));
            }
            if pages + 1 >= MAX_PAGES {
                return Err(NoPage::NoEnd(format!("there is no end after {MAX_PAGES} pages")));
            }
        }
        sqlx::query(LINES_SQL)
            .bind(&claimed.id)
            .bind(lines)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let stands: Stands = if let Some(next) = &next {
            let went_on = sqlx::query_as(GO_ON_SQL).bind(&claimed.id).bind(next).bind(reason);
            went_on.fetch_one(&mut *tx).await.map_err(internal)?
        } else {
            let closed = sqlx::query_as(CLOSE_SQL)
                .bind(&claimed.id)
                .fetch_optional(&mut *tx)
                .await;
            match closed.map_err(internal)? {
                Some(stands) => {
                    let forgotten = sqlx::query(FORGET_SQL).bind(&claimed.id).bind(reading);
                    forgotten.execute(&mut *tx).await.map_err(internal)?;
                    stands
                }
                None => {
                    let open = sqlx::query_as(NOT_ADDING_UP_SQL)
                        .bind(&claimed.id)
                        .bind(reading)
                        .bind(reason);
                    open.fetch_one(&mut *tx).await.map_err(internal)?
                }
            }
        };
        tell(&mut tx, &self.bus, stands).await?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }

    /// Looks through the payouts of the last days for one no webhook told of, once a day, and at once for an account
    /// that is not in `looks`. A long list goes on in the next pass, and one without an answer later at its place.
    pub(crate) async fn sweep(&self, looks: &mut Looks) -> Result<(), Error> {
        let armed = self.registry.all_armed().await?;
        looks.retain(|name, look| armed.iter().any(|a| a.name == *name && a.account == look.account));
        for armed in &armed {
            let look = looks.entry(armed.name).or_insert_with(|| Look {
                account: armed.account.clone(),
                due: Instant::now(),
                place: None,
            });
            if look.due > Instant::now() {
                continue;
            }
            let mut place = match look.place.take() {
                Some(place) => place,
                None => ListPlace {
                    since: self.since().await?,
                    after: None,
                    pages: 0,
                },
            };
            let listed = self.list(armed, &mut place).await;
            if let Err(no_page) = &listed {
                let (provider, why) = (armed.name, no_page.why());
                tracing::warn!(provider, error = %why, "payments: the payouts of a provider were not listed to the end");
            }
            let (keeps, pause) = match &listed {
                Ok(true) => (false, SWEEP_EVERY),
                Ok(false) => (true, Duration::ZERO),
                Err(NoPage::NoAnswer(..)) => (true, SWEEP_AGAIN),
                Err(NoPage::Refused(_)) => (false, SWEEP_AGAIN),
                Err(NoPage::NoEnd(_)) => (false, SWEEP_EVERY),
            };
            look.place = keeps.then_some(place);
            look.due = Instant::now() + pause;
            self.keep_look(armed, &listed).await?;
        }
        Ok(())
    }

    /// Writes down how a look went, for the operator. One that goes on in the next pass has not ended.
    async fn keep_look(&self, armed: &Armed, listed: &Result<bool, NoPage>) -> Result<(), Error> {
        let query = match listed {
            Ok(false) => return Ok(()),
            Ok(true) => sqlx::query(LOOKED_SQL),
            Err(_) => sqlx::query(LOOK_FAILED_SQL),
        };
        let query = query
            .bind(armed.name)
            .bind(&armed.account.id)
            .bind(armed.account.mode.word());
        let query = match listed {
            Err(no_page) => query.bind(no_page.trouble().word()),
            Ok(_) => query,
        };
        query.execute(self.pool()).await.map_err(internal)?;
        Ok(())
    }

    async fn since(&self) -> Result<i64, Error> {
        sqlx::query_scalar("SELECT floor(extract(epoch FROM now() - make_interval(days => $1)))::bigint")
            .bind(SWEEP_DAYS)
            .fetch_one(self.pool())
            .await
            .map_err(internal)
    }

    /// Takes the next pages of the list and moves `place` after each; whether the list is at its end.
    async fn list(&self, armed: &Armed, place: &mut ListPlace) -> Result<bool, NoPage> {
        for _ in 0..LIST_BATCH {
            let list = in_time(armed.provider.list_payouts(place.since, place.after.as_deref())).await?;
            for held in &list.payouts {
                let mut tx = self.pool().begin().await.map_err(internal)?;
                let news = told(&mut tx, &self.bus, armed.name, &armed.account, held).await?;
                tx.commit().await.map_err(internal)?;
                if news {
                    let (provider, payout_ref) = (armed.name, &held.payout_ref);
                    tracing::info!(provider, payout_ref, "payments: the daily look found news of a payout");
                }
            }
            place.pages += 1;
            if list.next.is_none() {
                return Ok(true);
            }
            if list.next == place.after || place.pages >= MAX_LIST_PAGES {
                return Err(NoPage::NoEnd(format!("the list does not end; {} pages", place.pages)));
            }
            place.after = list.next;
        }
        Ok(false)
    }
}

pub(crate) async fn run(payouts: Payouts, mut stop: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut looks = Looks::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => {}
        }
        if let Err(e) = payouts.sweep(&mut looks).await {
            tracing::warn!(error = %e.msg, "payments: a look through the payouts failed");
        }
        if let Err(e) = payouts.read_due(BATCH).await {
            tracing::warn!(error = %e.msg, "payments: a pass over the payouts failed");
        }
    }
}

#[cfg(test)]
#[path = "payouts_tests.rs"]
pub(crate) mod tests;
