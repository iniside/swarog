use std::sync::Arc;

use companiesapi::{
    Buyer, COMPANY_FULL, INVITATIONS_OFF, INVITATION_MAILS_SPENT, MAX_ORDER_LIMIT, NOT_A_MANAGER, NO_INVITATION,
    TOO_MANY_INVITATIONS,
};
use mailevents::SendRequested;
use opsapi::{Identity, Status};
use sqlx::PgPool;
use testdb::test_pool;

use super::*;
use crate::invite_mail::Inviting;
use crate::test_support::{
    add, companies, draft, drop_database, own_database, plant, someone_waits, uuid, FakeAccounts,
};

#[path = "accepting_tests.rs"]
mod accepting;

const ANN: &str = "ann@mail.example";

/// A shop with a database of its own, and a company with a manager.
struct Kit {
    shared: PgPool,
    database: String,
    pool: PgPool,
    accounts: Arc<FakeAccounts>,
    svc: Service,
    company: String,
    boss: String,
}

impl Kit {
    async fn new(shared: PgPool) -> Kit {
        let (database, pool) = own_database(&shared).await;
        let (_, accounts) = companies(&pool).await;
        let svc = process(&pool, &accounts, Some("https://shop.example/kovan/"), 100);
        let (company, boss) = company_of(&pool, &svc).await;
        Kit {
            shared,
            database,
            pool,
            accounts,
            svc,
            company,
            boss,
        }
    }

    async fn done(self) {
        drop(self.svc);
        drop_database(&self.shared, &self.database, self.pool).await;
    }

    async fn invite(&self, asked: Asked) -> Result<Invitation, Error> {
        self.svc.invite(&self.boss, &self.company, asked).await
    }

    async fn open(&self) -> Vec<Invitation> {
        let open = self.svc.read_invitations(&self.boss, &self.company).await.unwrap();
        assert!(open.can_invite);
        open.items
    }

    async fn mails(&self) -> Vec<SendRequested> {
        let rows: Vec<serde_json::Value> = sqlx::query_scalar(
            "SELECT payload FROM asyncevents.events WHERE topic = 'mail.send_requested' \
              ORDER BY producer_xid, tie_breaker",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap();
        rows.into_iter().map(|p| serde_json::from_value(p).unwrap()).collect()
    }

    /// The open invitation the link in the mail leads to.
    async fn opened_by(&self, mail: &SendRequested) -> Option<String> {
        let token = token_in(mail);
        assert_eq!(token.len(), TOKEN_BYTES);
        sqlx::query_scalar("SELECT id FROM companies.open_invitations() WHERE token_digest = $1")
            .bind(token_digest(token))
            .fetch_optional(&self.pool)
            .await
            .unwrap()
    }

    async fn run(&self, sql: &'static str) {
        sqlx::raw_sql(sql).execute(&self.pool).await.unwrap();
    }
}

fn token_in(mail: &SendRequested) -> &str {
    let (_, rest) = mail.body.split_once("#/invitation?token=").unwrap();
    rest.lines().next().unwrap()
}

/// A process of the shop.
fn process(pool: &PgPool, accounts: &Arc<FakeAccounts>, shop: Option<&str>, per_hour: i32) -> Service {
    let mut svc = Service::new(pool.clone());
    svc.inviting = Inviting {
        shop: shop.map(|shop| shop.parse().unwrap()),
        per_hour,
    };
    let _ = svc.accounts.set(accounts.clone());
    let _ = svc.contacts.set(accounts.clone());
    let transport = asyncevents::testing::transport(pool.clone());
    let _ = svc.bus.set(Arc::new(bus::Bus::with_transport(transport.handle())));
    svc
}

async fn company_of(pool: &PgPool, svc: &Service) -> (String, String) {
    let company = plant(pool, svc, "Alfa").await;
    let boss = person(pool, &company, "manager").await;
    (company, boss)
}

async fn person(pool: &PgPool, company: &str, role: &str) -> String {
    let user = uuid(pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(add(&mut conn, company, &user, role, "").await, "added");
    user
}

fn asked(email: &str) -> Asked {
    Asked {
        name: Some("Ann".into()),
        email: Some(email.into()),
        role: Some(CompanyRole::Buyer),
        ..Asked::default()
    }
}

fn word<T: std::fmt::Debug>(answer: Result<T, Error>) -> (Status, String) {
    let e = answer.unwrap_err();
    let word = e.msg.split(':').next().unwrap_or_default().to_owned();
    (e.status, word)
}

/// What the manager is told, without what differs between any two invitations.
fn told(answer: Invitation) -> Invitation {
    Invitation {
        id: String::new(),
        email: String::new(),
        invited_at: String::new(),
        expires_at: String::new(),
        ..answer
    }
}

#[tokio::test]
async fn a_newer_invitation_replaces_the_open_one_and_a_withdrawn_one_ends() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let limit = OrderLimit {
        amount: 500,
        currency: "PLN".into(),
    };
    let first = kit
        .invite(Asked {
            order_limit: Some(limit.clone()),
            language: Some(MailLanguage::Pl),
            ..asked("  Ann@Mail.example ")
        })
        .await
        .unwrap();
    assert_eq!(
        (first.email.as_str(), &first.order_limit, &first.invited_by),
        (ANN, &Some(limit), &kit.boss)
    );
    assert_eq!(kit.open().await, std::slice::from_ref(&first));

    let second_boss = person(&kit.pool, &kit.company, "manager").await;
    let again = Asked {
        name: Some("Ann Nowak".into()),
        role: Some(CompanyRole::Accountant),
        ..asked(ANN)
    };
    let second = kit.svc.invite(&second_boss, &kit.company, again).await.unwrap();
    assert_eq!((&second.id, &second.invited_by), (&first.id, &second_boss));
    assert_eq!((second.role, &second.order_limit), (CompanyRole::Accountant, &None));
    assert_eq!(kit.open().await, std::slice::from_ref(&second));

    let mails = kit.mails().await;
    assert_eq!(mails.len(), 2);
    assert!(mails.iter().all(|mail| mail.to == ANN && !mail.body.contains("Ann")));
    assert_eq!(mails[0].subject, "Zaproszenie do firmy: Alfa");
    assert_eq!(mails[1].subject, "Invitation to the company: Alfa");
    assert_ne!(mails[0].idempotency_key, mails[1].idempotency_key);
    assert_eq!(kit.opened_by(&mails[0]).await, None, "its token was replaced");
    assert_eq!(kit.opened_by(&mails[1]).await.as_ref(), Some(&second.id));

    let (other, foreign) = company_of(&kit.pool, &kit.svc).await;
    for (by, company, id) in [
        (&foreign, &other, second.id.as_str()),
        (&kit.boss, &kit.company, "no\0id"),
    ] {
        let answer = word(kit.svc.withdraw(by, company, id).await);
        assert_eq!(answer, (Status::NotFound, NO_INVITATION.into()));
    }
    kit.svc
        .withdraw(&kit.boss, &kit.company, &second.id.to_uppercase())
        .await
        .unwrap();
    assert_eq!((kit.open().await, kit.opened_by(&mails[1]).await), (vec![], None));
    let gone = word(kit.svc.withdraw(&kit.boss, &kit.company, &second.id).await);
    assert_eq!(gone, (Status::NotFound, NO_INVITATION.into()));
    let third = kit.invite(asked(ANN)).await.unwrap();
    assert_ne!(third.id, second.id, "a withdrawn one is not opened again");

    kit.run("UPDATE companies.invitations SET expires_at = now() WHERE ended_at IS NULL")
        .await;
    assert_eq!(kit.open().await, []);
    let late = word(kit.svc.withdraw(&kit.boss, &kit.company, &third.id).await);
    assert_eq!(late, (Status::NotFound, NO_INVITATION.into()));
    kit.run("DELETE FROM companies.mail_quotas").await;
    assert_ne!(kit.invite(asked(ANN)).await.unwrap().id, third.id);
    let ends: Vec<Option<String>> =
        sqlx::query_scalar("SELECT ended_as FROM companies.invitations ORDER BY invited_at, id")
            .fetch_all(&kit.pool)
            .await
            .unwrap();
    assert_eq!(ends, [Some("withdrawn".into()), Some("expired".into()), None]);
    kit.done().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_manager_makes_reads_and_withdraws_invitations() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let open = kit.invite(asked(ANN)).await.unwrap();
    let (_, foreign) = company_of(&kit.pool, &kit.svc).await;
    let not_manager = (Status::Forbidden, NOT_A_MANAGER.to_owned());
    let outside = (Status::NotFound, "no such company".to_owned());
    let refused = async |by: &str, company: &str, want: &(Status, String)| {
        assert_eq!(
            &word(kit.svc.invite(by, company, asked("eve@mail.example")).await),
            want
        );
        assert_eq!(&word(kit.svc.read_invitations(by, company).await), want);
        assert_eq!(&word(kit.svc.withdraw(by, company, &open.id).await), want);
    };
    for role in ["buyer", "accountant"] {
        let user = person(&kit.pool, &kit.company, role).await;
        refused(&user, &kit.company, &not_manager).await;
    }
    refused(&foreign, &kit.company, &outside).await;
    refused(&kit.boss, &uuid(&kit.pool).await, &outside).await;
    refused(&kit.boss, "no\0id", &outside).await;
    let nobody = kit
        .svc
        .company_invitations(Identity::default(), kit.company.clone())
        .await;
    assert_eq!(nobody.unwrap_err().status, Status::Invalid);

    // Demoted between the call and the write.
    let second = person(&kit.pool, &kit.company, "manager").await;
    let mut operator = kit.pool.begin().await.unwrap();
    sqlx::query("SELECT companies.set_person($1, $2, 'buyer', NULL, NULL)")
        .bind(&kit.company)
        .bind(&second)
        .execute(&mut *operator)
        .await
        .unwrap();
    let release = async {
        someone_waits(&mut operator).await;
        operator.commit().await.unwrap();
    };
    let late = kit.svc.invite(&second, &kit.company, asked("eve@mail.example"));
    let (late, ()) = tokio::join!(late, release);
    assert_eq!(word(late), not_manager);
    assert_eq!((kit.open().await, kit.mails().await.len()), (vec![open.clone()], 1));

    let record = kit.svc.company(&kit.company).await.unwrap().unwrap();
    let mut off = draft("Alfa", &record.found.company.tax_number);
    off.active = false;
    kit.svc.change_company(&kit.company, record.version, off).await.unwrap();
    refused(&kit.boss, &kit.company, &outside).await;
    kit.done().await;
}

/// `accounts` is not asked, so it cannot matter what it knows; an address over its limit is told apart by nothing.
#[tokio::test]
async fn the_answer_does_not_tell_whether_the_address_has_an_account_or_other_invitations() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    *kit.accounts.fails.lock().unwrap() = Some(Status::Unavailable);
    let plain = kit.invite(asked("nobody@mail.example")).await.unwrap();

    let mut others = Vec::new();
    for _ in 0..ADDRESS_MAILS_PER_DAY {
        let (company, boss) = company_of(&kit.pool, &kit.svc).await;
        others.push(kit.svc.invite(&boss, &company, asked(ANN)).await.unwrap());
    }
    let mails = kit.mails().await;
    assert_eq!(mails.len(), 4);
    let held = kit.invite(asked("ANN@mail.example")).await.unwrap();
    assert_eq!(told(held.clone()), told(plain.clone()));
    assert_eq!(kit.open().await, [plain, held], "listed as any other");
    assert_eq!(kit.mails().await.len(), 4, "not mailed");

    let (company, boss) = (&others[0], &others[0].invited_by);
    let own: String = sqlx::query_scalar("SELECT company_id FROM companies.invitations WHERE id = $1")
        .bind(&company.id)
        .fetch_one(&kit.pool)
        .await
        .unwrap();
    let renamed = Asked {
        name: Some("Anna".into()),
        ..asked(ANN)
    };
    let renamed = kit.svc.invite(boss, &own, renamed).await.unwrap();
    assert_eq!((&renamed.id, renamed.name.as_str()), (&company.id, "Anna"));
    assert_eq!(kit.mails().await.len(), 4);
    assert_eq!(
        kit.opened_by(&mails[1]).await.as_ref(),
        Some(&company.id),
        "the link mailed before still works"
    );

    kit.run("UPDATE companies.mail_quotas SET window_started_at = now() - interval '25 hours'")
        .await;
    kit.invite(asked(ANN)).await.unwrap();
    assert_eq!(kit.mails().await.len(), 5, "a day later it is mailed again");
    kit.done().await;
}

#[tokio::test]
async fn a_company_and_the_installation_have_limits_that_are_told() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    for _ in 0..ADDRESS_MAILS_PER_DAY + 1 {
        kit.invite(asked(ANN)).await.unwrap();
    }
    for i in ADDRESS_MAILS_PER_DAY + 1..COMPANY_MAILS_PER_DAY {
        kit.invite(asked(&format!("a{i}@mail.example"))).await.unwrap();
    }
    let before = (kit.open().await, kit.mails().await.len());
    assert_eq!(
        before.1 as i32,
        COMPANY_MAILS_PER_DAY - 1,
        "the one not mailed counts for the company"
    );
    for email in [ANN, "late@mail.example"] {
        let full = word(kit.invite(asked(email)).await);
        assert_eq!(full, (Status::Conflict, TOO_MANY_INVITATIONS.into()));
    }

    let (company, boss) = company_of(&kit.pool, &kit.svc).await;
    let spent = process(
        &kit.pool,
        &kit.accounts,
        Some("https://shop.example/"),
        COMPANY_MAILS_PER_DAY,
    );
    for _ in 0..2 {
        let answer = word(spent.invite(&boss, &company, asked("bob@mail.example")).await);
        assert_eq!(answer, (Status::Conflict, INVITATION_MAILS_SPENT.into()));
    }
    assert_eq!((kit.open().await, kit.mails().await.len()), before);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM companies.invitations WHERE company_id = $1")
        .bind(&company)
        .fetch_one(&kit.pool)
        .await
        .unwrap();
    assert_eq!(left, 0, "a refused one leaves nothing");
    kit.run("UPDATE companies.mail_quotas SET window_started_at = now() - interval '61 minutes'")
        .await;
    spent.invite(&boss, &company, asked("bob@mail.example")).await.unwrap();
    let still = word(kit.invite(asked(ANN)).await);
    assert_eq!(
        still,
        (Status::Conflict, TOO_MANY_INVITATIONS.into()),
        "a company waits a day"
    );
    kit.done().await;
}

/// Two companies, so only the row of the quota makes one wait for the other.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_invitations_at_once_only_one_takes_the_last_mail() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    for _ in 0..ADDRESS_MAILS_PER_DAY - 1 {
        kit.invite(asked(ANN)).await.unwrap();
    }
    let (one, one_boss) = company_of(&kit.pool, &kit.svc).await;
    let (two, two_boss) = company_of(&kit.pool, &kit.svc).await;
    let at_once = async |svc: &Service, emails: [&str; 2]| {
        let mut holder = kit.pool.begin().await.unwrap();
        sqlx::query("SELECT 1 FROM companies.mail_quotas FOR UPDATE")
            .execute(&mut *holder)
            .await
            .unwrap();
        let release = async {
            both_wait(&kit.pool).await;
            holder.commit().await.unwrap();
        };
        let first = svc.invite(&one_boss, &one, asked(emails[0]));
        let second = svc.invite(&two_boss, &two, asked(emails[1]));
        let (first, second, ()) = tokio::join!(first, second, release);
        [first, second]
    };

    let before = kit.mails().await.len();
    let [first, second] = at_once(&kit.svc, [ANN, ANN]).await.map(Result::unwrap);
    let mails = kit.mails().await;
    assert_eq!(mails.len(), before + 1, "the address had one mail left");
    let mailed = kit.opened_by(&mails[before]).await.unwrap();
    assert!([&first.id, &second.id].contains(&&mailed));
    let told_alike = |mut answer: Invitation| {
        answer.invited_by.clear();
        told(answer)
    };
    assert_eq!(told_alike(first), told_alike(second));

    let made = ADDRESS_MAILS_PER_DAY + 1;
    let last = process(&kit.pool, &kit.accounts, Some("https://shop.example/"), made + 1);
    let answers = at_once(&last, ["bob@mail.example", "eve@mail.example"]).await;
    let (done, refused): (Vec<_>, Vec<_>) = answers.into_iter().partition(Result::is_ok);
    assert_eq!((done.len(), refused.len()), (1, 1), "the installation had one left");
    for answer in refused {
        assert_eq!(word(answer), (Status::Conflict, INVITATION_MAILS_SPENT.into()));
    }
    assert_eq!(kit.mails().await.len(), before + 2);
    kit.done().await;
}

/// Returns once two sessions of the database wait for a lock.
async fn both_wait(pool: &PgPool) {
    let waiting = "SELECT count(*) FROM pg_stat_activity \
                    WHERE datname = current_database() AND wait_event_type = 'Lock'";
    let wait = async {
        while sqlx::query_scalar::<_, i64>(waiting).fetch_one(pool).await.unwrap() < 2 {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), wait)
        .await
        .expect("both invitations wait");
}

#[tokio::test]
async fn an_open_invitation_takes_the_place_of_a_person() {
    let Some(shared) = test_pool().await else { return };
    let kit = Kit::new(shared).await;
    let open = kit.invite(asked(ANN)).await.unwrap();
    sqlx::query(
        "INSERT INTO companies.accountants (company_id, user_id) \
         SELECT $1, gen_random_uuid()::text FROM generate_series(1, $2)",
    )
    .bind(&kit.company)
    .bind(MAX_PEOPLE_PER_COMPANY - 2)
    .execute(&kit.pool)
    .await
    .unwrap();
    let full = word(kit.invite(asked("bob@mail.example")).await);
    assert_eq!(full, (Status::Conflict, COMPANY_FULL.into()));
    let user = uuid(&kit.pool).await;
    let added = kit.svc.add_buyer(&kit.company, &user).await.unwrap_err();
    assert_eq!(added.status, Status::Conflict);
    kit.invite(asked(ANN)).await.expect("the open one is made over");
    kit.svc.withdraw(&kit.boss, &kit.company, &open.id).await.unwrap();
    assert!(kit.svc.add_buyer(&kit.company, &user).await.unwrap());
    kit.done().await;
}

/// Nothing is asked of the database, which cannot be reached.
#[tokio::test]
async fn what_breaks_the_rules_and_a_shop_without_an_address_are_refused_first() {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(250))
        .connect_lazy("postgres://gamebackend:gamebackend@127.0.0.1:1/gamebackend?sslmode=disable")
        .unwrap();
    let svc = Service::new(pool);
    let id = "00000000-0000-4000-8000-000000000001";
    let limit = |amount, currency: &str| {
        Some(OrderLimit {
            amount,
            currency: currency.into(),
        })
    };
    let with = |set: &dyn Fn(&mut Asked)| {
        let mut one = asked(ANN);
        set(&mut one);
        one
    };
    for bad in [
        with(&|a| a.name = None),
        with(&|a| a.name = Some(" ".into())),
        with(&|a| a.name = Some("A\nB".into())),
        with(&|a| a.email = None),
        with(&|a| a.email = Some("ann".into())),
        with(&|a| a.email = Some("a@b.example, c@d.example".into())),
        with(&|a| a.email = Some("a@b.example\nBcc: c@d.example".into())),
        with(&|a| a.role = None),
        with(&|a| a.order_limit = limit(0, "PLN")),
        with(&|a| a.order_limit = limit(MAX_ORDER_LIMIT + 1, "PLN")),
        with(&|a| a.order_limit = limit(5, "pln")),
        with(&|a| (a.role, a.order_limit) = (Some(CompanyRole::Manager), limit(5, "PLN"))),
    ] {
        let answer = svc.invite(id, id, bad.clone()).await.unwrap_err();
        assert_eq!(answer.status, Status::Invalid, "{bad:?}");
    }
    let off = word(svc.invite(id, id, asked(ANN)).await);
    assert_eq!(off, (Status::Conflict, INVITATIONS_OFF.into()));
}
