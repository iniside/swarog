//! The module over the test database and a scripted `accounts`, shared by the tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use accountsapi::{Contacts, Directory, UserContact, UserSummary};
use async_trait::async_trait;
use companiesapi::{Buyer, CompanyAddress};
use lifecycle::{Context, Module};
use opsapi::{Error, Identity, Status};
use sqlx::{PgConnection, PgPool};

use crate::invite_mail::Inviting;
use crate::operator::CompanyDraft;
use crate::{tax_number, CompaniesModule, Service};

/// Knows every account but `unknown` under the display name `display_name` and the `contacts` of those that have one,
/// or answers `fails` instead.
#[derive(Default)]
pub(crate) struct FakeAccounts {
    pub(crate) unknown: Mutex<Vec<String>>,
    pub(crate) fails: Mutex<Option<Status>>,
    pub(crate) display_name: Mutex<String>,
    pub(crate) contacts: Mutex<HashMap<String, UserContact>>,
}

#[async_trait]
impl Contacts for FakeAccounts {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        if let Some(status) = *self.fails.lock().unwrap() {
            return Err(Error::new(status, "scripted answer"));
        }
        let known = self.contacts.lock().unwrap().get(&user_id).cloned();
        Ok(known.unwrap_or(UserContact::NoAddress))
    }
}

#[async_trait]
impl Directory for FakeAccounts {
    async fn users_by_id(&self, ids: Vec<String>) -> Result<Vec<UserSummary>, Error> {
        if let Some(status) = *self.fails.lock().unwrap() {
            return Err(Error::new(status, "scripted answer"));
        }
        let unknown = self.unknown.lock().unwrap();
        let known = ids.into_iter().filter(|id| !unknown.contains(id));
        Ok(known
            .map(|user_id| UserSummary {
                user_id,
                display_name: self.display_name.lock().unwrap().clone(),
                ..UserSummary::default()
            })
            .collect())
    }

    async fn find_by_handle(&self, _handle: String) -> Result<Option<UserSummary>, Error> {
        unreachable!("no write asks this")
    }
}

/// The module registered, migrated and wired over `pool`; its service and the accounts it asks.
pub(crate) async fn companies(pool: &PgPool) -> (Arc<Service>, Arc<FakeAccounts>) {
    asyncevents::Plane::new(pool.clone(), testdb::dsn())
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let transport = asyncevents::testing::transport(pool.clone());
    let ctx = Context::with_db_and_transport(pool.clone(), transport.handle());
    let accounts = Arc::new(FakeAccounts::default());
    ctx.registry()
        .provide::<dyn Directory>(accountsapi::directory_rpc::REGISTRY_KEY, accounts.clone());
    ctx.registry()
        .provide::<dyn Contacts>(accountsapi::contacts_rpc::REGISTRY_KEY, accounts.clone());
    let m = CompaniesModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    assert_eq!(ctx.contributions(opsapi::SLOT).len(), 13);
    (m.svc(), accounts)
}

/// The function by which a process from before the roles adds a buyer, as that process writes it at its start.
const OLDER_ADD_BUYER_DDL: &str = r#"
CREATE OR REPLACE FUNCTION companies.add_buyer(p_company text, p_user text, p_cap bigint) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
	PERFORM companies.lock_user(p_user);
	IF EXISTS (SELECT 1 FROM companies.purged_users WHERE user_id = p_user) THEN
		RETURN 'purged';
	END IF;
	IF NOT EXISTS (SELECT 1 FROM companies.companies WHERE id = p_company) THEN
		RETURN 'no company';
	END IF;
	IF EXISTS (SELECT 1 FROM companies.buyers WHERE company_id = p_company AND user_id = p_user) THEN
		RETURN 'there';
	END IF;
	IF (SELECT count(*) FROM companies.buyers WHERE user_id = p_user) >= p_cap THEN
		RETURN 'full';
	END IF;
	INSERT INTO companies.buyers (company_id, user_id) VALUES (p_company, p_user);
	RETURN 'added';
END;
$$;
"#;

/// The database as after the start of an older process beside this one.
pub(crate) async fn older_process(pool: &PgPool) {
    lifecycle::Ddl::new(pool).sql(OLDER_ADD_BUYER_DDL).run().await.unwrap();
}

pub(crate) async fn older_add(conn: &mut PgConnection, company: &str, user: &str) -> String {
    sqlx::query_scalar("SELECT companies.add_buyer($1, $2, 50)")
        .bind(company)
        .bind(user)
        .fetch_one(conn)
        .await
        .unwrap()
}

/// The removal of a buyer in the admin of an older process; how many rows it took.
pub(crate) async fn older_remove(conn: &mut PgConnection, company: &str, user: &str) -> u64 {
    sqlx::query("DELETE FROM companies.buyers WHERE company_id = $1 AND user_id = $2")
        .bind(company)
        .bind(user)
        .execute(conn)
        .await
        .unwrap()
        .rows_affected()
}

pub(crate) async fn add(conn: &mut PgConnection, company: &str, user: &str, role: &str, name: &str) -> String {
    sqlx::query_scalar("SELECT companies.add_person($1, $2, $3, $4, 50, 200)")
        .bind(company)
        .bind(user)
        .bind(role)
        .bind(name)
        .fetch_one(conn)
        .await
        .unwrap()
}

/// `by` is the manager who does it, `None` the operator.
pub(crate) async fn change(
    conn: &mut PgConnection,
    company: &str,
    user: &str,
    role: Option<&str>,
    name: Option<&str>,
    by: Option<&str>,
) -> String {
    sqlx::query_scalar("SELECT companies.change_person($1, $2, $3, $4, $5)")
        .bind(company)
        .bind(user)
        .bind(role)
        .bind(name)
        .bind(by)
        .fetch_one(conn)
        .await
        .unwrap()
}

pub(crate) async fn remove(conn: &mut PgConnection, company: &str, user: &str, by: Option<&str>) -> String {
    sqlx::query_scalar("SELECT companies.remove_person($1, $2, $3)")
        .bind(company)
        .bind(user)
        .bind(by)
        .fetch_one(conn)
        .await
        .unwrap()
}

/// In how many rows of each table of people the account stands: buyers, managers, names and accountants.
pub(crate) async fn rows(pool: &PgPool, user: &str) -> [i64; 4] {
    let (buyers, managers, names, accountants) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM companies.buyers WHERE user_id = $1), \
                (SELECT count(*) FROM companies.managers WHERE user_id = $1), \
                (SELECT count(*) FROM companies.buyer_names WHERE user_id = $1), \
                (SELECT count(*) FROM companies.accountants WHERE user_id = $1)",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .unwrap();
    [buyers, managers, names, accountants]
}

/// Returns once another session waits for a lock of `holder`. Not by `pg_stat_activity`, which shows a transaction
/// the sessions of its first look, so never one that connects later.
pub(crate) async fn someone_waits(holder: &mut PgConnection) {
    let blocked = "SELECT EXISTS (SELECT 1 FROM pg_locks \
                    WHERE NOT granted AND pg_backend_pid() = ANY (pg_blocking_pids(pid)))";
    let wait = async {
        while !sqlx::query_scalar::<_, bool>(blocked)
            .fetch_one(&mut *holder)
            .await
            .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait)
        .await
        .expect("the other writer waits");
}

/// An empty database, its name and a pool over it, for tests that need every quota and event of it to be theirs. The
/// caller ends with [`drop_database`].
pub(crate) async fn own_database(shared: &PgPool) -> (String, PgPool) {
    let database: String = sqlx::query_scalar("SELECT 'companies_test_' || replace(gen_random_uuid()::text, '-', '')")
        .fetch_one(shared)
        .await
        .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
    let options = testdb::dsn()
        .parse::<sqlx::postgres::PgConnectOptions>()
        .unwrap()
        .database(&database);
    let own = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap();
    (database, own)
}

/// No `FORCE`: it may not stop an autovacuum worker in the database, which the server itself does.
pub(crate) async fn drop_database(shared: &PgPool, database: &str, own: PgPool) {
    own.close().await;
    sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
        .unwrap();
}

pub(crate) async fn uuid(pool: &PgPool) -> String {
    sqlx::query_scalar("SELECT gen_random_uuid()::text")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// A right number no company has.
pub(crate) async fn free_number(pool: &PgPool) -> String {
    loop {
        let nine: String = sqlx::query_scalar("SELECT lpad(floor(random() * 1e9)::bigint::text, 9, '0')")
            .fetch_one(pool)
            .await
            .unwrap();
        let digits: Vec<u32> = nine.chars().filter_map(|c| c.to_digit(10)).collect();
        let Some(last) = tax_number::check_digit(&digits) else {
            continue;
        };
        let number = format!("{nine}{last}");
        let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM companies.companies WHERE tax_number = $1)")
            .bind(&number)
            .fetch_one(pool)
            .await
            .unwrap();
        if !taken {
            return number;
        }
    }
}

pub(crate) fn draft(name: &str, tax_number: &str) -> CompanyDraft {
    CompanyDraft {
        name: name.into(),
        tax_number: tax_number.into(),
        address: CompanyAddress {
            line1: "Prosta 1".into(),
            line2: String::new(),
            postal_code: "00-001".into(),
            city: "Warszawa".into(),
            country: "PL".into(),
        },
        active: true,
    }
}

/// A company that is on; its id.
pub(crate) async fn plant(pool: &PgPool, svc: &Service, name: &str) -> String {
    let number = free_number(pool).await;
    svc.create_company(draft(name, &number)).await.unwrap()
}

/// The ids of the companies the user is told they may buy for.
pub(crate) async fn mine(svc: &Service, user: &str) -> Vec<String> {
    let mine = svc.my_companies(Identity::user(user.to_string())).await.unwrap();
    mine.items.into_iter().map(|company| company.id).collect()
}

pub(crate) async fn forget(pool: &PgPool, companies: &[&str], users: &[&str]) {
    for (sql, ids) in [
        ("DELETE FROM companies.buyers WHERE company_id = ANY ($1)", companies),
        (
            "DELETE FROM companies.accountants WHERE company_id = ANY ($1)",
            companies,
        ),
        ("DELETE FROM companies.companies WHERE id = ANY ($1)", companies),
        ("DELETE FROM companies.purged_users WHERE user_id = ANY ($1)", users),
    ] {
        sqlx::query(sql).bind(ids).execute(pool).await.unwrap();
    }
}

/// Another process of the shop, over the database of [`companies`].
pub(crate) fn process(pool: &PgPool, accounts: &Arc<FakeAccounts>, shop: Option<&str>, per_hour: i32) -> Service {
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

/// A new account that is in the company; its id.
pub(crate) async fn person(pool: &PgPool, company: &str, role: &str) -> String {
    let user = uuid(pool).await;
    let mut conn = pool.acquire().await.unwrap();
    assert_eq!(add(&mut conn, company, &user, role, "").await, "added");
    user
}
