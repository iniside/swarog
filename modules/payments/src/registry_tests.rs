use serde_json::json;
use testdb::test_pool;

use super::*;
use crate::border::*;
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

    fn connect(&self, _set: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        Some(Arc::new(Unasked))
    }
}

/// Nothing is sent to it in these tests.
struct Unasked;

#[async_trait]
impl PaymentProvider for Unasked {
    async fn start_saving(&self, _: &SavingRequest) -> Result<SavingPage, ProviderError> {
        unreachable!()
    }
    async fn saving_state(&self, _: &str) -> Result<SavingState, ProviderError> {
        unreachable!()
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
    async fn remove_method(&self, _: &str) -> Result<(), ProviderError> {
        unreachable!()
    }
    async fn remove_customer(&self, _: &str) -> Result<(), ProviderError> {
        unreachable!()
    }
    fn read_webhook(&self, _: &[(String, String)], _: &[u8]) -> Result<Option<WebhookEvent>, ProviderError> {
        unreachable!()
    }
}

/// A registry with one [`Acquirer`] of a name of its own and a setting of its own.
pub(crate) async fn registry(pool: &PgPool, raw_kek: &str, pretended: bool) -> Registry {
    migrated(pool).await;
    let name: &'static str = Box::leak(unique(pool).await.into_boxed_str());
    Registry {
        kinds: vec![Arc::new(Acquirer { name, pretended })],
        current_setting: unique(pool).await,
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
