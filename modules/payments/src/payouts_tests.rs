//! Payouts over the test database, at a provider that is a list in memory.

use std::collections::VecDeque;
use std::sync::Mutex;

use paymentsapi::{PayoutLook, Payouts as _};
use testdb::test_pool;
use tokio::sync::Notify;

use super::*;
use crate::border::{PayoutLine, PayoutLineKind, PayoutList, WebhookEvent, WebhookFact};
use crate::facts::{keep, Facts, Taking};
use crate::payout_lookup::PayoutLookup;
use crate::registry::tests::{account, kek, set, Acquirer, KEK_A};
use crate::secrets::{save_secrets, Saved};
use crate::test_support::{bus, migrated, unique};

/// What the provider knows of its payouts. A place is the number of the next page.
#[derive(Default)]
pub(crate) struct Book {
    /// The pages of the list.
    listed: Mutex<Vec<Vec<HeldPayout>>>,
    /// What its list was asked: since when, and which page.
    looked: Mutex<Vec<(i64, usize)>>,
    /// The pages of every payout.
    pages: Mutex<Vec<Vec<PayoutLine>>>,
    /// The page the last one names as the next, so that there is no end.
    round: Mutex<Option<usize>>,
    /// Given instead of the next pages, also of the list.
    errors: Mutex<VecDeque<NoPayouts>>,
    /// The places that were asked for.
    asked: Mutex<Vec<usize>>,
    /// Has the next page tell `arrived` and wait for `answer`.
    holds: Mutex<bool>,
    arrived: Notify,
    answer: Notify,
}

fn place(after: Option<&str>) -> usize {
    after.map_or(0, |place| place.parse().unwrap())
}

impl Book {
    fn next(&self, at: usize, pages: usize) -> Option<String> {
        let next = if at + 1 < pages {
            Some(at + 1)
        } else {
            *self.round.lock().unwrap()
        };
        next.map(|next| next.to_string())
    }

    pub(crate) fn list(&self, since: i64, after: Option<&str>) -> Result<PayoutList, NoPayouts> {
        let (listed, at) = (self.listed.lock().unwrap(), place(after));
        self.looked.lock().unwrap().push((since, at));
        if let Some(error) = self.errors.lock().unwrap().pop_front() {
            return Err(error);
        }
        Ok(PayoutList {
            payouts: listed.get(at).cloned().unwrap_or_default(),
            next: self.next(at, listed.len()),
        })
    }

    pub(crate) async fn page(&self, _payout_ref: &str, after: Option<&str>) -> Result<PayoutPage, NoPayouts> {
        let at = place(after);
        self.asked.lock().unwrap().push(at);
        if let Some(error) = self.errors.lock().unwrap().pop_front() {
            return Err(error);
        }
        let page = {
            let pages = self.pages.lock().unwrap();
            PayoutPage {
                lines: pages[at].clone(),
                next: self.next(at, pages.len()),
            }
        };
        let holds = std::mem::take(&mut *self.holds.lock().unwrap());
        if holds {
            self.arrived.notify_one();
            self.answer.notified().await;
        }
        Ok(page)
    }

    fn asked(&self) -> Vec<usize> {
        std::mem::take(&mut *self.asked.lock().unwrap())
    }
}

fn line(line_ref: &str, kind: PayoutLineKind, amount: i64, fee: i64) -> PayoutLine {
    PayoutLine {
        line_ref: line_ref.into(),
        kind,
        provider_kind: "words".into(),
        amount,
        fee,
        net: amount - fee,
        own_amount: Some(amount.abs()),
        own_currency: Some("EUR".into()),
        payment_ref: Some(format!("pay-{line_ref}")),
        refund_ref: None,
        charge_id: None,
        made_at: 1_700_000_000,
    }
}

fn paid(line_ref: &str, amount: i64, fee: i64) -> PayoutLine {
    line(line_ref, PayoutLineKind::Payment, amount, fee)
}

/// Two pages that make 1000 - 30 - 400 - 25 = 545.
fn two_pages() -> Vec<Vec<PayoutLine>> {
    vec![
        vec![paid("l1", 1000, 30), line("l2", PayoutLineKind::Refund, -400, 0)],
        vec![line("l3", PayoutLineKind::Fee, -25, 0)],
    ]
}

fn payout(payout_ref: &str, net: i64, state: PayoutState) -> HeldPayout {
    HeldPayout {
        payout_ref: payout_ref.into(),
        net,
        currency: "PLN".into(),
        arrives_at: 1_700_000_000,
        state,
        by_hand: false,
    }
}

fn ready(net: i64) -> HeldPayout {
    payout("po1", net, PayoutState::Ready)
}

struct World {
    pool: PgPool,
    name: &'static str,
    book: Arc<Book>,
    payouts: Payouts,
}

/// A provider of its own, armed for the account `a`, whose payouts have the lines of `pages`.
async fn world(pool: &PgPool, pages: Vec<Vec<PayoutLine>>) -> World {
    migrated(pool).await;
    let name: &'static str = Box::leak(unique(pool).await.into_boxed_str());
    let book = Arc::new(Book::default());
    *book.pages.lock().unwrap() = pages;
    let payouts = process(pool, name, &book).await;
    let world = World {
        pool: pool.clone(),
        name,
        book,
        payouts,
    };
    assert_eq!(world.save_key("a", None).await, Saved::Done);
    world
}

/// The payouts as one process reads them.
async fn process(pool: &PgPool, name: &'static str, book: &Arc<Book>) -> Payouts {
    let kind = Acquirer {
        name,
        pretended: false,
        book: book.clone(),
    };
    Payouts {
        registry: Arc::new(Registry {
            kinds: vec![Arc::new(kind)],
            ..Registry::built_in(pool.clone(), Some(kek(KEK_A)))
        }),
        bus: bus(pool).await,
    }
}

type Stands = (String, Option<String>, Option<String>, i32, i32);

impl World {
    async fn save_key(&self, id: &str, seen: Option<i64>) -> Saved {
        let r = &self.payouts.registry;
        let set = set(account(id, Mode::Live), &["key", "hook"]);
        let kek = r.kek.as_ref().unwrap();
        save_secrets(&self.pool, kek, self.name, &set, seen, "ann", r.open_elsewhere)
            .await
            .unwrap()
    }

    async fn tell(&self, held: &HeldPayout) -> bool {
        let mut tx = self.pool.begin().await.unwrap();
        let news = told(&mut tx, &self.payouts.bus, self.name, &account("a", Mode::Live), held)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        news
    }

    /// The states the events told of, in their order.
    async fn events(&self) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT payload->>'state' FROM asyncevents.events \
              WHERE topic = 'payments.payout_changed' AND payload->>'provider' = $1 ORDER BY producer_xid, tie_breaker",
        )
        .bind(self.name)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    async fn read(&self) -> usize {
        self.payouts.read_due(10).await.unwrap()
    }

    /// The pause, or the lease, is over.
    async fn later(&self) {
        sqlx::query("UPDATE payments.payouts SET next_attempt_at = now() WHERE provider = $1")
            .bind(self.name)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// State, reason, place, failures and reading of the one payout.
    async fn stands(&self) -> Stands {
        sqlx::query_as("SELECT state, reason, place, failures, reading FROM payments.payouts WHERE provider = $1")
            .bind(self.name)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    async fn is(&self, state: &str, reason: Option<&str>) {
        let (is, why, ..) = self.stands().await;
        assert_eq!((is.as_str(), why.as_deref()), (state, reason));
    }

    /// The payouts with their state.
    async fn all(&self) -> Vec<(String, String)> {
        sqlx::query_as("SELECT payout_ref, state FROM payments.payouts WHERE provider = $1 ORDER BY 1")
            .bind(self.name)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// The lines with their net, in the order of `seq`.
    async fn lines(&self) -> Vec<(String, i64)> {
        sqlx::query_as(
            "SELECT l.line_ref, l.net FROM payments.payout_lines l JOIN payments.payouts p ON p.id = l.payout_id \
              WHERE p.provider = $1 ORDER BY l.seq",
        )
        .bind(self.name)
        .fetch_all(&self.pool)
        .await
        .unwrap()
    }

    /// Seconds until the next try.
    async fn pause(&self) -> f64 {
        sqlx::query_scalar(
            "SELECT extract(epoch FROM next_attempt_at - now())::float8 FROM payments.payouts WHERE provider = $1",
        )
        .bind(self.name)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

fn whole() -> Vec<(String, i64)> {
    [("l1", 970), ("l2", -400), ("l3", -25)]
        .map(|(l, net)| (l.to_owned(), net))
        .into()
}

/// The way of a webhook, told twice as two events: one payout, read once, and the charge of a line is named.
#[tokio::test]
async fn a_signal_that_comes_twice_makes_one_payout_that_is_read_once() {
    let Some(pool) = test_pool().await else { return };
    let mut pages = two_pages();
    // Both under the mark of a charge; only the first is its payment.
    let mark = unique(&pool).await;
    pages[0][0].charge_id = Some(mark.clone());
    pages[0][1].charge_id = Some(mark.clone());
    let w = world(&pool, pages).await;
    sqlx::query(
        "INSERT INTO payments.charges (id, caller, key, user_id, method_id, amount, currency, statement, provider, \
           account, mode, customer_ref, method_ref, payment_ref, state) \
         VALUES ($1, 'store', $1, 'u', 'm', 1000, 'EUR', 's', $2, 'a', 'live', 'c', 'm', 'pay-l1', 'succeeded')",
    )
    .bind(&mark)
    .bind(w.name)
    .execute(&pool)
    .await
    .unwrap();
    let facts = Facts {
        pool: pool.clone(),
        providers: vec![w.name],
        taking: Arc::new(Taking {
            bus: w.payouts.bus.clone(),
        }),
    };
    for event_id in ["e1", "e2"] {
        let event = WebhookEvent {
            event_id: event_id.into(),
            fact: WebhookFact::Payout(ready(545)),
        };
        assert!(keep(&pool, w.name, &account("a", Mode::Live), &event).await.unwrap());
        assert_eq!(facts.work_off(10).await.unwrap(), 1);
        w.read().await;
    }
    w.is("closed", None).await;
    assert_eq!(w.lines().await, whole());
    assert_eq!(w.book.asked(), [0, 1]);
    assert_eq!(w.events().await, ["reading", "closed"]);
    let charges: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT l.line_ref, l.charge_caller, l.charge_id FROM payments.payout_lines l \
           JOIN payments.payouts p ON p.id = l.payout_id WHERE p.provider = $1 AND l.charge_key IS NOT NULL",
    )
    .bind(w.name)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(charges, [("l1".to_owned(), "store".to_owned(), mark)]);
}

/// A paid page has no charge yet when its payment is paid out: the line names the charge it will be.
#[tokio::test]
async fn a_line_of_a_page_whose_charge_is_not_made_yet_names_its_key() {
    let Some(pool) = test_pool().await else { return };
    let mut pages = two_pages();
    let mark = unique(&pool).await;
    pages[0][0].charge_id = Some(mark.clone());
    let w = world(&pool, pages).await;
    sqlx::query(
        "INSERT INTO payments.pages (id, caller, key, user_id, amount, currency, title, language, provider, account, mode, \
           state, page_ref, expires_at, next_ask_at) \
         VALUES ($1, 'giftcards', $1, 'u', 1000, 'EUR', 't', 'en', $2, 'a', 'live', 'open', 'r', now(), now())",
    )
    .bind(&mark)
    .bind(w.name)
    .execute(&pool)
    .await
    .unwrap();
    w.tell(&ready(545)).await;
    w.read().await;
    w.is("closed", None).await;
    let named: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT l.line_ref, l.charge_id, l.charge_caller FROM payments.payout_lines l \
           JOIN payments.payouts p ON p.id = l.payout_id WHERE p.provider = $1 AND l.charge_key = $2",
    )
    .bind(w.name)
    .bind(&mark)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(named, [("l1".into(), mark.clone(), "giftcards".into())]);
}

/// No signal came: the daily look finds the payout, on the second page of the list. One by hand is never taken, and
/// one that is not final is left for later.
#[tokio::test]
async fn the_daily_look_finds_what_no_signal_told() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    let by_hand = |payout_ref: &str, state| HeldPayout {
        by_hand: true,
        ..payout(payout_ref, 5, state)
    };
    *w.book.listed.lock().unwrap() = vec![
        vec![
            by_hand("hand", PayoutState::NotReady),
            by_hand("hand-failed", PayoutState::Failed),
            payout("open", 7, PayoutState::NotReady),
        ],
        vec![ready(545), payout("po0", 9, PayoutState::Failed)],
    ];
    let all = async || {
        let all = w.all().await;
        all.into_iter().map(|(r, s)| format!("{r} {s}")).collect::<Vec<_>>()
    };
    w.payouts.sweep(&mut Looks::new()).await.unwrap();
    assert_eq!(all().await, ["po0 failed", "po1 reading"]);
    w.read().await;
    assert_eq!(all().await, ["po0 failed", "po1 closed"]);
    let since = w.book.looked.lock().unwrap()[0].0;
    let days: f64 = sqlx::query_scalar("SELECT extract(epoch FROM now() - to_timestamp($1::bigint))::float8 / 86400")
        .bind(since)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!((29.9..30.1).contains(&days), "{days}");

    // The end of a payout whose signal was lost, and a signal that comes after the end.
    w.book.listed.lock().unwrap()[1][0].state = PayoutState::Failed;
    w.payouts.sweep(&mut Looks::new()).await.unwrap();
    assert!(!w.tell(&payout("po0", 9, PayoutState::Ready)).await);
    assert_eq!(all().await, ["po0 failed", "po1 failed"]);
    assert_eq!(w.events().await, ["reading", "failed", "closed", "failed"]);
}

/// The first process ends after one page, and the second gets no answer at first: the page that is in is not asked
/// for again, unless the provider does not take the place.
#[tokio::test]
async fn reading_goes_on_after_the_page_that_is_in() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    assert!(w.tell(&ready(545)).await);
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    assert_eq!(w.stands().await, ("reading".into(), None, Some("1".into()), 0, 1));
    assert_eq!(w.lines().await, whole()[..2]);

    let second = process(&pool, w.name, &w.book).await;
    let errors = [
        ProviderError::Unclear("lost".into()).into(),
        ProviderError::Refused("no such place".into()).into(),
    ];
    w.book.errors.lock().unwrap().extend(errors);
    for (failures, place, reading) in [(1, Some("1"), 1), (0, None, 2)] {
        assert_eq!(second.read_due(10).await.unwrap(), 1, "it waits after a failure");
        let place = place.map(str::to_owned);
        assert_eq!(
            w.stands().await,
            ("reading".into(), Some("no_answer".into()), place, failures, reading)
        );
        w.later().await;
    }
    assert_eq!(second.read_due(10).await.unwrap(), 2);
    assert_eq!(w.book.asked(), [0, 1, 1, 0, 1]);
    w.is("closed", None).await;
    assert_eq!(w.lines().await, whole());
}

/// Two at once share the pages; one that lost its lease while it waited for the answer writes nothing.
#[tokio::test]
async fn two_workers_count_every_line_once() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    let second = process(&pool, w.name, &w.book).await;
    w.tell(&ready(545)).await;
    *w.book.holds.lock().unwrap() = true;
    let late = async {
        w.book.arrived.notified().await;
        assert_eq!(second.read_due(10).await.unwrap(), 0, "it is claimed");
        w.later().await;
        // From now on the provider tells the first line otherwise; the late one still has the old page.
        w.book.pages.lock().unwrap()[0][0] = paid("l1", 1001, 31);
        assert_eq!(second.read_due(1).await.unwrap(), 1);
        let place = w.stands().await;
        w.book.answer.notify_one();
        place
    };
    let (first, place) = tokio::join!(w.payouts.read_due(1), late);
    assert_eq!(first.unwrap(), 1);
    assert_eq!(w.stands().await, place);
    let (one, two) = tokio::join!(w.payouts.read_due(10), second.read_due(10));
    assert_eq!(one.unwrap() + two.unwrap(), 1);
    w.is("closed", None).await;
    assert_eq!(w.lines().await, whole());
    let amount: i64 = sqlx::query_scalar(
        "SELECT l.amount FROM payments.payout_lines l JOIN payments.payouts p ON p.id = l.payout_id \
          WHERE p.provider = $1 AND l.line_ref = 'l1'",
    )
    .bind(w.name)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(amount, 1001, "the late page is not written");
    assert_eq!(w.events().await, ["reading", "closed"]);
}

/// It stays open with the reason and is read again after longer and longer pauses. A line that comes again otherwise
/// counts as it is told last, and one that comes twice in a reading counts once.
#[tokio::test]
async fn a_payout_closes_only_when_its_lines_add_up() {
    let Some(pool) = test_pool().await else { return };
    let mut pages = two_pages();
    pages[1][0] = line("l3", PayoutLineKind::Fee, -600, 0);
    // The end of a page comes again at the start of the next, and once more on the same page.
    let again = pages[0][1].clone();
    pages[1].extend([again.clone(), again]);
    let w = world(&pool, pages).await;
    w.tell(&ready(-25)).await;
    for (reading, pause) in [(2, 60.0), (3, 120.0)] {
        assert_eq!(w.read().await, 2);
        assert_eq!(
            w.stands().await,
            ("reading".into(), Some("not_adding_up".into()), None, 0, reading)
        );
        let left = w.pause().await;
        assert!((pause - 10.0..=pause).contains(&left), "{left}");
        w.later().await;
    }
    let detail: String = sqlx::query_scalar("SELECT detail FROM payments.payouts WHERE provider = $1")
        .bind(w.name)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(detail, "3 lines add up to -30, the payout is -25, in minor units");

    w.book
        .errors
        .lock()
        .unwrap()
        .push_back(ProviderError::NotSent("away".into()).into());
    assert_eq!(w.read().await, 1);
    w.is("reading", Some("not_adding_up")).await;
    w.later().await;
    w.book.pages.lock().unwrap()[0][0] = paid("l1", 1000, 25);
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    w.is("reading", Some("not_adding_up")).await;
    assert_eq!(w.read().await, 1);
    w.is("closed", None).await;
    let lines = [("l1", 975), ("l2", -400), ("l3", -600)].map(|(l, net)| (l.to_owned(), net));
    assert_eq!(w.lines().await, lines);
}

/// After it was closed, and while a page of it is on its way.
#[tokio::test]
async fn a_payout_that_fails_later_stays_failed_and_keeps_its_lines() {
    let Some(pool) = test_pool().await else { return };
    let failed = payout("po1", 545, PayoutState::Failed);
    let w = world(&pool, two_pages()).await;
    w.tell(&ready(545)).await;
    w.read().await;
    w.is("closed", None).await;
    assert!(w.tell(&failed).await);
    assert!(!w.tell(&failed).await, "nothing changes a second time");
    assert!(!w.tell(&ready(545)).await);
    w.later().await;
    assert_eq!(w.read().await, 0);
    w.is("failed", None).await;
    assert_eq!(w.lines().await, whole());

    let w = world(&pool, two_pages()).await;
    w.tell(&ready(545)).await;
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    *w.book.holds.lock().unwrap() = true;
    let fails = async {
        w.book.arrived.notified().await;
        w.tell(&failed).await;
        w.book.answer.notify_one();
    };
    let (read, ()) = tokio::join!(w.payouts.read_due(10), fails);
    assert_eq!(read.unwrap(), 1);
    w.is("failed", None).await;
    assert_eq!(w.lines().await, whole()[..2]);
}

/// The key can be replaced while a payout is read. It waits, nobody asks the other account about it, and it is read
/// on as soon as the key is back.
#[tokio::test]
async fn a_payout_waits_for_a_key_of_its_account_and_does_not_hold_the_change() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    w.tell(&ready(545)).await;
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    assert_eq!(w.read().await, 0);
    assert_eq!(
        w.stands().await,
        ("reading".into(), Some("no_key".into()), Some("1".into()), 0, 1)
    );
    assert_eq!(w.book.asked(), [0]);
    assert_eq!(w.save_key("a", Some(2)).await, Saved::Done);
    assert_eq!(w.read().await, 1);
    w.is("closed", None).await;
    assert_eq!(w.lines().await, whole());
}

/// The first reading has a line that does not belong. The next one, which stops between its pages, has it no more: it
/// counts no longer and is gone when the payout closes.
#[tokio::test]
async fn a_line_that_is_not_listed_any_more_is_gone_with_the_next_reading() {
    let Some(pool) = test_pool().await else { return };
    let mut pages = two_pages();
    pages[0].push(line("reserve", PayoutLineKind::Other, 70, 0));
    let w = world(&pool, pages).await;
    w.tell(&ready(545)).await;
    assert_eq!(w.read().await, 2);
    w.is("reading", Some("not_adding_up")).await;
    assert_eq!(w.lines().await.len(), 4);

    *w.book.pages.lock().unwrap() = two_pages();
    w.later().await;
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    assert_eq!(w.lines().await.len(), 4, "the reading has not ended");
    let second = process(&pool, w.name, &w.book).await;
    assert_eq!(second.read_due(10).await.unwrap(), 1);
    w.is("closed", None).await;
    assert_eq!(w.lines().await, whole());
}

/// Pages that go round, a page that names itself, and too many of them: each time the reading starts again after a
/// pause and says why, until it comes to an end.
#[tokio::test]
async fn pages_without_an_end_are_not_asked_for_on_and_on() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    w.tell(&ready(545)).await;
    for (reading, round, asked) in [(2, 0, vec![0, 1, 0]), (3, 1, vec![0, 1])] {
        *w.book.round.lock().unwrap() = Some(round);
        assert_eq!(w.read().await, asked.len());
        assert_eq!(w.book.asked(), asked);
        assert_eq!(
            w.stands().await,
            ("reading".into(), Some("no_end".into()), None, 0, reading)
        );
        assert!(w.pause().await > 50.0);
        w.later().await;
    }
    *w.book.round.lock().unwrap() = None;
    sqlx::query("UPDATE payments.payouts SET pages = $2 WHERE provider = $1")
        .bind(w.name)
        .bind(MAX_PAGES - 1)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(w.read().await, 1);
    assert_eq!(w.stands().await, ("reading".into(), Some("no_end".into()), None, 0, 4));
    w.later().await;
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    w.is("reading", Some("no_end")).await;
    assert_eq!(w.read().await, 1);
    w.is("closed", None).await;
    assert_eq!(w.lines().await, whole());
}

/// An event at each change of the state or the reason, and none for a try that ends as the one before.
#[tokio::test]
async fn every_change_is_told_and_a_try_that_changes_nothing_is_not() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    let mut expected: Vec<String> = Vec::new();
    let mut news = async |states: &[&str]| {
        expected.extend(states.iter().map(|s| s.to_string()));
        assert_eq!(w.events().await, expected);
    };
    let reading = "reading";
    assert!(w.tell(&ready(546)).await);
    assert!(!w.tell(&ready(546)).await);
    news(&[reading]).await;

    let lost = || NoPayouts::from(ProviderError::Unclear("lost".into()));
    let refused = || NoPayouts::from(ProviderError::Refused("no such place".into()));
    for error in [lost(), lost(), refused(), refused()] {
        w.book.errors.lock().unwrap().push_back(error);
        assert_eq!(w.read().await, 1);
        w.is("reading", Some("no_answer")).await;
        w.later().await;
    }
    news(&[reading]).await;
    assert_eq!(w.payouts.read_due(1).await.unwrap(), 1);
    w.is("reading", None).await;
    news(&[reading]).await;

    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    assert_eq!((w.read().await, w.read().await), (0, 0));
    w.is("reading", Some("no_key")).await;
    news(&[reading]).await;
    assert_eq!(w.save_key("a", Some(2)).await, Saved::Done);

    // Two readings that do not add up, with a question between them that is not answered.
    assert_eq!(w.read().await, 1);
    w.later().await;
    w.book.errors.lock().unwrap().push_back(lost());
    assert_eq!(w.read().await, 1);
    w.later().await;
    assert_eq!(w.read().await, 2);
    w.is("reading", Some("not_adding_up")).await;
    news(&[reading]).await;

    *w.book.round.lock().unwrap() = Some(1);
    for _ in 0..2 {
        w.later().await;
        assert_eq!(w.read().await, 2);
        w.is("reading", Some("no_end")).await;
    }
    news(&[reading]).await;

    *w.book.round.lock().unwrap() = None;
    w.book.pages.lock().unwrap()[0][0] = paid("l1", 1001, 30);
    w.later().await;
    assert_eq!(w.read().await, 2);
    news(&["closed"]).await;
    let failed = payout("po1", 546, PayoutState::Failed);
    assert!(w.tell(&failed).await);
    assert!(!w.tell(&failed).await);
    news(&["failed"]).await;
}

/// On a bus that takes no event: no change stays that nobody would hear of.
#[tokio::test]
async fn a_change_that_cannot_be_told_is_not_made() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, vec![vec![paid("l1", 545, 0)]]).await;
    let mute = Payouts {
        bus: Arc::new(Bus::new()),
        ..process(&pool, w.name, &w.book).await
    };
    *w.book.listed.lock().unwrap() = vec![vec![ready(545)]];
    mute.sweep(&mut Looks::new()).await.unwrap();
    assert_eq!(w.all().await, []);

    w.tell(&ready(545)).await;
    mute.read_due(1).await.unwrap_err();
    assert_eq!(w.stands().await, ("reading".into(), None, None, 0, 1));
    assert_eq!(w.lines().await, []);
    w.later().await;
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    mute.read_due(1).await.unwrap_err();
    w.is("reading", None).await;
    assert_eq!(w.events().await, ["reading"]);
}

fn no_right() -> NoPayouts {
    NoPayouts {
        trouble: PayoutTrouble::NoRight,
        error: ProviderError::NotSent("HTTP 403".into()),
    }
}

/// What another module is told of the looks.
async fn told_looks(payouts: &Payouts) -> Vec<PayoutLook> {
    let registry = payouts.registry.clone();
    PayoutLookup { registry }.payout_looks().await.unwrap()
}

/// Told by any process, until a look works. A key of another account has nothing to do with it.
#[tokio::test]
async fn a_look_that_failed_is_told_until_one_works() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    *w.book.listed.lock().unwrap() = vec![Vec::new()];
    assert_eq!(told_looks(&w.payouts).await, []);
    w.book.errors.lock().unwrap().push_back(no_right());
    w.payouts.sweep(&mut Looks::new()).await.unwrap();
    let second = process(&pool, w.name, &w.book).await;
    let looks = told_looks(&second).await;
    let [look] = &looks[..] else { panic!("{looks:?}") };
    assert_eq!(
        (look.provider.as_str(), &look.ended_at, &look.lines_failed),
        (w.name, &None, &None)
    );
    let failed = look.failed.as_ref().unwrap();
    assert_eq!(failed.trouble, paymentsapi::PayoutTrouble::NoRight);
    assert!(failed.at.ends_with('Z'), "{}", failed.at);

    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    assert_eq!(told_looks(&second).await, []);
    assert_eq!(w.save_key("a", Some(2)).await, Saved::Done);
    assert_eq!(told_looks(&second).await, looks);

    second.sweep(&mut Looks::new()).await.unwrap();
    let looks = told_looks(&w.payouts).await;
    assert!(looks[0].ended_at.is_some() && looks[0].failed.is_none(), "{looks:?}");
    let refused = ProviderError::Refused("no such place".into()).into();
    w.book.errors.lock().unwrap().push_back(refused);
    w.payouts.sweep(&mut Looks::new()).await.unwrap();
    let look = told_looks(&w.payouts).await.remove(0);
    assert_eq!(look.failed.unwrap().trouble, paymentsapi::PayoutTrouble::Other);
    assert!(look.ended_at.is_some(), "it still tells when a look last worked");
}

#[tokio::test]
async fn lines_that_may_not_be_read_are_told_while_a_payout_waits_for_them() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    w.tell(&ready(545)).await;
    let lines_failed = async || {
        let look = told_looks(&w.payouts).await.into_iter().next();
        look.and_then(|look| look.lines_failed).map(|failed| failed.trouble)
    };
    let no_right_told = Some(paymentsapi::PayoutTrouble::NoRight);
    w.book.errors.lock().unwrap().push_back(no_right());
    w.read().await;
    assert_eq!(lines_failed().await, no_right_told);
    w.later().await;
    w.read().await;
    w.is("closed", None).await;
    assert_eq!(lines_failed().await, None);

    w.tell(&payout("po2", 545, PayoutState::Ready)).await;
    w.book.errors.lock().unwrap().push_back(no_right());
    w.read().await;
    assert_eq!(lines_failed().await, no_right_told);
    w.tell(&payout("po2", 545, PayoutState::Failed)).await;
    assert_eq!(lines_failed().await, None, "nobody reads it any more");
}

/// The pages of the list that were asked for since the last call.
fn looked(w: &World) -> Vec<usize> {
    let looked = std::mem::take(&mut *w.book.looked.lock().unwrap());
    looked.into_iter().map(|(_, page)| page).collect()
}

/// A long list goes on in the next pass and after a failure where it was, and then rests for a day. Another account is
/// looked at in the next pass, and a list without an end is given up.
#[tokio::test]
async fn the_daily_look_goes_on_at_its_place_and_starts_with_a_new_account() {
    let Some(pool) = test_pool().await else { return };
    let w = world(&pool, two_pages()).await;
    let mut list = vec![Vec::new(); LIST_BATCH + 1];
    list.push(vec![ready(545)]);
    *w.book.listed.lock().unwrap() = list;
    let mut looks = Looks::new();
    let look = async |looks: &mut Looks| {
        w.payouts.sweep(looks).await.unwrap();
        looked(&w)
    };
    assert_eq!(look(&mut looks).await, (0..LIST_BATCH).collect::<Vec<_>>());
    let lost = ProviderError::Unclear("lost".into()).into();
    w.book.errors.lock().unwrap().push_back(lost);
    assert_eq!(look(&mut looks).await, [LIST_BATCH]);
    assert_eq!(look(&mut looks).await, [0; 0], "it waits after a failure");
    looks.get_mut(w.name).unwrap().due = Instant::now();
    assert_eq!(look(&mut looks).await, [LIST_BATCH, LIST_BATCH + 1]);
    assert_eq!(w.all().await, [("po1".to_owned(), "reading".to_owned())]);
    assert_eq!(look(&mut looks).await, [0; 0], "it waits for the next day");

    *w.book.listed.lock().unwrap() = vec![Vec::new(), Vec::new()];
    assert_eq!(w.save_key("b", Some(1)).await, Saved::Done);
    assert_eq!(look(&mut looks).await, [0, 1]);
    assert_eq!(look(&mut looks).await, [0; 0]);

    for (id, round, pages) in [("c", 1, 2), ("d", 0, MAX_LIST_PAGES)] {
        *w.book.round.lock().unwrap() = Some(round);
        let version = w.payouts.registry.armed(w.name).await.unwrap().unwrap().version;
        assert_eq!(w.save_key(id, Some(version)).await, Saved::Done);
        let mut asked = 0;
        for _ in 0..=MAX_LIST_PAGES / LIST_BATCH {
            asked += look(&mut looks).await.len();
        }
        assert_eq!(asked, pages);
    }
}
