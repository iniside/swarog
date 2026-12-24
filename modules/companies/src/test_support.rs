//! The module over the test database and a scripted `accounts`, shared by the tests.

use std::sync::{Arc, Mutex};

use accountsapi::{Directory, UserSummary};
use async_trait::async_trait;
use companiesapi::{Buyer, CompanyAddress};
use lifecycle::{Context, Module};
use opsapi::{Error, Identity, Status};
use sqlx::PgPool;

use crate::operator::CompanyDraft;
use crate::{tax_number, CompaniesModule, Service};

/// Knows every account but `unknown`, or answers `fails` instead.
#[derive(Default)]
pub(crate) struct FakeAccounts {
    pub(crate) unknown: Mutex<Vec<String>>,
    pub(crate) fails: Mutex<Option<Status>>,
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
    let m = CompaniesModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    m.init(&ctx).unwrap();
    assert_eq!(ctx.contributions(opsapi::SLOT).len(), 1);
    (m.svc(), accounts)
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
        ("DELETE FROM companies.companies WHERE id = ANY ($1)", companies),
        ("DELETE FROM companies.purged_users WHERE user_id = ANY ($1)", users),
    ] {
        sqlx::query(sql).bind(ids).execute(pool).await.unwrap();
    }
}
