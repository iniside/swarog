use std::sync::Arc;

use companiesapi::CompanyRole;
use opsapi::Status;
use sqlx::PgPool;
use storeevents::{CompanyApprovalChanged, CompanyApprovalState};
use testdb::test_pool;

use super::*;
use crate::approval_jobs::{keep_mails, purge_mails};
use crate::invitations::Asked;
use crate::test_support::{
    add, change, companies, drop_database, own_database, person, plant, process, remove, someone_waits, FakeAccounts,
};

const SHOP: &str = "https://shop.example/kovan/";

/// A shop with a database of its own, and a company with a manager and a buyer whose addresses are verified.
struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    accounts: Arc<FakeAccounts>,
    svc: Service,
    company: String,
    boss: String,
    buyer: String,
}

impl Kit {
    async fn new(shared: PgPool) -> Kit {
        let (database, pool) = own_database(&shared).await;
        let (_, accounts) = companies(&pool).await;
        let svc = process(&pool, &accounts, Some(SHOP), 100);
        let company = plant(&pool, &svc, "Alfa").await;
        let boss = person(&pool, &company, "manager").await;
        let buyer = person(&pool, &company, "buyer").await;
        let kit = Kit {
            shared,
            database,
            pool,
            accounts,
            svc,
            company,
            boss,
            buyer,
        };
        kit.address(&kit.boss, true, "pl");
        kit.address(&kit.buyer, true, "en");
        kit
    }

    async fn done(self) {
        drop(self.svc);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    /// A process that may send so many of these mails, and as many invitations, in an hour.
    fn limited(&self, per_hour: i32) -> Service {
        let mut svc = process(&self.pool, &self.accounts, Some(SHOP), per_hour);
        svc.approval_mails_per_hour = per_hour;
        svc
    }

    fn address(&self, user: &str, verified: bool, language: &str) {
        let contact = UserContact::Address {
            email: format!("{user}@mail.example"),
            verified,
            language: language.into(),
            guest: None,
        };
        self.accounts.contacts.lock().unwrap().insert(user.into(), contact);
    }

    /// The request of the buyer in `company` came to `state`.
    async fn came(&self, company: &str, revision: i64, state: CompanyApprovalState) {
        let changed = CompanyApprovalChanged {
            approval_id: format!("request-of-{company}"),
            company_id: company.into(),
            user_id: self.buyer.clone(),
            revision,
            state,
        };
        keep_mails(&mut self.pool.acquire().await.unwrap(), &changed)
            .await
            .unwrap();
    }

    async fn waits(&self, revision: i64) {
        self.came(&self.company, revision, CompanyApprovalState::Waiting).await;
    }

    async fn claim(&self) -> Claimed {
        self.svc.claim_approval_mail().await.unwrap().expect("a mail is due")
    }

    async fn run(&self, svc: &Service, job: &Claimed) -> Outcome {
        svc.run_approval_mail(&SHOP.parse().unwrap(), job).await.unwrap()
    }

    /// Makes what is stored of the mails so much older.
    async fn later(&self, seconds: f64) {
        for sql in [
            "UPDATE companies.approval_mails SET next_attempt_at = next_attempt_at - make_interval(secs => $1), \
                    kept_at = kept_at - make_interval(secs => $1)",
            "UPDATE companies.mail_quotas SET window_started_at = window_started_at - make_interval(secs => $1)",
        ] {
            sqlx::query(sql).bind(seconds).execute(&self.pool).await.unwrap();
        }
    }

    /// Whom the mails went to, in order.
    async fn mailed(&self) -> Vec<String> {
        let mails = mails(&self.pool).await.into_iter();
        mails.map(|mail| mail.to.replace("@mail.example", "")).collect()
    }

    /// How each mail ended, by revision and state.
    async fn ends(&self) -> Vec<Option<String>> {
        sqlx::query_scalar("SELECT ended_as FROM companies.approval_mails ORDER BY revision, state, user_id")
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// Attempts, the reason and the seconds until the next try of the one mail that is open.
    async fn open(&self) -> (i32, Option<String>, f64) {
        sqlx::query_as(
            "SELECT attempts, last_error, extract(epoch FROM next_attempt_at - now())::float8 \
               FROM companies.approval_mails WHERE ended_at IS NULL",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }
}

/// The mails requested so far, in order.
async fn mails(pool: &PgPool) -> Vec<SendRequested> {
    let rows: Vec<serde_json::Value> = sqlx::query_scalar(
        "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
          ORDER BY producer_xid, tie_breaker",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
}

fn ended(all: &[&str]) -> Vec<Option<String>> {
    all.iter().map(|end| Some((*end).to_owned())).collect()
}

#[tokio::test]
async fn managers_but_the_one_who_asks_are_mailed_once_and_the_buyer_hears_the_decision() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    // The buyer became a manager and asks all the same.
    let mut conn = kit.pool.acquire().await.unwrap();
    let role = change(&mut conn, &kit.company, &kit.buyer, Some("manager"), None, None).await;
    assert_eq!(role, "changed");
    drop(conn);
    kit.waits(1).await;
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1);
    kit.came(&kit.company, 1, CompanyApprovalState::Approved).await;
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1);
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 0);

    let sent = mails(&kit.pool).await;
    assert_eq!(kit.mailed().await, [kit.boss.clone(), kit.buyer.clone()]);
    assert_eq!(sent[0].subject, "Prośba o zgodę na zamówienie: Alfa");
    assert_eq!(sent[1].subject, "Your order is approved: Alfa");
    let link = format!("{SHOP}#/account/company/{0}/requests/request-of-{0}", kit.company);
    for mail in &sent {
        assert!(mail.body.contains(&link), "{}", mail.body);
        assert_eq!(mail.kind, "company-approval");
        assert!(mail.idempotency_key.starts_with("companies-approval-"));
    }
    assert_ne!(sent[0].idempotency_key, sent[1].idempotency_key);
    assert_eq!(kit.ends().await, ended(&["mailed", "mailed"]));
    kit.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn two_workers_send_each_mail_once_and_a_late_one_sends_nothing() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    kit.waits(1).await;
    let late = kit.claim().await;
    assert!(kit.svc.claim_approval_mail().await.unwrap().is_none());
    kit.later(LEASE.as_secs_f64()).await;
    let taker = kit.claim().await;
    assert_eq!(
        (late.id.as_str(), late.generation + 1),
        (taker.id.as_str(), taker.generation)
    );
    assert_eq!(kit.run(&kit.svc, &late).await, Outcome::Lost);
    assert_eq!(kit.ends().await, [None]);
    assert_eq!(kit.run(&kit.svc, &taker).await, Outcome::Sent);
    // The worker that did not learn of its commit tries again.
    assert_eq!(kit.run(&kit.svc, &taker).await, Outcome::Lost);
    assert_eq!(kit.mailed().await.len(), 1);

    for revision in 2..=9 {
        kit.waits(revision).await;
    }
    let other = kit.limited(100);
    let (one, two) = tokio::join!(kit.svc.send_approval_mails(), other.send_approval_mails());
    assert_eq!(one.unwrap() + two.unwrap(), 8);
    let mut keys: Vec<String> = mails(&kit.pool).await.into_iter().map(|m| m.idempotency_key).collect();
    keys.sort();
    keys.dedup();
    assert_eq!((keys.len(), kit.mailed().await.len()), (9, 9));
    drop(other);
    kit.done().await;
}

#[tokio::test]
async fn a_manager_without_a_verified_address_is_mailed_once_there_is_one() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    kit.address(&kit.boss, false, "pl");
    kit.waits(1).await;
    for (attempt, pause) in [(1, 60.0), (2, 120.0)] {
        assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 0);
        let (attempts, reason, seconds) = kit.open().await;
        assert_eq!(
            (attempts, reason.as_deref()),
            (attempt, Some("the person's address is not verified"))
        );
        assert!((pause - 30.0..=pause).contains(&seconds), "{seconds}");
        kit.later(pause).await;
    }
    kit.accounts.contacts.lock().unwrap().remove(&kit.boss);
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 0);
    assert_eq!(kit.open().await.1.as_deref(), Some("the person has no address"));
    assert!(kit.mailed().await.is_empty());

    kit.later(240.0).await;
    kit.address(&kit.boss, true, "pl");
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1);
    assert_eq!(kit.mailed().await, [kit.boss.as_str()]);
    kit.done().await;
}

/// Everything changes after `accounts` gave the address, as late as it can.
#[tokio::test(flavor = "multi_thread")]
async fn who_is_not_to_be_told_any_more_gets_nothing() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let mut conn = kit.pool.acquire().await.unwrap();
    let (company, boss, buyer) = (&kit.company, &kit.boss, &kit.buyer);

    kit.waits(1).await;
    let job = kit.claim().await;
    let mut demotion = kit.pool.begin().await.unwrap();
    let role = change(&mut demotion, company, boss, Some("accountant"), None, None).await;
    assert_eq!(role, "changed");
    let release = async {
        someone_waits(&mut demotion).await;
        demotion.commit().await.unwrap();
    };
    let (outcome, ()) = tokio::join!(kit.run(&kit.svc, &job), release);
    assert_eq!(outcome, Outcome::Void, "no manager any more");

    let role = change(&mut conn, company, buyer, Some("accountant"), None, None).await;
    assert_eq!(role, "changed");
    kit.came(company, 2, CompanyApprovalState::Approved).await;
    assert_eq!(
        kit.run(&kit.svc, &kit.claim().await).await,
        Outcome::Sent,
        "still in it"
    );
    for off in [true, false] {
        kit.came(company, 3 + i64::from(off), CompanyApprovalState::Rejected)
            .await;
    }
    sqlx::query("UPDATE companies.companies SET active = false")
        .execute(&kit.pool)
        .await
        .unwrap();
    assert_eq!(kit.run(&kit.svc, &kit.claim().await).await, Outcome::Void, "off");
    sqlx::query("UPDATE companies.companies SET active = true")
        .execute(&kit.pool)
        .await
        .unwrap();
    assert_eq!(remove(&mut conn, company, buyer, None).await, "removed");
    assert_eq!(kit.run(&kit.svc, &kit.claim().await).await, Outcome::Void, "left");
    assert_eq!(kit.ends().await, ended(&["void", "mailed", "void", "void"]));

    let other = person(&kit.pool, company, "manager").await;
    kit.address(&other, true, "en");
    kit.waits(5).await;
    let job = kit.claim().await;
    purge_mails(&mut conn, &other).await.unwrap();
    assert_eq!(kit.run(&kit.svc, &job).await, Outcome::Lost, "deleted");
    assert_eq!(kit.mailed().await, [buyer.as_str()]);
    drop(conn);
    kit.done().await;
}

#[tokio::test]
async fn while_accounts_is_away_a_pass_tries_one_mail_and_all_go_once_it_is_back() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    kit.waits(1).await;
    kit.waits(2).await;
    *kit.accounts.fails.lock().unwrap() = Some(Status::Unavailable);
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 0);
    let tried = "SELECT sum(attempts) FROM companies.approval_mails";
    let tried: i64 = sqlx::query_scalar(tried).fetch_one(&kit.pool).await.unwrap();
    assert_eq!(tried, 1);
    let reasons = "SELECT last_error FROM companies.approval_mails WHERE last_error IS NOT NULL";
    let reasons: Vec<String> = sqlx::query_scalar(reasons).fetch_all(&kit.pool).await.unwrap();
    assert_eq!(reasons, ["accounts did not answer"]);
    sqlx::query("UPDATE companies.approval_mails SET attempts = 2000000000, next_attempt_at = now()")
        .execute(&kit.pool)
        .await
        .unwrap();
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 0);
    let longest = "SELECT max(extract(epoch FROM next_attempt_at - now()))::float8 FROM companies.approval_mails";
    let longest: f64 = sqlx::query_scalar(longest).fetch_one(&kit.pool).await.unwrap();
    assert!((800.0..=900.0).contains(&longest), "{longest}");

    *kit.accounts.fails.lock().unwrap() = None;
    kit.later(900.0).await;
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 2);
    kit.done().await;
}

#[tokio::test]
async fn at_the_hourly_limit_mails_wait_and_invitations_go_on() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let svc = kit.limited(1);
    let invite = async |email: &str| {
        let asked = Asked {
            name: Some("Ann".into()),
            email: Some(email.into()),
            role: Some(CompanyRole::Buyer),
            ..Asked::default()
        };
        svc.invite(&kit.boss, &kit.company, asked).await
    };
    kit.waits(1).await;
    kit.waits(2).await;
    let (first, second) = (kit.claim().await, kit.claim().await);
    assert_eq!(kit.run(&svc, &first).await, Outcome::Sent);
    assert_eq!(kit.run(&svc, &second).await, Outcome::Limited);
    let (attempts, reason, seconds) = kit.open().await;
    assert_eq!((attempts, reason), (0, None));
    assert!(seconds <= 0.0, "it keeps its place: {seconds}");
    assert!(svc.claim_approval_mail().await.unwrap().is_none(), "not even claimed");

    invite("ann@mail.example")
        .await
        .expect("invitations have a limit of their own");
    invite("bob@mail.example").await.expect_err("which is used up now");
    kit.later(3600.0).await;
    invite("bob@mail.example").await.unwrap();
    assert_eq!(
        svc.send_approval_mails().await.unwrap(),
        1,
        "theirs does not count here"
    );
    assert_eq!(kit.ends().await, ended(&["mailed", "mailed"]));
    drop(svc);
    kit.done().await;
}

#[tokio::test]
async fn over_the_daily_limit_of_a_person_and_a_company_mails_are_dropped() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let day = i64::from(PERSON_MAILS_PER_DAY);
    for revision in 1..=day {
        kit.waits(revision).await;
    }
    let mut sent = 0;
    for _ in 0..2 {
        sent += kit.svc.send_approval_mails().await.unwrap();
    }
    assert_eq!(sent as i64, day);
    kit.waits(day + 1).await;
    let before = dropped_mails().get();
    assert_eq!(kit.run(&kit.svc, &kit.claim().await).await, Outcome::Dropped);
    assert_eq!(dropped_mails().get(), before + 1);
    let counted = "SELECT max(mails) FROM companies.mail_quotas";
    let counted: i32 = sqlx::query_scalar(counted).fetch_one(&kit.pool).await.unwrap();
    assert_eq!(i64::from(counted), day, "a dropped mail counts nowhere");
    assert_eq!(kit.ends().await.last().unwrap().as_deref(), Some("dropped"));

    kit.came(&kit.company, 1, CompanyApprovalState::Approved).await;
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1, "another person");
    let beta = plant(&kit.pool, &kit.svc, "Beta").await;
    let mut conn = kit.pool.acquire().await.unwrap();
    let added = add(&mut conn, &beta, &kit.boss, "manager", "").await;
    assert_eq!(added, "added");
    drop(conn);
    kit.came(&beta, 1, CompanyApprovalState::Waiting).await;
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1, "another company");
    kit.later(86_400.0).await;
    kit.waits(day + 2).await;
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1, "the next day");
    kit.done().await;
}

#[tokio::test]
async fn without_the_address_of_the_shop_nothing_goes_and_a_late_setup_sends_no_burst() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let off = process(&kit.pool, &kit.accounts, None, 100);
    let days = f64::from(GIVE_UP_DAYS) * 86_400.0;
    kit.waits(1).await;
    assert_eq!(off.send_approval_mails().await.unwrap(), 0);
    assert_eq!(kit.open().await.0, 0, "not claimed");
    kit.later(days).await;
    kit.waits(2).await;
    assert_eq!(kit.claim().await.generation, 1, "only the young one is claimed");
    assert!(kit.svc.claim_approval_mail().await.unwrap().is_none());
    kit.later(LEASE.as_secs_f64()).await;
    assert_eq!(off.send_approval_mails().await.unwrap(), 0);
    assert_eq!(kit.ends().await, [Some("void".to_owned()), None]);
    assert_eq!(kit.svc.send_approval_mails().await.unwrap(), 1);
    assert_eq!(kit.ends().await, ended(&["void", "mailed"]));
    drop(off);
    kit.done().await;
}
