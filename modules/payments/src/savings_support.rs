//! Savings over the test database, a pretended provider that can lose what goes to it, and a scripted `accounts`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use bus::Bus;
use opsapi::{Error, Identity};
use paymentsapi::{Methods, Saving, StartedSaving};
use serde_json::json;
use sqlx::PgPool;

use super::Savings;
use crate::border::*;
use crate::methods::forget_person;
use crate::pretended::Pretended;
use crate::registry::tests::{account, kek, set, KEK_A};
use crate::registry::{Kind, NoAccount, Registry, SecretField};
use crate::removals::Removals;
use crate::schedules::Scheduling;
use crate::secrets::{save_secrets, Saved, SealedSet, OPEN_ELSEWHERE_SQL};
use crate::settings::save_setting;
use crate::test_support::{migrated, unique};

pub(crate) const BACK: &str = "https://shop.test/account?tab=cards#/cards";

/// What becomes of one start of a saving, or one removal, on its way.
#[derive(Clone, Copy)]
pub(crate) enum Fate {
    AnswerLost,
    RequestLost,
    Refused,
}

pub(crate) struct Between {
    inner: Arc<dyn PaymentProvider>,
    pub(crate) starts: Mutex<Vec<SavingRequest>>,
    pub(crate) fates: Mutex<VecDeque<Fate>>,
    /// What was asked to be removed, by its reference.
    pub(crate) removals: Mutex<Vec<String>>,
    /// Answers no question how a saving stands and removes nothing.
    pub(crate) away: AtomicBool,
}

impl Between {
    async fn removal<T>(
        &self,
        reference: &str,
        done: impl Future<Output = Result<T, ProviderError>>,
    ) -> Result<T, ProviderError> {
        if self.away.load(Ordering::SeqCst) {
            return Err(ProviderError::NotSent("away".into()));
        }
        self.removals.lock().unwrap().push(reference.to_owned());
        let fate = self.fates.lock().unwrap().pop_front();
        match fate {
            None => done.await,
            Some(Fate::AnswerLost) => {
                done.await?;
                Err(ProviderError::Unclear("lost on its way back".into()))
            }
            Some(Fate::RequestLost) => Err(ProviderError::Unclear("lost on its way".into())),
            Some(Fate::Refused) => Err(ProviderError::Refused("not like this".into())),
        }
    }
}

#[async_trait]
impl PaymentProvider for Between {
    async fn start_saving(&self, request: &SavingRequest) -> Result<SavingPage, ProviderError> {
        self.starts.lock().unwrap().push(request.clone());
        let fate = self.fates.lock().unwrap().pop_front();
        match fate {
            None => self.inner.start_saving(request).await,
            Some(Fate::AnswerLost) => {
                self.inner.start_saving(request).await?;
                Err(ProviderError::Unclear("lost on its way back".into()))
            }
            Some(Fate::RequestLost) => Err(ProviderError::Unclear("lost on its way".into())),
            Some(Fate::Refused) => Err(ProviderError::Refused("not like this".into())),
        }
    }
    async fn saving_state(&self, saving_ref: &str) -> Result<SavingState, ProviderError> {
        if self.away.load(Ordering::SeqCst) {
            return Err(ProviderError::NotSent("away".into()));
        }
        self.inner.saving_state(saving_ref).await
    }
    async fn charge(&self, _: &ChargeRequest) -> Result<HeldCharge, ProviderError> {
        unreachable!()
    }
    async fn find_charge(&self, _: &ChargeQuery) -> Result<Option<HeldCharge>, ProviderError> {
        unreachable!()
    }
    async fn cancel_charge(&self, _: &str) -> Result<HeldCharge, ProviderError> {
        unreachable!()
    }
    async fn refund(&self, _: &RefundRequest) -> Result<HeldRefund, ProviderError> {
        unreachable!()
    }
    async fn refunds_of(&self, _: &str) -> Result<Vec<HeldRefund>, ProviderError> {
        unreachable!()
    }
    async fn disputes_of(&self, _: &str) -> Result<Vec<HeldDispute>, ProviderError> {
        unreachable!()
    }
    async fn remove_method(&self, method_ref: &str) -> Result<(), ProviderError> {
        self.removal(method_ref, self.inner.remove_method(method_ref)).await
    }
    async fn holds_customer(&self, customer_ref: &str) -> Result<bool, ProviderError> {
        self.inner.holds_customer(customer_ref).await
    }
    async fn remove_customer(&self, customer_ref: &str) -> Result<(), ProviderError> {
        self.removal(customer_ref, self.inner.remove_customer(customer_ref))
            .await
    }
    /// The search finds nothing.
    async fn remove_lost_customer(&self, saving_id: &str) -> Result<bool, ProviderError> {
        self.removal(&format!("lost/{saving_id}"), async { Ok(false) }).await
    }
    fn read_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<WebhookEvent>, ProviderError> {
        unreachable!()
    }
}

struct BetweenKind {
    name: &'static str,
    provider: Arc<Between>,
}

#[async_trait]
impl Kind for BetweenKind {
    fn name(&self) -> &'static str {
        self.name
    }
    fn label(&self) -> &'static str {
        "Between"
    }
    fn pretended(&self) -> bool {
        true
    }
    fn secrets(&self) -> &'static [SecretField] {
        &[SecretField {
            name: "key",
            label: "Key",
            help: "help",
        }]
    }
    async fn account_of(&self, _: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        unreachable!()
    }
    fn connect(&self, _: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        Some(self.provider.clone())
    }
}

/// Knows everybody as somebody who may save a method, but those in `others`.
#[derive(Default)]
pub(crate) struct Accounts {
    pub(crate) others: Mutex<HashMap<String, Result<UserContact, Error>>>,
}

pub(crate) fn contact(verified: bool, guest: Option<bool>) -> UserContact {
    UserContact::Address {
        email: "a@shop.test".into(),
        verified,
        language: "pl".into(),
        guest,
    }
}

#[async_trait]
impl Contacts for Accounts {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        let other = self.others.lock().unwrap().get(&user_id).cloned();
        other.unwrap_or_else(|| Ok(contact(true, Some(false))))
    }
}

pub(crate) struct World {
    pub(crate) pool: PgPool,
    pub(crate) savings: Arc<Savings>,
    pub(crate) provider: Arc<Between>,
    pub(crate) accounts: Arc<Accounts>,
    pub(crate) name: &'static str,
    /// Somebody new.
    pub(crate) user: String,
}

/// The savings with one provider of a name of its own, armed for the test account `a`.
pub(crate) async fn world(pool: &PgPool) -> World {
    world_of(pool, Arc::new(Pretended::new(pool.clone(), "sixteen-letters!"))).await
}

/// [`world`] with the provider `inner`.
pub(crate) async fn world_of(pool: &PgPool, inner: Arc<dyn PaymentProvider>) -> World {
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
    plane.migrate().await.unwrap();
    migrated(pool).await;
    let name: &'static str = Box::leak(unique(pool).await.into_boxed_str());
    let provider = Arc::new(Between {
        inner,
        starts: Mutex::default(),
        fates: Mutex::default(),
        removals: Mutex::default(),
        away: AtomicBool::new(false),
    });
    let registry = Registry {
        kinds: vec![Arc::new(BetweenKind {
            name,
            provider: provider.clone(),
        })],
        current_setting: unique(pool).await,
        origins_setting: unique(pool).await,
        zone_setting: unique(pool).await,
        ..Registry::built_in(pool.clone(), Some(kek(KEK_A)))
    };
    for (setting, value) in [
        (&registry.current_setting, json!(name)),
        (&registry.origins_setting, json!(["https://shop.test"])),
    ] {
        assert!(save_setting(pool, setting, &value, None, "ann").await.unwrap());
    }
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = Arc::new(Bus::with_transport(transport.handle()));
    let savings = Arc::new(Savings::new(Arc::new(registry), bus));
    let accounts = Arc::new(Accounts::default());
    savings.set_contacts(accounts.clone());
    let world = World {
        pool: pool.clone(),
        savings,
        provider,
        accounts,
        name,
        user: unique(pool).await,
    };
    assert_eq!(world.save_key("a", None).await, Saved::Done);
    world
}

impl World {
    pub(crate) fn scheduling(&self) -> Scheduling {
        Scheduling::new(self.savings.registry.clone(), self.savings.bus.clone())
    }

    pub(crate) fn registry(&self) -> Arc<Registry> {
        self.savings.registry.clone()
    }

    /// Enters a key of the test account `id` over the version `seen`.
    pub(crate) async fn save_key(&self, id: &str, seen: Option<i64>) -> Saved {
        let set = set(account(id, Mode::Test), &["key"]);
        save_secrets(
            &self.pool,
            &kek(KEK_A),
            self.name,
            &set,
            seen,
            "ann",
            OPEN_ELSEWHERE_SQL,
        )
        .await
        .unwrap()
    }

    pub(crate) async fn start_with(&self, user: &str, version: &str, back: &str) -> Result<StartedSaving, Error> {
        let who = Identity::user(user);
        self.savings
            .start_saving(who, version.into(), "pl".into(), back.into())
            .await
    }

    pub(crate) async fn start(&self) -> Result<StartedSaving, Error> {
        let version = self.savings.saving_consent("pl".into()).await.unwrap().version;
        self.start_with(&self.user, &version, BACK).await
    }

    /// What the person does on the page of the provider; where they are sent then.
    pub(crate) async fn finish(&self, started: &StartedSaving, end: &str) -> String {
        let card = (end == "saved").then_some("good");
        sqlx::query_scalar("SELECT payments.fake_finish_saving($1, $2, $3)->>'return_url'")
            .bind(started.url.rsplit('/').next().unwrap())
            .bind(end)
            .bind(card)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    pub(crate) async fn read(&self, saving: &str) -> Result<Saving, Error> {
        self.savings
            .saving(Identity::user(self.user.as_str()), saving.into())
            .await
    }

    /// Makes every saving of the person that many hours older and due.
    pub(crate) async fn later(&self, hours: i32) {
        let older =
            "UPDATE payments.savings SET created_at = created_at - make_interval(hours => $2), next_ask_at = now() \
                      WHERE user_id = $1";
        let older = sqlx::query(older).bind(&self.user).bind(hours);
        older.execute(&self.pool).await.unwrap();
    }

    pub(crate) fn provider_is_away(&self, away: bool) {
        self.provider.away.store(away, Ordering::SeqCst);
    }

    /// Has the job ask `times` times, each time as soon as something is due.
    pub(crate) async fn ask(&self, times: usize) {
        for _ in 0..times {
            self.later(0).await;
            self.savings.ask_due().await.unwrap();
        }
    }

    /// Has the job of the removals ask once for what waits, as soon as it is due.
    pub(crate) async fn remove(&self) {
        let due = "UPDATE payments.removal_tries SET next_try_at = now() WHERE id IN \
                   (SELECT id FROM payments.methods WHERE user_id = $1 \
                    UNION SELECT id FROM payments.customers WHERE user_id = $1)";
        sqlx::query(due).bind(&self.user).execute(&self.pool).await.unwrap();
        let registry = self.savings.registry.clone();
        Removals { registry }.remove_due().await.unwrap();
    }

    /// The state of the person's customer record.
    pub(crate) async fn customer(&self) -> String {
        sqlx::query_scalar("SELECT state FROM payments.customers WHERE user_id = $1")
            .bind(&self.user)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Saves a card; the id of the method.
    pub(crate) async fn save(&self) -> String {
        let started = self.start().await.unwrap();
        self.finish(&started, "saved").await;
        self.read(&started.saving_id).await.unwrap().method.unwrap().id
    }

    /// The states of the person's savings, the oldest first.
    pub(crate) async fn states(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT state FROM payments.savings WHERE user_id = $1 ORDER BY created_at")
            .bind(&self.user)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// The person's methods as they are kept: state and last four digits.
    pub(crate) async fn methods(&self) -> Vec<(String, Option<String>)> {
        sqlx::query_as("SELECT state, last_four FROM payments.methods WHERE user_id = $1")
            .bind(&self.user)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// Which savings were sent to the provider without a customer, each of which makes one there.
    pub(crate) fn founders(&self) -> Vec<String> {
        let starts = self.provider.starts.lock().unwrap();
        let mut ids: Vec<String> = starts
            .iter()
            .filter(|s| s.customer_ref.is_none())
            .map(|s| s.saving_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    pub(crate) async fn delete_person(&self) {
        let mut tx = self.pool.begin().await.unwrap();
        forget_person(&mut tx, &self.savings.bus, &self.user).await.unwrap();
        tx.commit().await.unwrap();
    }
}
