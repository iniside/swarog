//! Charges over the test database at a pretended provider that can lose, refuse or hold what goes to it.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bus::Bus;
use opsapi::Error;
use paymentsapi::{CancelAnswer, Charge, ChargeAnswer, ChargeState as Stands, Charges, NewCharge};
use sqlx::PgPool;
use tokio::sync::Notify;

use super::Charging;
use crate::border::*;
use crate::facts::{self, Facts, Taking};
use crate::pages::Paging;
use crate::pretended::{Card, Pretended};
use crate::purge::purge_user;
use crate::registry::tests::{account, kek, set, KEK_A};
use crate::registry::{Kind, NoAccount, Registry, SecretField};
use crate::secrets::{save_secrets, Saved, SealedSet, OPEN_ELSEWHERE_SQL};
use crate::test_support::{migrated, unique};

/// What becomes of one request to charge or to cancel, on its way.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Fate {
    RequestLost,
    Refused,
    /// A refund is refused because an earlier request has made it just now.
    MadeBefore,
    /// A dispute is opened just before a refund arrives, so it is refused.
    Disputed,
    /// A refund is taken on and not decided.
    Pending,
    NotSent,
    Stuck,
    /// It worked, and the answer is lost on its way back.
    AnswerLost,
}

impl Fate {
    fn error(self) -> ProviderError {
        match self {
            Fate::RequestLost | Fate::AnswerLost => ProviderError::Unclear("lost on its way".into()),
            Fate::Refused | Fate::MadeBefore | Fate::Disputed | Fate::Pending => {
                ProviderError::Refused("not like this".into())
            }
            Fate::NotSent => ProviderError::NotSent("too many at once".into()),
            Fate::Stuck => ProviderError::Stuck("an outage".into()),
        }
    }
}

pub(crate) struct Between {
    pub(crate) fake: Pretended,
    pub(crate) sent: Mutex<Vec<ChargeRequest>>,
    pub(crate) fates: Mutex<VecDeque<Fate>>,
    pub(crate) cancel_fates: Mutex<VecDeque<Fate>>,
    pub(crate) find_fates: Mutex<VecDeque<Fate>>,
    pub(crate) refund_fates: Mutex<VecDeque<Fate>>,
    /// The ids of the refunds that were asked for, once per request.
    pub(crate) refunds_sent: Mutex<Vec<String>>,
    pub(crate) pages_sent: Mutex<Vec<PayPageRequest>>,
    pub(crate) page_fates: Mutex<VecDeque<Fate>>,
    /// Has no payment pages.
    pub(crate) no_pages: AtomicBool,
    /// Answers no lookup.
    pub(crate) away: AtomicBool,
    /// Holds the answer to a charge until `answer`, and tells `made` before.
    pub(crate) holds: AtomicBool,
    /// Holds a lookup of a charge in the same way before it is answered, or the next one of refunds.
    pub(crate) holds_find: AtomicBool,
    pub(crate) made: Notify,
    pub(crate) answer: Notify,
}

#[async_trait]
impl PaymentProvider for Between {
    async fn charge(&self, request: &ChargeRequest) -> Result<HeldCharge, ProviderError> {
        self.sent.lock().unwrap().push(request.clone());
        let fate = self.fates.lock().unwrap().pop_front();
        if let Some(fate) = fate {
            return Err(fate.error());
        }
        let answer = self.fake.charge(request).await;
        if self.holds.load(Ordering::SeqCst) {
            self.made.notify_one();
            self.answer.notified().await;
        }
        answer
    }
    async fn find_charge(&self, query: &ChargeQuery) -> Result<Option<HeldCharge>, ProviderError> {
        if self.holds_find.load(Ordering::SeqCst) {
            self.made.notify_one();
            self.answer.notified().await;
        }
        if self.away.load(Ordering::SeqCst) {
            return Err(ProviderError::NotSent("away".into()));
        }
        let fate = self.find_fates.lock().unwrap().pop_front();
        if let Some(fate) = fate {
            return Err(fate.error());
        }
        self.fake.find_charge(query).await
    }
    async fn cancel_charge(&self, payment_ref: &str) -> Result<HeldCharge, ProviderError> {
        let fate = self.cancel_fates.lock().unwrap().pop_front();
        match fate {
            Some(fate) => Err(fate.error()),
            None => self.fake.cancel_charge(payment_ref).await,
        }
    }
    async fn start_saving(&self, _: &SavingRequest) -> Result<SavingPage, ProviderError> {
        unreachable!()
    }
    async fn saving_state(&self, _: &str) -> Result<SavingState, ProviderError> {
        unreachable!()
    }
    async fn refund(&self, request: &RefundRequest) -> Result<HeldRefund, ProviderError> {
        self.refunds_sent.lock().unwrap().push(request.refund_id.clone());
        let fate = self.refund_fates.lock().unwrap().pop_front();
        if let Some(fate) = fate {
            match fate {
                Fate::MadeBefore => drop(self.fake.refund(request).await?),
                Fate::Disputed => {
                    self.fake.open_dispute(&request.payment_ref, 100).await;
                    return self.fake.refund(request).await;
                }
                Fate::Pending => {
                    let made = self.fake.refund(request).await?;
                    return Ok(self.fake.move_refund(&made.refund_ref, RefundState::Pending).await);
                }
                _ => {}
            }
            return Err(fate.error());
        }
        let answer = self.fake.refund(request).await;
        if self.holds.load(Ordering::SeqCst) {
            self.made.notify_one();
            self.answer.notified().await;
        }
        answer
    }
    async fn refunds_of(&self, payment_ref: &str) -> Result<Vec<HeldRefund>, ProviderError> {
        if self.away.load(Ordering::SeqCst) {
            return Err(ProviderError::NotSent("away".into()));
        }
        let held = self.fake.refunds_of(payment_ref).await;
        if self.holds_find.swap(false, Ordering::SeqCst) {
            self.made.notify_one();
            self.answer.notified().await;
        }
        held
    }
    async fn disputes_of(&self, payment_ref: &str) -> Result<Vec<HeldDispute>, ProviderError> {
        self.fake.disputes_of(payment_ref).await
    }
    fn offers_pages(&self) -> bool {
        !self.no_pages.load(Ordering::SeqCst)
    }
    async fn open_page(&self, request: &PayPageRequest) -> Result<OpenedPage, ProviderError> {
        self.pages_sent.lock().unwrap().push(request.clone());
        let fate = self.page_fates.lock().unwrap().pop_front();
        if let Some(fate) = fate {
            if matches!(fate, Fate::AnswerLost) {
                self.fake.open_page(request).await?;
            }
            return Err(fate.error());
        }
        let answer = self.fake.open_page(request).await;
        if self.holds.load(Ordering::SeqCst) {
            self.made.notify_one();
            self.answer.notified().await;
        }
        answer
    }
    async fn page_state(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        match self.away.load(Ordering::SeqCst) {
            true => Err(ProviderError::NotSent("away".into())),
            false => self.fake.page_state(page_ref).await,
        }
    }
    async fn close_page(&self, page_ref: &str) -> Result<PayPageState, ProviderError> {
        match self.away.load(Ordering::SeqCst) {
            true => Err(ProviderError::NotSent("away".into())),
            false => self.fake.close_page(page_ref).await,
        }
    }
    async fn remove_method(&self, _: &str) -> Result<(), ProviderError> {
        unreachable!()
    }
    async fn remove_customer(&self, _: &str) -> Result<(), ProviderError> {
        unreachable!()
    }
    async fn holds_customer(&self, _: &str) -> Result<bool, ProviderError> {
        unreachable!()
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

pub(crate) struct World {
    pub(crate) pool: PgPool,
    pub(crate) charging: Arc<Charging>,
    pub(crate) provider: Arc<Between>,
    pub(crate) name: &'static str,
    /// Somebody new, with one saved card.
    pub(crate) user: String,
    pub(crate) method: String,
}

/// The charges of one provider of a name of its own, armed for the test account `a`.
pub(crate) async fn world(pool: &PgPool, card: Card) -> World {
    let plane = asyncevents::Plane::new(pool.clone(), testdb::dsn()).unwrap();
    plane.migrate().await.unwrap();
    migrated(pool).await;
    let name: &'static str = Box::leak(unique(pool).await.into_boxed_str());
    let provider = Arc::new(Between {
        fake: Pretended::new(pool.clone(), "sixteen-letters!"),
        sent: Mutex::default(),
        fates: Mutex::default(),
        cancel_fates: Mutex::default(),
        find_fates: Mutex::default(),
        refund_fates: Mutex::default(),
        refunds_sent: Mutex::default(),
        pages_sent: Mutex::default(),
        page_fates: Mutex::default(),
        no_pages: AtomicBool::new(false),
        away: AtomicBool::new(false),
        holds: AtomicBool::new(false),
        holds_find: AtomicBool::new(false),
        made: Notify::new(),
        answer: Notify::new(),
    });
    let mut world = World {
        pool: pool.clone(),
        charging: charging(pool, name, &provider),
        provider,
        name,
        user: unique(pool).await,
        method: String::new(),
    };
    assert_eq!(world.save_key("a", None).await, Saved::Done);
    world.method = world.save_card(card).await;
    world
}

/// The charges as one process keeps them.
fn charging(pool: &PgPool, name: &'static str, provider: &Arc<Between>) -> Arc<Charging> {
    let registry = Registry {
        kinds: vec![Arc::new(BetweenKind {
            name,
            provider: provider.clone(),
        })],
        current_setting: format!("{name}/current"),
        origins_setting: format!("{name}/origins"),
        ..Registry::built_in(pool.clone(), Some(kek(KEK_A)))
    };
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = Arc::new(Bus::with_transport(transport.handle()));
    Arc::new(Charging::new(Arc::new(registry), bus))
}

impl World {
    /// Another process, or this one after a restart.
    pub(crate) fn another(&self) -> Arc<Charging> {
        charging(&self.pool, self.name, &self.provider)
    }

    /// The payment pages of the same process.
    pub(crate) fn paging(&self) -> Arc<Paging> {
        Arc::new(Paging::new(self.charging.registry.clone(), self.charging.bus.clone()))
    }

    /// Enters a key of the test account `id` over the version `seen`.
    pub(crate) async fn save_key(&self, id: &str, seen: Option<i64>) -> Saved {
        let set = set(account(id, Mode::Test), &["key"]);
        let kek = kek(KEK_A);
        save_secrets(&self.pool, &kek, self.name, &set, seen, "ann", OPEN_ELSEWHERE_SQL)
            .await
            .unwrap()
    }

    /// Saves a card of the person, here and at the provider; the id of the method.
    pub(crate) async fn save_card(&self, card: Card) -> String {
        sqlx::query_scalar(
            "WITH customer AS (INSERT INTO payments.fake_customers DEFAULT VALUES RETURNING ref), \
                  saved AS (INSERT INTO payments.fake_methods (ref, customer_ref, card) \
                            SELECT 'ppm_' || gen_random_uuid(), ref, $3 FROM customer RETURNING *) \
             INSERT INTO payments.methods (user_id, customer_id, saving_id, provider, account, mode, customer_ref, \
                                           method_ref, expiry_month, expiry_year, state) \
             SELECT $1, 'c', 's', $2, 'a', 'test', customer_ref, ref, expiry_month, expiry_year, 'active' FROM saved \
             RETURNING id",
        )
        .bind(&self.user)
        .bind(self.name)
        .bind(card.word())
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    /// A charge of 12.99 with the person's first card.
    pub(crate) fn new_charge(&self, key: &str) -> NewCharge {
        NewCharge {
            caller: self.name.into(),
            key: key.into(),
            user_id: self.user.clone(),
            method_id: self.method.clone(),
            amount: 1299,
            currency: "PLN".into(),
            statement: "SHOP 1".into(),
        }
    }

    pub(crate) async fn ask(&self, charge: NewCharge) -> Result<ChargeAnswer, Error> {
        self.charging.charge(charge).await
    }

    /// Makes a charge that was not there.
    pub(crate) async fn charge(&self, key: &str) -> Charge {
        match self.ask(self.new_charge(key)).await.unwrap() {
            ChargeAnswer::Charge(charge) => {
                assert_eq!((charge.state, &charge.payment_ref), (Stands::Waiting, &None));
                charge
            }
            other => panic!("{other:?}"),
        }
    }

    pub(crate) async fn read(&self, key: &str) -> Charge {
        let read = self.charging.charge_by_key(self.name.into(), key.into()).await;
        read.unwrap().expect("a charge under the key")
    }

    pub(crate) async fn state(&self, key: &str) -> Stands {
        self.read(key).await.state
    }

    /// Takes every charge that is due as far as it goes.
    pub(crate) async fn run(&self) {
        while self.charging.next().await.unwrap() {}
    }

    /// Makes every charge of the person that many hours older and due, whoever has claimed it, and its keys at the
    /// provider older too.
    pub(crate) async fn later(&self, hours: i32) {
        let older = "UPDATE payments.charges SET created_at = created_at - make_interval(hours => $2), \
                            first_sent_at = first_sent_at - make_interval(hours => $2), \
                            cancel_asked_at = cancel_asked_at - make_interval(hours => $2), next_at = now(), \
                            leased_until = '-infinity' WHERE user_id = $1";
        let older = sqlx::query(older).bind(&self.user).bind(hours);
        older.execute(&self.pool).await.unwrap();
        let forgotten = "UPDATE payments.fake_keys SET made_at = made_at - make_interval(hours => $2) \
                          WHERE key IN (SELECT 'charge/' || id FROM payments.charges WHERE user_id = $1)";
        let forgotten = sqlx::query(forgotten).bind(&self.user).bind(hours);
        forgotten.execute(&self.pool).await.unwrap();
    }

    /// Later by nothing, and everything taken as far as it goes.
    pub(crate) async fn run_again(&self) {
        self.later(0).await;
        self.run().await;
    }

    pub(crate) async fn attention(&self, key: &str) -> Option<String> {
        sqlx::query_scalar("SELECT attention FROM payments.charges WHERE caller = $1 AND key = $2")
            .bind(self.name)
            .bind(key)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Keeps a webhook of the payment, as it is received.
    pub(crate) async fn webhook(&self, held: &HeldCharge) {
        let event = WebhookEvent {
            event_id: unique(&self.pool).await,
            fact: WebhookFact::Charge(held.clone()),
        };
        let kept = facts::keep(&self.pool, self.name, &account("a", Mode::Test), &event).await;
        assert!(kept.unwrap());
    }

    /// Gives every fact that is not done; how many still wait.
    pub(crate) async fn give_facts(&self) -> i64 {
        sqlx::query("UPDATE payments.webhook_facts SET next_attempt_at = now() WHERE provider = $1")
            .bind(self.name)
            .execute(&self.pool)
            .await
            .unwrap();
        let bus = self.charging.bus.clone();
        let facts = Facts {
            pool: self.pool.clone(),
            providers: vec![self.name],
            taking: Arc::new(Taking { bus }),
        };
        facts.work_off(10).await.unwrap();
        sqlx::query_scalar("SELECT count(*) FROM payments.webhook_facts WHERE provider = $1 AND done_at IS NULL")
            .bind(self.name)
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }

    /// Pays the charge at the provider without an answer here.
    pub(crate) async fn pay_there(&self, charge: &Charge) -> HeldCharge {
        let (customer_ref, method_ref) =
            sqlx::query_as("SELECT customer_ref, method_ref FROM payments.charges WHERE id = $1")
                .bind(&charge.id)
                .fetch_one(&self.pool)
                .await
                .unwrap();
        let request = ChargeRequest {
            charge_id: charge.id.clone(),
            customer_ref,
            method_ref,
            amount: charge.amount,
            currency: charge.currency.clone(),
            statement: "SHOP 1".into(),
        };
        self.provider.fake.charge(&request).await.unwrap()
    }

    /// How often each charge was sent, by the ids of the requests.
    pub(crate) fn sent(&self) -> Vec<String> {
        let sent = self.provider.sent.lock().unwrap();
        sent.iter().map(|request| request.charge_id.clone()).collect()
    }

    /// The states of the payments the provider holds with the mark of the charge.
    pub(crate) async fn payments(&self, charge: &Charge) -> Vec<String> {
        sqlx::query_scalar("SELECT state FROM payments.fake_payments WHERE charge_id = $1 ORDER BY created_at")
            .bind(&charge.id)
            .fetch_all(&self.pool)
            .await
            .unwrap()
    }

    /// Cancels the charge under the key: whether that is certain, and how the charge stands.
    pub(crate) async fn cancel(&self, key: &str) -> (bool, Stands) {
        match self.charging.cancel_charge(self.name.into(), key.into()).await.unwrap() {
            CancelAnswer::Ended(charge) => (true, charge.state),
            CancelAnswer::Asked(charge) => (false, charge.state),
            CancelAnswer::NoSuchCharge => panic!("no charge under {key}"),
        }
    }

    /// Takes the first card out of use, as the person does.
    pub(crate) async fn remove_method(&self) {
        sqlx::query("SELECT payments.take_out($1, $2)")
            .bind(&self.user)
            .bind(&self.method)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    pub(crate) async fn delete_person(&self) {
        let mut tx = self.pool.begin().await.unwrap();
        purge_user(&mut tx, &self.user).await.unwrap();
        tx.commit().await.unwrap();
    }
}
