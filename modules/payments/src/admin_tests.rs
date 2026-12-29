use opsapi::Status;
use testdb::test_pool;

use super::*;
use crate::border::{Mode, PaymentProvider};
use crate::registry::tests::{account, kek, registry, KEK_A, KEK_B};
use crate::registry::SecretField;
use crate::stripe::tests::{double, HOOK, KEY};
use crate::stripe::{Stripe, API_KEY, WEBHOOK_SECRET};

const A_CHARGE_OF_A: &str = "SELECT 'a charge' WHERE $1 <> '' AND ($2, $3) <> ('a', 'test')";

fn admin(registry: Registry) -> PaymentsAdmin {
    let registry = Arc::new(registry);
    let charging = Charging::new(registry.clone(), Arc::new(bus::Bus::new()));
    PaymentsAdmin::new(registry, Arc::new(charging))
}

struct Page {
    admin: PaymentsAdmin,
    provider: &'static str,
}

impl Page {
    fn new(registry: Registry) -> Page {
        Page {
            provider: registry.kinds[0].name(),
            admin: admin(registry),
        }
    }

    async fn panel(&self, contribution: &str) -> PanelBody {
        let query = PanelQuery {
            module: MODULE.into(),
            contribution: contribution.into(),
            entity: None,
            search: None,
            cursor: None,
            before: None,
            queue_state: None,
            range: None,
            params: BTreeMap::new(),
            refs: Vec::new(),
        };
        self.admin.panel(query).await.unwrap()
    }

    async fn secrets(&self) -> PanelBody {
        self.panel(&secrets_panel(self.provider)).await
    }

    async fn invoke(&self, action: &str, revision: u64, input: &[(&str, &str)]) -> Result<InvokeOutcome, Error> {
        let call = InvokeCall {
            module: MODULE.into(),
            action: action.into(),
            entity: None,
            input: input.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            expected_revision: Some(revision),
            reason: None,
            operator: "ann".into(),
            item: None,
            items: Vec::new(),
            request_id: None,
        };
        self.admin.invoke(call).await
    }

    async fn save(&self, revision: u64, input: &[(&str, &str)]) -> InvokeOutcome {
        self.invoke(&set_secrets(self.provider), revision, input).await.unwrap()
    }

    async fn stored(&self) -> SealedSet {
        let r = &self.admin.registry;
        let stored = load_secrets(&r.pool, r.kek.as_ref().unwrap(), self.provider).await;
        stored.unwrap().unwrap().set.unwrap()
    }
}

fn spec(body: &PanelBody) -> &FormSpec {
    match &body.primitive {
        Primitive::Form(form) => form,
        other => panic!("expected a form, got {other:?}"),
    }
}

fn warning(body: &PanelBody) -> &str {
    body.banner.as_ref().map_or("", |b| &b.text)
}

/// The fields that are refused, with the message of the first.
fn refused(outcome: InvokeOutcome) -> (Vec<String>, String) {
    let InvokeOutcome::FieldErrors(errors) = outcome else {
        panic!("expected field errors, got {outcome:?}");
    };
    let why = errors.values().next().unwrap().clone();
    (errors.into_keys().collect(), why)
}

fn is_ok(outcome: &InvokeOutcome) -> bool {
    matches!(outcome, InvokeOutcome::Ok { .. })
}

#[tokio::test]
async fn one_secret_is_replaced_and_the_others_stay_under_the_version_that_was_read() {
    let Some(pool) = test_pool().await else { return };
    let page = Page::new(registry(&pool, KEK_A, false).await);
    let body = page.secrets().await;
    assert_eq!(
        (spec(&body).revision, body.tag.as_deref()),
        (Some(0), Some("not armed"))
    );
    assert_eq!(refused(page.save(0, &[("key", "a/test/1")]).await).0, ["hook"]);
    assert_eq!(refused(page.save(0, &[("key", "x"), ("hook", "h1")]).await).0, ["key"]);
    let away = page
        .invoke(&set_secrets(page.provider), 0, &[("key", "a/away/1"), ("hook", "h1")])
        .await;
    assert_eq!(away.unwrap_err().status, Status::Unavailable);
    assert!(is_ok(&page.save(0, &[("key", "a/test/1"), ("hook", "h1")]).await));

    assert_eq!(refused(page.save(1, &[("key", " ")]).await).0, ["key"]);
    let saved = page.save(1, &[("key", " "), ("hook", " h2 ")]).await;
    assert!(is_ok(&saved), "{saved:?}");
    let stale = page.save(1, &[("hook", "h3")]).await;
    assert_eq!(stale, InvokeOutcome::Conflict { current_revision: 2 });
    let stored = page.stored().await;
    assert_eq!(stored.account, account("a", Mode::Test));
    assert_eq!((&*stored.secrets["key"], &*stored.secrets["hook"]), ("a/test/1", "h2"));

    let body = page.secrets().await;
    assert_eq!((spec(&body).revision, body.tag.as_deref()), (Some(2), Some("armed")));
    let meta = body.meta.clone().unwrap();
    assert!(
        meta.starts_with("account a in test mode") && meta.ends_with("by ann"),
        "{meta}"
    );
    let shown = serde_json::to_string(&body).unwrap() + &serde_json::to_string(&saved).unwrap();
    assert!(!shown.contains("a/test/1") && !shown.contains("h2"), "{shown}");
}

#[tokio::test]
async fn a_key_of_another_account_or_mode_needs_all_secrets_and_nothing_open_under_the_old_one() {
    let Some(pool) = test_pool().await else { return };
    let mut registry = registry(&pool, KEK_A, false).await;
    registry.open_elsewhere = A_CHARGE_OF_A;
    let page = Page::new(registry);
    let warned = async || {
        let body = page.secrets().await;
        spec(&body).note.as_ref().unwrap().contains(OTHER_ACCOUNT_NOTE)
    };
    assert!(!warned().await, "no account is set, so none can be changed");
    assert!(is_ok(&page.save(0, &[("key", "a/test/1"), ("hook", "h1")]).await));
    assert!(warned().await);
    for key in ["b/test/1", "a/live/1"] {
        let (fields, why) = refused(page.save(1, &[("key", key)]).await);
        assert_eq!(fields, ["hook"], "{key}");
        assert!(why.contains("is of another account or mode"), "{why}");
        assert!(why.contains(OTHER_ACCOUNT_NOTE), "{why}");
        let (_, why) = refused(page.save(1, &[("key", key), ("hook", "h2")]).await);
        assert!(why.contains("a charge is still open"), "{why}");
    }
    assert_eq!(page.stored().await.secrets["key"], "a/test/1");
    assert!(is_ok(&page.save(1, &[("key", "a/test/2")]).await), "the same account");
}

#[tokio::test]
async fn secrets_that_do_not_open_are_all_asked_for_again_with_the_reason() {
    let Some(pool) = test_pool().await else { return };
    let first = registry(&pool, KEK_A, false).await;
    let stranded = Registry {
        pool: pool.clone(),
        kek: Some(kek(KEK_B)),
        kinds: first.kinds.clone(),
        current_setting: first.current_setting.clone(),
        origins_setting: first.origins_setting.clone(),
        zone_setting: first.zone_setting.clone(),
        open_elsewhere: first.open_elsewhere,
    };
    let page = Page::new(first);
    assert!(is_ok(&page.save(0, &[("key", "a/test/1"), ("hook", "h1")]).await));

    let page = Page::new(stranded);
    let body = page.secrets().await;
    assert!(
        warning(&body).contains("PAYMENTS_SECRETS_KEK is not the key"),
        "{body:?}"
    );
    assert!(spec(&body).fields.iter().all(|f| f.required));
    assert_eq!(spec(&body).revision, Some(1));
    let (fields, why) = refused(page.save(1, &[("key", "a/test/2")]).await);
    assert_eq!(fields, ["hook"]);
    assert!(why.contains("is not the key"), "{why}");
    assert!(is_ok(&page.save(1, &[("key", "a/test/2"), ("hook", "h2")]).await));
    assert_eq!(page.secrets().await.tag.as_deref(), Some("armed"));
}

#[tokio::test]
async fn only_an_armed_provider_is_chosen_and_a_pretended_one_says_so_everywhere() {
    let Some(pool) = test_pool().await else { return };
    for pretended in [false, true] {
        let page = Page::new(registry(&pool, KEK_A, pretended).await);
        let option = shown(page.admin.registry.kinds[0].as_ref());
        let choose = async |revision, option: &str| {
            let input = [(FIELD_CURRENT, option)];
            page.invoke(CHOOSE, revision, &input).await.unwrap()
        };
        let body = page.panel(CURRENT).await;
        assert_eq!(body.tag.as_deref(), Some("not armed"));
        assert_eq!(spec(&body).fields[0].default.as_deref(), Some(NO_PROVIDER));
        assert!(refused(choose(0, &option).await).1.contains("not set"));
        assert!(refused(choose(0, "another").await).1.contains("Choose"));

        let saved = page.save(0, &[("key", "a/live/1"), ("hook", "h1")]).await;
        let chosen = choose(0, &option).await;
        assert!(is_ok(&saved) && is_ok(&chosen), "{saved:?} {chosen:?}");
        let stale = InvokeOutcome::Conflict { current_revision: 1 };
        assert_eq!(choose(0, NO_PROVIDER).await, stale);
        let (current, secrets) = (page.panel(CURRENT).await, page.secrets().await);
        assert_eq!(current.tag.as_deref(), Some("armed"));
        assert_eq!(spec(&current).fields[0].default.as_deref(), Some(&*option));

        let title = page.admin.manifest().contributions[1].title.clone();
        let texts = [
            warning(&current).to_owned(),
            warning(&secrets).to_owned(),
            option.clone(),
            title,
            format!("{saved:?}"),
            format!("{chosen:?}"),
        ];
        for text in texts {
            let says = text.contains("no money") || text.contains("no card is real");
            assert_eq!(says, pretended, "{text}");
        }
        assert!(is_ok(&choose(1, NO_PROVIDER).await));
        assert_eq!(page.panel(CURRENT).await.tag.as_deref(), Some("not armed"));
    }
}

#[tokio::test]
async fn without_the_key_the_page_says_so_and_saves_nothing() {
    let Some(pool) = test_pool().await else { return };
    let mut registry = registry(&pool, KEK_A, false).await;
    registry.kek = None;
    let page = Page::new(registry);
    let body = page.secrets().await;
    assert!(warning(&body).contains("PAYMENTS_SECRETS_KEK is not set"), "{body:?}");
    let input = [("key", "a/test/1"), ("hook", "h1")];
    let answer = page.invoke(&set_secrets(page.provider), 0, &input).await;
    assert_eq!(answer.unwrap_err().status, Status::Unavailable);
    let admins = page.admin.manifest().actions;
    assert!(admins.iter().all(|a| a.min_role == Role::Admin), "{admins:?}");
}

#[tokio::test]
async fn return_addresses_are_listed_whole_or_not_at_all() {
    let Some(pool) = test_pool().await else { return };
    let page = Page::new(registry(&pool, KEK_A, false).await);
    let set = async |revision, text: &str| {
        page.invoke(SET_RETURNS, revision, &[(FIELD_ORIGINS, text)])
            .await
            .unwrap()
    };
    let listed = async || spec(&page.panel(RETURNS).await).fields[0].default.clone().unwrap();
    assert!(warning(&page.panel(RETURNS).await).contains("no payment method can be saved"));
    for wrong in [
        "shop.test",
        "https://shop.test, http://shop.test/account",
        "javascript:alert(1)",
    ] {
        assert_eq!(refused(set(0, wrong).await).0, [FIELD_ORIGINS], "{wrong}");
    }
    assert_eq!(listed().await, "");
    assert!(is_ok(&set(0, " https://Shop.test/ ,http://127.0.0.1:8080").await));
    assert_eq!(listed().await, "https://shop.test, http://127.0.0.1:8080");
    assert_eq!(set(0, "").await, InvokeOutcome::Conflict { current_revision: 1 });
    assert!(page.panel(RETURNS).await.banner.is_none());
    assert!(is_ok(&set(1, "").await));
    assert_eq!(listed().await, "");
}

/// Stripe under a name of its own, so that no stored key of somebody else is touched.
struct Renamed(&'static str, Stripe);

#[async_trait]
impl Kind for Renamed {
    fn name(&self) -> &'static str {
        self.0
    }
    fn label(&self) -> &'static str {
        self.1.label()
    }
    fn pretended(&self) -> bool {
        self.1.pretended()
    }
    fn secrets(&self) -> &'static [SecretField] {
        self.1.secrets()
    }
    fn lacks(&self) -> Option<&'static str> {
        self.1.lacks()
    }
    async fn account_of(&self, secrets: &BTreeMap<String, String>) -> Result<ProviderAccount, NoAccount> {
        self.1.account_of(secrets).await
    }
    fn connect(&self, set: &SealedSet) -> Option<Arc<dyn PaymentProvider>> {
        self.1.connect(set)
    }
}

/// Stripe is armed with the account it names itself, and wherever the operator meets it stands that it cannot charge yet.
#[tokio::test]
async fn stripe_is_armed_and_its_page_says_what_it_cannot_do_yet() {
    let Some(pool) = test_pool().await else { return };
    let (rx, stripe, _) = double().await;
    let mut registry = registry(&pool, KEK_A, false).await;
    registry.kinds = vec![Arc::new(Renamed(registry.kinds[0].name(), stripe))];
    let page = Page::new(registry);
    let says = |body: &PanelBody| warning(body).contains("cannot charge");
    assert!(says(&page.secrets().await), "before a key is entered");
    let secrets = [(API_KEY, KEY), (WEBHOOK_SECRET, HOOK)];
    let away = outbound::testing::Reply::status(503);
    rx.reply(away);
    let answer = page.invoke(&set_secrets(page.provider), 0, &secrets).await;
    assert_eq!(answer.unwrap_err().status, Status::Unavailable);
    rx.reply(outbound::testing::Reply::status(200).body(r#"{"id":"acct_1"}"#));
    let saved = page.save(0, &secrets).await;
    assert!(is_ok(&saved), "{saved:?}");
    assert_eq!(page.stored().await.account, account("acct_1", Mode::Test));
    let chosen = page.invoke(CHOOSE, 0, &[(FIELD_CURRENT, page.provider)]).await.unwrap();
    assert!(is_ok(&chosen), "{chosen:?}");
    let (current, form) = (page.panel(CURRENT).await, page.secrets().await);
    assert_eq!(
        (current.tag.as_deref(), form.tag.as_deref()),
        (Some("armed"), Some("armed"))
    );
    assert!(says(&current) && says(&form), "{current:?} {form:?}");
    let shown = format!("{current:?} {form:?} {saved:?}");
    assert!(!shown.contains(KEY) && !shown.contains(HOOK), "{shown}");
}
