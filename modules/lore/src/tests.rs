//! The kind loop runs against fake authz traits and a test sleep that never waits on a clock;
//! the schema runs against the local Postgres.

use super::*;
use authzapi::{Actions, HoldersPage, Principal, Resources, KIND_OWNED_ELSEWHERE};
use catalog::{ACTIONS, FIRST_BACKOFF, KIND, MAX_BACKOFF, OWNER, READY_CHECK};
use opsapi::Error;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use testdb::test_pool;

/// An `AuthzCatalog` answering `declare_kind` from `answers` (empty: Ok) and recording each
/// call with the lore readiness verdict at the time of the call.
struct FakeCatalog {
    answers: Mutex<VecDeque<Result<(), Error>>>,
    calls: Mutex<Vec<(String, String, Vec<String>, Result<(), String>)>>,
    ready: OnceLock<httpmw::ReadyCheck>,
}

impl FakeCatalog {
    fn new(answers: impl IntoIterator<Item = Result<(), Error>>) -> Arc<FakeCatalog> {
        Arc::new(FakeCatalog {
            answers: Mutex::new(answers.into_iter().collect()),
            calls: Mutex::new(Vec::new()),
            ready: OnceLock::new(),
        })
    }
}

#[async_trait]
impl AuthzCatalog for FakeCatalog {
    async fn declare_kind(&self, kind: String, owner: String, actions: Vec<String>) -> Result<(), Error> {
        let verdict = match self.ready.get() {
            Some(check) => check.run().await,
            None => Ok(()),
        };
        self.calls.lock().unwrap().push((kind, owner, actions, verdict));
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(()))
    }
}

/// Answers `declare_kind` with Conflict every time.
struct OwnedElsewhere;

#[async_trait]
impl AuthzCatalog for OwnedElsewhere {
    async fn declare_kind(&self, _kind: String, _owner: String, _actions: Vec<String>) -> Result<(), Error> {
        Err(Error::conflict(KIND_OWNED_ELSEWHERE))
    }
}

/// Never answers `declare_kind`.
struct Silent;

#[async_trait]
impl AuthzCatalog for Silent {
    async fn declare_kind(&self, _kind: String, _owner: String, _actions: Vec<String>) -> Result<(), Error> {
        std::future::pending().await
    }
}

/// The write and query handles `init` resolves; the kind loop calls neither.
struct Unused;

#[async_trait]
impl AuthzWrite for Unused {
    async fn grant(&self, _: String, _: String, _: Principal, _: String) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn revoke(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn grant_creator(&self, _: String, _: String, _: Principal) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }

    async fn drop_resource(&self, _: String, _: String) -> Result<(), Error> {
        unreachable!("the kind loop writes no grant")
    }
}

#[async_trait]
impl AuthzQuery for Unused {
    async fn actions(&self, _: Principal, _: String, _: Option<String>) -> Result<Actions, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn resources_for(&self, _: Principal, _: String, _: String, _: Option<String>, _: u32) -> Result<Resources, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn holders(&self, _: String, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the kind loop asks nothing")
    }

    async fn holders_of_kind(&self, _: String, _: Option<String>, _: u32) -> Result<HoldersPage, Error> {
        unreachable!("the kind loop asks nothing")
    }
}

/// Runs `register` + `init` with `catalog` under authz's catalog key and answers the
/// readiness check `init` contributed.
fn wired(catalog: Arc<dyn AuthzCatalog>) -> (Context, Lore, httpmw::ReadyCheck) {
    let ctx = Context::new();
    let registry = ctx.registry();
    registry.provide::<dyn AuthzCatalog>(key("authz", "authz_catalog"), catalog);
    registry.provide::<dyn AuthzWrite>(key("authz", "authz_write"), Arc::new(Unused));
    registry.provide::<dyn AuthzQuery>(key("authz", "authz_query"), Arc::new(Unused));
    let module = Lore::new();
    module.register(&ctx).unwrap();
    module.init(&ctx).unwrap();
    let mut checks: Vec<httpmw::ReadyCheck> = ctx
        .contributions(httpmw::READINESS_SLOT)
        .into_iter()
        .filter(|check| check.name() == READY_CHECK)
        .collect();
    assert_eq!(checks.len(), 1, "init contributes one {READY_CHECK} check");
    (ctx, module, checks.remove(0))
}

fn lore_actions() -> Vec<String> {
    ACTIONS.iter().map(|action| action.to_string()).collect()
}

type Nap = Pin<Box<dyn Future<Output = ()>>>;

#[tokio::test]
async fn the_loop_declares_once_after_two_failures() {
    let fake = FakeCatalog::new([
        Err(Error::unavailable("authz unreachable")),
        Err(Error::unavailable("authz unreachable")),
        Ok(()),
    ]);
    let (_ctx, module, ready) = wired(fake.clone());
    let _ = fake.ready.set(ready.clone());
    assert!(ready.run().await.is_err(), "red before the first declaration");

    let mut slept = Vec::new();
    catalog::declare_until_done(&*fake, &module.catalog_state, |pause| {
        slept.push(pause);
        std::future::ready(())
    })
    .await;

    let calls = fake.calls.lock().unwrap().clone();
    assert_eq!(calls.len(), 3, "two failures, then the declaration that lands");
    for (kind, owner, actions, verdict) in &calls {
        assert_eq!((kind.as_str(), owner.as_str()), (KIND, OWNER));
        assert_eq!(actions, &lore_actions());
        assert!(verdict.is_err(), "red while no declaration has landed: {verdict:?}");
    }
    let unreachable = calls[2].3.as_ref().unwrap_err();
    assert!(unreachable.contains("authz unreachable"), "the readiness reason names the failure: {unreachable}");
    assert_eq!(slept, vec![FIRST_BACKOFF, FIRST_BACKOFF * 2]);
    assert_eq!(ready.run().await, Ok(()), "green once the kind is declared");
}

#[tokio::test]
async fn a_conflict_keeps_readiness_red_and_the_backoff_caps() {
    let (_ctx, module, ready) = wired(Arc::new(OwnedElsewhere));
    let (enough, mut stop) = tokio::sync::oneshot::channel::<()>();
    let mut enough = Some(enough);
    let mut slept = Vec::new();
    let declaring = catalog::declare_until_done(&OwnedElsewhere, &module.catalog_state, |pause| -> Nap {
        slept.push(pause);
        if slept.len() < 8 {
            return Box::pin(std::future::ready(()));
        }
        if let Some(enough) = enough.take() {
            let _ = enough.send(());
        }
        Box::pin(std::future::pending())
    });
    tokio::select! {
        _ = declaring => panic!("the loop gave up on a Conflict"),
        _ = &mut stop => {}
    }

    let secs = |s| Duration::from_secs(s);
    assert_eq!(slept, vec![secs(1), secs(2), secs(4), secs(8), secs(16), MAX_BACKOFF, MAX_BACKOFF, MAX_BACKOFF]);
    let reason = ready.run().await.unwrap_err();
    assert!(reason.contains(KIND_OWNED_ELSEWHERE), "the readiness reason names the conflict: {reason}");
}

#[tokio::test]
async fn start_declares_in_the_background_and_stop_aborts_the_loop() {
    let fake = FakeCatalog::new([]);
    let (ctx, module, ready) = wired(fake.clone());
    module.start(&ctx).await.unwrap();
    for _ in 0..1000 {
        if ready.run().await.is_ok() {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(ready.run().await, Ok(()), "the spawned loop declared the kind");
    assert_eq!(fake.calls.lock().unwrap().len(), 1);
    module.stop(&ctx).await.unwrap();

    let (ctx, module, ready) = wired(Arc::new(Silent));
    module.start(&ctx).await.unwrap();
    module.stop(&ctx).await.unwrap();
    assert!(ready.run().await.is_err(), "an unanswered declaration leaves the check red");
    assert!(module.declaring.lock().unwrap().is_none(), "stop took the loop");
}

#[tokio::test]
async fn the_schema_runs_twice_and_holds_16_byte_ids() {
    let Some(pool) = test_pool().await else { return };
    let ctx = Context::with_db(pool.clone());
    let module = Lore::new();
    module.migrate(&ctx).await.unwrap();
    module.migrate(&ctx).await.unwrap();

    let mut tx = pool.begin().await.unwrap();
    let id: Vec<u8> = sqlx::query_scalar("SELECT decode(md5(random()::text), 'hex')")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(id.len(), 16);
    sqlx::query("INSERT INTO lore.repositories (id, name) VALUES ($1, 'repo')")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .unwrap();
    let short = sqlx::query("INSERT INTO lore.repositories (id, name) VALUES ($1, 'short')")
        .bind(&id[..15])
        .execute(&mut *tx)
        .await
        .unwrap_err();
    let code = short.as_database_error().and_then(|e| e.code()).map(|c| c.to_string());
    assert_eq!(code.as_deref(), Some("23514"), "a 15-byte id breaks the length check: {short}");
    tx.rollback().await.unwrap();
}
