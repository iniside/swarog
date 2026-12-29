use serde_json::json;
use testdb::test_pool;

use super::*;
use crate::border::*;
use crate::payouts::tests::Book;
use crate::secrets::{save_secrets, Saved};
use crate::settings::save_setting;
use crate::test_support::{migrated, unique};
use crate::SECRETS_KEK_ENV;

pub(crate) const KEK_A: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
pub(crate) const KEK_B: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";

pub(crate) fn kek(raw: &str) -> Kek {
    Kek::parse(SECRETS_KEK_ENV, raw).unwrap()
}

/// A provider that can be connected. Its key reads `<account>/<mode>/<anything>`.
pub(crate) struct Acquirer {
    pub name: &'static str,
    pub pretended: bool,
    /// The payouts it tells of.
    pub book: Arc<Book>,
}

#[async_trait]
impl Kind for Acquirer {
    fn name(&self) -> &'static str {
        self.name
    }

    fn label(&self) -> &'static str {
        "Acquirer"
    }

    fn pretended(&self) -> bool {
        self.pretended
    }

    fn secrets(&self) -> &'static [SecretField] {
        const HELP: &str = "help";
        &[
            SecretField {
                name: "key",
                label: "Key",
                help: HELP,
            },
            SecretField {
                name: "hook",
                label: "Hook",
                help: HELP,
            },
        ]
    }

    async fn account_of(&self, secrets: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        let parts: Vec<&str> = secrets["key"].split('/').collect();
        let mode = match parts.get(1) {
            Some(&"test") => Mode::Test,
            Some(&"live") => Mode::Live,
            Some(&"away") => return Err(NoAccount::Unavailable("no answer".into())),
            _ => {
                return Err(NoAccount::Refused {
                    field: "key",
                    why: "not a key".into(),
                })
            }
        };
        let id = parts[0].to_owned();
        Ok(ProviderAccount { id, mode })
    }

    fn connect(&self, set: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        Some(Arc::new(Teller {
            hook: set.secrets["hook"].clone(),
            book: self.book.clone(),
        }))
    }
}

/// The header [`Teller`] looks for its secret in.
pub(crate) const HOOK_HEADER: &str = "x-hook";

/// A webhook of [`Teller`]: the event as it will be read.
pub(crate) fn told(event_id: &str, fact: &WebhookFact) -> Vec<u8> {
    serde_json::to_vec(&json!({"event_id": event_id, "fact": fact})).unwrap()
}

/// Answers for a payment by its reference: `marked/<charge>` carries our mark, `plain/…` none, `missing/…` is not
/// held, `refused/…`, `away/…` and `silent/…` give no answer. Anything else asked is a failure of the test.
struct Teller {
    hook: String,
    book: Arc<Book>,
}

#[async_trait]
impl PaymentProvider for Teller {
    async fn start_saving(&self, _: &SavingRequest) -> Result<SavingPage, ProviderError> {
        unreachable!()
    }
    async fn saving_state(&self, _: &str) -> Result<SavingState, ProviderError> {
        unreachable!()
    }
    async fn charge(&self, _: &ChargeRequest) -> Result<HeldCharge, ProviderError> {
        unreachable!()
    }
    async fn find_charge(&self, query: &ChargeQuery) -> Result<Option<HeldCharge>, ProviderError> {
        let ChargeQuery::Payment { payment_ref } = query else {
            unreachable!()
        };
        let charge_id = match payment_ref.split_once('/').unwrap() {
            ("marked", charge_id) => Some(charge_id.to_owned()),
            ("plain", _) => None,
            ("missing", _) => return Ok(None),
            ("refused", _) => return Err(ProviderError::Refused("no".into())),
            ("away", _) => return Err(ProviderError::NotSent("away".into())),
            ("silent", _) => std::future::pending().await,
            _ => panic!("nobody asks about {payment_ref}"),
        };
        Ok(Some(HeldCharge {
            payment_ref: payment_ref.clone(),
            charge_id,
            amount: 1,
            currency: "PLN".into(),
            state: ChargeState::Succeeded,
        }))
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
    async fn remove_method(&self, _: &str) -> Result<(), ProviderError> {
        unreachable!()
    }
    async fn holds_customer(&self, _: &str) -> Result<bool, ProviderError> {
        unreachable!()
    }
    async fn remove_customer(&self, _: &str) -> Result<(), ProviderError> {
        unreachable!()
    }
    async fn list_payouts(&self, since: i64, after: Option<&str>) -> Result<PayoutList, ProviderError> {
        self.book.list(since, after)
    }
    async fn payout_page(&self, payout_ref: &str, after: Option<&str>) -> Result<PayoutPage, ProviderError> {
        self.book.page(payout_ref, after).await
    }
    fn read_webhook(&self, headers: &[(String, String)], body: &[u8]) -> Result<Option<WebhookEvent>, ProviderError> {
        if !headers.contains(&(HOOK_HEADER.to_owned(), self.hook.clone())) {
            return Err(ProviderError::Refused("bad signature".into()));
        }
        let body: serde_json::Value = serde_json::from_slice(body).unwrap();
        let fact = serde_json::from_value(body["fact"].clone()).ok();
        Ok(fact.map(|fact| WebhookEvent {
            event_id: body["event_id"].as_str().unwrap().to_owned(),
            fact,
        }))
    }
}

/// A registry with one [`Acquirer`] of a name of its own and a setting of its own.
pub(crate) async fn registry(pool: &PgPool, raw_kek: &str, pretended: bool) -> Registry {
    migrated(pool).await;
    let name: &'static str = Box::leak(unique(pool).await.into_boxed_str());
    Registry {
        kinds: vec![Arc::new(Acquirer {
            name,
            pretended,
            book: Arc::default(),
        })],
        current_setting: unique(pool).await,
        origins_setting: unique(pool).await,
        ..Registry::built_in(pool.clone(), Some(kek(raw_kek)))
    }
}

pub(crate) fn account(id: &str, mode: Mode) -> ProviderAccount {
    ProviderAccount { id: id.into(), mode }
}

pub(crate) fn set(account: ProviderAccount, names: &[&str]) -> SealedSet {
    let secrets = names.iter().map(|n| (n.to_string(), format!("{n}-of-{}", account.id)));
    SealedSet {
        secrets: secrets.collect(),
        account,
    }
}

async fn save(r: &Registry, set: &SealedSet, seen: Option<i64>) -> Saved {
    let (kek, name) = (r.kek.as_ref().unwrap(), r.kinds[0].name());
    save_secrets(&r.pool, kek, name, set, seen, "ann", r.open_elsewhere)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_provider_is_armed_only_when_it_is_chosen_whole_and_its_secrets_open() {
    let Some(pool) = test_pool().await else { return };
    let mut r = registry(&pool, KEK_A, false).await;
    let name = r.kinds[0].name();
    let live = || account("a", Mode::Live);
    let choose = async |value: serde_json::Value, seen| {
        assert!(save_setting(&pool, &r.current_setting, &value, seen, "ann")
            .await
            .unwrap());
    };
    let armed = async |r: &Registry| {
        let armed = r.current().await.unwrap();
        armed.map(|armed| (armed.account, armed.version))
    };

    assert_eq!(armed(&r).await, None, "nothing is chosen");
    choose(json!(name), None).await;
    assert_eq!(armed(&r).await, None, "no secrets");
    assert_eq!(save(&r, &set(live(), &["key"]), None).await, Saved::Done);
    assert_eq!(armed(&r).await, None, "a secret is missing");
    assert_eq!(save(&r, &set(live(), &["key", "hook"]), Some(1)).await, Saved::Done);
    assert_eq!(armed(&r).await, Some((live(), 2)));
    choose(json!(null), Some(1)).await;
    assert_eq!(armed(&r).await, None, "none is chosen");
    choose(json!(name), Some(2)).await;
    assert_eq!(armed(&r).await, Some((live(), 2)));

    r.kek = Some(kek(KEK_B));
    assert_eq!(armed(&r).await, None, "the key was changed");
    r.kek = None;
    assert_eq!(armed(&r).await, None, "no key");
    r.kek = Some(kek(KEK_A));
    r.kinds.clear();
    assert_eq!(armed(&r).await, None, "this version does not know the provider");
}

#[tokio::test]
async fn what_was_kept_under_an_account_is_never_asked_for_under_another_account_or_mode() {
    let Some(pool) = test_pool().await else { return };
    let r = registry(&pool, KEK_A, false).await;
    let name = r.kinds[0].name();
    let of = async |provider: &str, account: ProviderAccount| {
        let answer = r.of(provider, &account).await;
        answer.map(|armed| armed.account).map_err(|e| e.status)
    };
    let away = Err(opsapi::Status::Unavailable);
    let (old, other, live) = (
        account("a", Mode::Test),
        account("b", Mode::Test),
        account("a", Mode::Live),
    );
    assert_eq!(of(name, old.clone()).await, away);
    save(&r, &set(old.clone(), &["key", "hook"]), None).await;
    assert_eq!(of(name, old.clone()).await, Ok(old.clone()));
    for changed in [other, live] {
        assert_eq!(of(name, changed.clone()).await, away);
    }
    save(&r, &set(account("a", Mode::Live), &["key", "hook"]), Some(1)).await;
    assert_eq!(of(name, old.clone()).await, away, "the mode was changed");
    assert_eq!(of("unknown", old).await, away);
}

#[tokio::test]
async fn the_pretended_provider_knows_its_account_and_is_connected_with_its_secret() {
    let Some(pool) = test_pool().await else { return };
    let fake = Fake { pool };
    let secrets = |value: &str| BTreeMap::from([(crate::fake::WEBHOOK_SECRET.to_owned(), value.to_owned())]);
    assert!(fake.pretended());
    assert!(matches!(
        fake.account_of(&secrets("short")).await,
        Err(NoAccount::Refused { .. })
    ));
    let secrets = secrets("sixteen-letters!");
    let account = fake.account_of(&secrets).await.unwrap();
    assert_eq!(account, self::account("pretended", Mode::Test));
    let mut set = SealedSet { account, secrets };
    assert!(fake.connect(&set).is_some());
    set.secrets.clear();
    assert!(fake.connect(&set).is_none());
}
