use std::sync::Arc;
use std::time::SystemTime;

use lifecycle::{Context, Module};
use sealing::Kek;
use sqlx::PgPool;
use testdb::test_pool;

use crate::secrets::{load_secret, store_secret, FAKE_WEBHOOK_SECRET};
use crate::tests::{service, DB_LOCK};
use crate::{arm_fake, FakeProvider, StoreModule, FAKE, SECRETS_KEK_ENV};

pub(crate) const KEK_A: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const KEK_B: &str = "CQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQk=";

pub(crate) fn kek(raw: &str) -> Kek {
    Kek::parse(SECRETS_KEK_ENV, raw).unwrap()
}

pub(crate) async fn forget(pool: &PgPool) {
    sqlx::query("DELETE FROM store.secrets WHERE name = $1")
        .bind(FAKE_WEBHOOK_SECRET)
        .execute(pool)
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sealed_secret_opens_only_under_its_kek() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    service(&pool).await;
    store_secret(&pool, &kek(KEK_A), FAKE_WEBHOOK_SECRET, "whsec-round-trip")
        .await
        .unwrap();
    let opened = load_secret(&pool, &kek(KEK_A), FAKE_WEBHOOK_SECRET).await.unwrap();
    assert_eq!(opened.as_deref(), Some("whsec-round-trip"));
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT sealed FROM store.secrets WHERE name = $1")
        .bind(FAKE_WEBHOOK_SECRET)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(
        !sealed.windows(16).any(|w| w == b"whsec-round-trip"),
        "the row holds no plaintext"
    );
    let err = load_secret(&pool, &kek(KEK_B), FAKE_WEBHOOK_SECRET)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("does not open under STORE_SECRETS_KEK"), "{err}");
    forget(&pool).await;
    assert_eq!(
        load_secret(&pool, &kek(KEK_A), FAKE_WEBHOOK_SECRET).await.unwrap(),
        None
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn start_without_a_secret_leaves_the_fake_unregistered() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    let ctx = Context::with_db(pool.clone());
    let m = StoreModule::new();
    m.register(&ctx).unwrap();
    m.migrate(&ctx).await.unwrap();
    forget(&pool).await;
    m.start(&ctx).await.unwrap();
    m.stop(&ctx).await.unwrap();
    let svc = m.svc();
    assert!(svc.provider(FAKE).is_none());
    let fake = m.fake.get().unwrap().clone();
    assert!(!fake.is_keyed());
    assert!(!arm_fake(&svc, &fake, &kek(KEK_A)).await, "no stored secret");
    assert!(svc.provider(FAKE).is_none());
    assert!(!svc.provider_names().contains(&FAKE.to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stored_secret_keys_and_registers_the_fake() {
    let Some(pool) = test_pool().await else { return };
    let _g = DB_LOCK.lock().await;
    service(&pool).await;
    store_secret(&pool, &kek(KEK_A), FAKE_WEBHOOK_SECRET, "whsec-armed")
        .await
        .unwrap();

    let wrong = service(&pool).await;
    let unopened = Arc::new(FakeProvider::unkeyed(pool.clone(), ""));
    assert!(
        !arm_fake(&wrong, &unopened, &kek(KEK_B)).await,
        "the secret does not open"
    );
    assert!(wrong.provider(FAKE).is_none());
    assert!(!unopened.is_keyed());

    let svc = service(&pool).await;
    let fake = Arc::new(FakeProvider::unkeyed(pool.clone(), ""));
    assert!(arm_fake(&svc, &fake, &kek(KEK_A)).await);
    assert!(
        arm_fake(&svc, &fake, &kek(KEK_A)).await,
        "arming twice keeps one registration"
    );
    let registered = svc.provider(FAKE).unwrap();
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let body = br#"{"event_id":"evt_x","type":"paid","order_id":"o","payment_ref":"fp_x","amount":1,"currency":"PLN"}"#;
    let genuine = FakeProvider::new(pool.clone(), b"whsec-armed", "")
        .sign(body, now)
        .unwrap();
    assert!(registered.verify_webhook(&genuine.headers, &genuine.body).is_ok());
    let forged = FakeProvider::new(pool.clone(), b"other", "").sign(body, now).unwrap();
    assert!(registered.verify_webhook(&forged.headers, &forged.body).is_err());
    forget(&pool).await;
}
