//! The real payments-svc binary against an empty database of its own, with and without the key of the provider
//! secrets: it migrates, gets ready once it reaches the edge of its `accounts`, saves a payment method, answers over its own edge, as gateway-svc, admin-svc and another module's
//! process call it, and takes the deletion of an account from the log, one from before its first start too. A malformed key stops it.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use bus::AnyTx;
use controlplane::{ControlPlane, InvokeCall, InvokeOutcome, PanelQuery};
use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};
use paymentsapi::{
    CancelAnswer, Charge, ChargeAnswer, ChargeState, Charges, Handed, HandedKind, HeldMethodState, Interval,
    IntervalUnit, Methods, NewCharge, NewPage, NewSchedule, Page, PageAnswer, PageState, Pages, PayoutLinesAnswer,
    PayoutState, Payouts, ProviderStatus, Providers, SavedMethods, SavingState, ScheduleAnswer, Schedules,
    GUEST_ACCOUNT,
};

const KEY: &str = "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=";
const ANN: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
const CAT: &str = "00000000-0000-4000-8000-00000000000c";
const GUEST: &str = "00000000-0000-4000-8000-00000000000d";
const SECRET: &str = "signs-the-webhooks";
const NO_KEY: &str = "PAYMENTS_SECRETS_KEK is not set";
const BOOT_HANG_GUARD: Duration = Duration::from_secs(60);

/// The `accounts` payments-svc dials: everybody but one is registered.
struct Accounts;

#[async_trait]
impl Contacts for Accounts {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        Ok(UserContact::Address {
            email: "cat@mail.example".into(),
            verified: true,
            language: "pl".into(),
            guest: Some(user_id == GUEST),
        })
    }
}

struct SvcProcess {
    child: Child,
    log: PathBuf,
}

impl SvcProcess {
    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_else(|e| format!("<unreadable log: {e}>"))
    }
}

impl Drop for SvcProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_tcp_port() -> u16 {
    let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("probe tcp port");
    probe.local_addr().expect("tcp local addr").port()
}

fn free_udp_port() -> u16 {
    let probe = std::net::UdpSocket::bind("127.0.0.1:0").expect("probe udp port");
    probe.local_addr().expect("udp local addr").port()
}

fn spawn_svc(
    dir: &Path,
    http_port: u16,
    edge_port: u16,
    accounts: SocketAddr,
    dsn: &str,
    key: Option<&str>,
) -> SvcProcess {
    let log = dir.join("payments.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_payments-svc"));
    cmd.env_remove("ORCHESTRATOR_URL")
        .env_remove("PAYMENTS_SECRETS_KEK")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("ACCOUNTS_EDGE_ADDR", accounts.to_string())
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    if let Some(key) = key {
        cmd.env("PAYMENTS_SECRETS_KEK", key);
    }
    let child = cmd.spawn().expect("spawn payments-svc binary");
    SvcProcess { child, log }
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "payments-svc exited before it was ready ({exit}); log:\n{}",
                svc.log_text()
            );
        }
        let last = match http.get(format!("http://127.0.0.1:{http_port}/readyz")).send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) => format!("{} {}", resp.status(), resp.text().await.unwrap_or_default()),
            Err(e) => e.to_string(),
        };
        assert!(
            Instant::now() < deadline,
            "not ready within {BOOT_HANG_GUARD:?} (last: {last}); log:\n{}",
            svc.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn payments_svc_boots_alone_with_and_without_its_key_and_marks_a_deleted_account() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String =
        sqlx::query_scalar("SELECT 'payments_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
            .fetch_one(&shared)
            .await
            .unwrap();
    sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
        .execute(&shared)
        .await
        .unwrap();
    let shared_dsn = testdb::dsn();
    let (server, _) = shared_dsn.rsplit_once('/').expect("a DSN names a database");
    let dsn = format!("{server}/{database}?sslmode=disable");

    let dir = std::env::temp_dir().join(format!("payments-svc-boots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let ca = edge::DevCA::generate().expect("dev ca");
    ca.write_pem(
        dir.join("ca.pem").to_str().unwrap(),
        dir.join("ca.key").to_str().unwrap(),
    )
    .expect("write dev ca");
    let mut accounts = edge::Server::new();
    accountsrpc::contacts_rpc::register_server(&mut accounts, Arc::new(Accounts));
    let accounts = accounts
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen as accounts");
    let accounts = (accounts.local_addr(), accounts);

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .unwrap();
    let plane = asyncevents::Plane::new(pool.clone(), dsn.clone()).unwrap();
    plane.migrate().await.unwrap();
    delete_account(&pool, ANN).await;

    for key in [None, Some(KEY)] {
        let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
        let mut svc = spawn_svc(&dir, http_port, edge_port, accounts.0, &dsn, key);
        wait_ready(&mut svc, http_port).await;
        let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
        let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
        let ctx = Context::new();
        for factory in paymentsrpc::remote_factories() {
            factory(&ctx, caller.clone());
        }
        let providers = ctx
            .registry()
            .try_require::<dyn Providers>(paymentsapi::providers_rpc::REGISTRY_KEY)
            .expect("remote_factories provides the providers");
        let status = providers.provider_status().await;
        let status = status.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        assert_eq!(status, ProviderStatus { armed: false });
        enter_a_secret(caller.clone(), key.is_some()).await;
        let status = providers.provider_status().await.unwrap();
        assert_eq!(status, ProviderStatus { armed: key.is_some() });
        a_card_is_saved_on_the_page(&pool, http_port).await;
        // The route is there for a real provider; the pretended one is read at the same place.
        let route = format!("http://127.0.0.1:{http_port}/payments/webhooks/fake");
        let unsigned = reqwest::Client::new().post(route).body("{}").send().await.unwrap();
        assert_eq!(unsigned.status().as_u16(), if key.is_some() { 400 } else { 503 });
        if key.is_some() {
            // The first card was saved while no provider was armed, so its webhook waited.
            wait_told(&pool, 2, &svc).await;
            // Both savings were started past the module, as another installation on the account would.
            wait_taken(&pool, &svc).await;
        } else {
            assert_eq!(savings_told(&pool).await, (1, Vec::new()));
        }
        let log = svc.log_text();
        assert_eq!(log.contains(NO_KEY), key.is_none(), "{log}");
        assert!(!log.contains(KEY) && !log.contains(SECRET));
        wait_marked(&pool, &[ANN], &svc).await;
        if key.is_some() {
            let method = a_method_is_saved(caller.clone(), &pool, http_port).await;
            a_method_is_charged(&ctx, method.clone(), &pool, &svc).await;
            a_period_is_told(&ctx, method.clone(), &pool).await;
            a_payout_is_given_out(caller.clone(), &pool).await;
            a_page_is_paid(&ctx, &pool, http_port).await;
            a_method_is_removed(caller, method, &pool).await;
            delete_account(&pool, BOB).await;
            wait_marked(&pool, &[ANN, BOB], &svc).await;
            // Her charge waits for her, and her customer goes only when it is cancelled.
            delete_account(&pool, CAT).await;
            wait_for(&pool, "SELECT state = 'removed' FROM payments.customers").await;
            wait_for(&pool, "SELECT state = 'ended' FROM payments.schedules").await;
            wait_for(&pool, "SELECT state = 'closed' FROM payments.pages WHERE key = 'left'").await;
        }
    }

    let mut refused = spawn_svc(
        &dir,
        free_tcp_port(),
        free_udp_port(),
        accounts.0,
        &dsn,
        Some("hunter2"),
    );
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let exit = loop {
        if let Some(exit) = refused.child.try_wait().expect("poll child") {
            break exit;
        }
        assert!(Instant::now() < deadline, "it runs; log:\n{}", refused.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let log = refused.log_text();
    assert!(
        !exit.success() && log.contains("invalid PAYMENTS_SECRETS_KEK") && !log.contains("hunter2"),
        "{exit}; {log}"
    );

    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The page of the providers as the portal in admin-svc uses it: a secret is stored, and the provider chosen, only when
/// there is a key.
async fn enter_a_secret(caller: Arc<dyn Caller>, stored: bool) {
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller);
    let manifest = portal.manifests().await.expect("the control-plane face").remove(0);
    let (panel, action) = (&manifest.contributions[1], &manifest.actions[1]);
    let call = InvokeCall {
        module: "payments".into(),
        action: action.id.clone(),
        entity: None,
        input: [("webhook_secret".to_string(), SECRET.to_string())].into(),
        expected_revision: Some(0),
        reason: None,
        operator: "ann".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    match portal.invoke(call.clone()).await {
        Ok(outcome) => {
            assert!(stored && matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
            let choice = InvokeCall {
                action: manifest.actions[0].id.clone(),
                input: [("provider".to_string(), "fake (pretended, takes no money)".to_string())].into(),
                ..call
            };
            let outcome = portal.invoke(choice).await.expect("an armed provider is chosen");
            assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");
        }
        Err(e) => assert!(!stored && e.status == Status::Unavailable, "{e:?}"),
    }
    let query = PanelQuery {
        module: "payments".into(),
        contribution: panel.id.clone(),
        entity: None,
        search: None,
        cursor: None,
        before: None,
        queue_state: None,
        range: None,
        params: Default::default(),
        refs: Vec::new(),
    };
    let body = portal.panel(query).await.expect("the panel over the edge");
    let warning = body.banner.expect("a pretended provider says so").text;
    assert!(warning.contains("no money moves"), "{warning}");
    assert_eq!(body.meta.is_some_and(|m| m.contains("by ann")), stored);
}

/// From the consent to the saved card, as the shop asks through gateway-svc: accounts is asked over its edge, and the
/// process that keeps the method tells of it.
async fn a_method_is_saved(caller: Arc<dyn Caller>, pool: &sqlx::PgPool, http_port: u16) -> String {
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller.clone());
    let listed = InvokeCall {
        module: "payments".into(),
        action: "set-return-origins".into(),
        entity: None,
        input: [("origins".to_string(), "https://shop.test".to_string())].into(),
        expected_revision: Some(0),
        reason: None,
        operator: "ann".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let outcome = portal.invoke(listed).await.unwrap();
    assert!(matches!(outcome, InvokeOutcome::Ok { .. }), "{outcome:?}");

    let methods = paymentsrpc::methods_rpc::Client::new(caller.clone());
    let consent = methods.saving_consent("en".into()).await.unwrap();
    let start = |user: &str| {
        let back = "https://shop.test/account".to_owned();
        methods.start_saving(Identity::user(user), consent.version.clone(), "en".into(), back)
    };
    let guest = start(GUEST).await.unwrap_err();
    assert!(
        guest.status == Status::Forbidden && guest.msg.starts_with(GUEST_ACCOUNT),
        "{guest:?}"
    );
    let started = start(CAT).await.unwrap();
    let press = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .post(format!("http://127.0.0.1:{http_port}{}", started.url))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("choice=good");
    let answer = press.send().await.unwrap();
    let back = format!("https://shop.test/account?payment_saving={}", started.saving_id);
    assert_eq!(answer.headers()["location"], back.as_str());
    let saving = methods.saving(Identity::user(CAT), started.saving_id).await.unwrap();
    assert_eq!(saving.state, SavingState::Saved);
    let told: String = sqlx::query_scalar(
        "SELECT payload->>'method_id' FROM asyncevents.events WHERE topic = 'payments.method_changed'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(saving.method.unwrap().id, told);
    told
}

/// Another module's process charges the method over the edge: the job of this one takes it to its end, tells it, and
/// the webhook of the payment is known as its own. A second one needs the person and is left so.
async fn a_method_is_charged(ctx: &Context, method: String, pool: &sqlx::PgPool, svc: &SvcProcess) {
    let charges = ctx
        .registry()
        .try_require::<dyn Charges>(paymentsapi::charges_rpc::REGISTRY_KEY)
        .expect("remote_factories provides the charges");
    let ask = |user: &str, key: &str| {
        charges.charge(NewCharge {
            caller: "store".into(),
            key: key.into(),
            user_id: user.into(),
            method_id: method.clone(),
            amount: 1299,
            currency: "PLN".into(),
            statement: "SHOP order 1".into(),
        })
    };
    let charge = |user: &str| ask(user, "order-1");
    let cancel = |key: &str| charges.cancel_charge("store".into(), key.into());
    assert_eq!(cancel("order-1").await.unwrap(), CancelAnswer::NoSuchCharge);
    assert_eq!(charge(BOB).await.unwrap(), ChargeAnswer::NoSuchMethod);
    assert_eq!(
        charges.charge_by_key("store".into(), "order-1".into()).await.unwrap(),
        None
    );
    let made = charge(CAT).await.unwrap();
    assert!(matches!(&made, ChargeAnswer::Charge(c) if c.amount == 1299), "{made:?}");
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let paid = loop {
        let read = charges
            .charge_by_key("store".into(), "order-1".into())
            .await
            .unwrap()
            .unwrap();
        if read.state != ChargeState::Waiting {
            break read;
        }
        assert!(Instant::now() < deadline, "{read:?}; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!((paid.state, paid.returned), (ChargeState::Succeeded, Some(0)));
    // Only `charge_by_key` tells what went back.
    let paid = Charge {
        returned: None,
        refunds: None,
        disputes: None,
        ..paid
    };
    assert_eq!(charge(CAT).await.unwrap(), ChargeAnswer::Charge(paid.clone()));
    assert_eq!(cancel("order-1").await.unwrap(), CancelAnswer::Ended(paid.clone()));
    let told: String = sqlx::query_scalar(
        "SELECT payload->>'charge_id' FROM asyncevents.events WHERE topic = 'payments.charge_changed'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(told, paid.id);
    let kept = "SELECT count(*) FROM payments.webhook_facts WHERE fact #>> '{charge,charge_id}' = $1";
    while sqlx::query_scalar::<_, i64>(kept)
        .bind(&paid.id)
        .fetch_one(pool)
        .await
        .unwrap()
        == 0
    {
        assert!(
            Instant::now() < deadline,
            "no webhook was kept; log:\n{}",
            svc.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    sqlx::query("UPDATE payments.fake_methods SET card = 'needs_customer'")
        .execute(pool)
        .await
        .unwrap();
    assert!(matches!(ask(CAT, "order-2").await.unwrap(), ChargeAnswer::Charge(_)));
    wait_for(
        pool,
        "SELECT state = 'needs_customer' FROM payments.charges WHERE key = 'order-2'",
    )
    .await;
    wait_taken(pool, svc).await;
}

/// Another module's process starts a schedule over the edge, and the job of this one tells the period of today, once.
async fn a_period_is_told(ctx: &Context, method: String, pool: &sqlx::PgPool) {
    let schedules = ctx
        .registry()
        .try_require::<dyn Schedules>(paymentsapi::schedules_rpc::REGISTRY_KEY)
        .expect("remote_factories provides the schedules");
    let read = || schedules.schedule("subscriptions".into(), "one".into());
    assert_eq!(read().await.unwrap(), None);
    let today: String = sqlx::query_scalar("SELECT to_char(now() AT TIME ZONE 'Europe/Warsaw', 'YYYY-MM-DD')")
        .fetch_one(pool)
        .await
        .unwrap();
    let started = schedules
        .start_schedule(NewSchedule {
            caller: "subscriptions".into(),
            reference: "one".into(),
            user_id: CAT.into(),
            method_id: method,
            every: Interval {
                unit: IntervalUnit::Month,
                count: 1,
            },
            first_day: today.clone(),
            first_period: 2,
        })
        .await
        .unwrap();
    assert!(matches!(started, ScheduleAnswer::Schedule(_)), "{started:?}");
    wait_for(pool, "SELECT period = 3 FROM payments.schedules").await;
    let told: Vec<(String, String)> = sqlx::query_as(
        "SELECT payload->>'period', payload->>'day' FROM asyncevents.events WHERE topic = 'payments.period_due'",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(told, [("2".to_owned(), today.clone())]);
    let read = read().await.unwrap().unwrap();
    assert_eq!((read.period, read.told_day), (3, Some(today)));
}

/// Another module asks for a payout and its lines.
async fn a_payout_is_given_out(caller: Arc<dyn Caller>, pool: &sqlx::PgPool) {
    let id: String = sqlx::query_scalar(
        "WITH p AS (INSERT INTO payments.payouts (provider, account, mode, payout_ref, currency, net, arrives_on, state, closed_at) \
                    VALUES ('fake', 'a', 'test', 'po1', 'PLN', 5, '2027-01-31', 'closed', now()) RETURNING id) \
         INSERT INTO payments.payout_lines (payout_id, line_ref, reading, kind, provider_kind, amount, fee, net, made_at) \
         SELECT id, 'l1', 1, 'payment', 'words', 6, 1, 5, now() FROM p RETURNING payout_id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let payouts = paymentsrpc::payouts_rpc::Client::new(caller);
    let payout = payouts.payout(id.clone()).await.unwrap().unwrap();
    assert_eq!((payout.net, payout.state), (5, PayoutState::Closed));
    let answer = payouts.payout_lines(id, None, 200).await.unwrap();
    let PayoutLinesAnswer::Lines(page) = answer else {
        panic!("{answer:?}")
    };
    assert_eq!((page.lines.len(), page.lines[0].net, page.next), (1, 5, None));
    assert_eq!(payouts.payout(CAT.to_owned()).await.unwrap(), None);
    payouts.payout_looks().await.unwrap();
    // The store hands over a payment of its pretended checkout, and again as the answer was lost.
    let sale = Handed {
        kind: HandedKind::Payment,
        payment_ref: "fp_sale".into(),
        refund_ref: None,
        amount: 1_000,
        currency: "PLN".into(),
    };
    let made = payouts.pretend(vec![sale.clone()], false).await.unwrap();
    assert_eq!(made.len(), 1);
    payouts.pretend(vec![sale], false).await.unwrap();
    let held = "SELECT count(*) = 1 FROM payments.fake_payout_lines WHERE payment_ref = 'fp_sale'";
    assert!(sqlx::query_scalar::<_, bool>(held).fetch_one(pool).await.unwrap());
}

/// Another module's process opens a page over the edge; the person pays on it, and it is a charge there. A second one is left
/// open.
async fn a_page_is_paid(ctx: &Context, pool: &sqlx::PgPool, http_port: u16) {
    let pages = ctx
        .registry()
        .try_require::<dyn Pages>(paymentsapi::pages_rpc::REGISTRY_KEY)
        .expect("remote_factories provides the pages");
    let open = async |key: &str| -> Page {
        let page = NewPage {
            caller: "giftcards".into(),
            key: key.into(),
            user_id: CAT.into(),
            amount: 5000,
            currency: "PLN".into(),
            title: "Gift card".into(),
            email: "cat@mail.example".into(),
            language: "en".into(),
            return_url: "https://shop.test/cards".into(),
        };
        match pages.open_page(page).await.unwrap() {
            PageAnswer::Page(page) => page,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(open("left").await.state, PageState::Open);
    let page = open("sale").await;
    let press = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
        .post(format!("http://127.0.0.1:{http_port}{}", page.url.unwrap()))
        .header("content-type", "application/x-www-form-urlencoded")
        .body("choice=pay");
    let answer = press.send().await.unwrap();
    assert_eq!(answer.headers()["location"], "https://shop.test/cards");
    wait_for(
        pool,
        "SELECT count(*) = 1 FROM asyncevents.events WHERE topic = 'payments.charge_changed' \
            AND payload->>'key' = 'sale' AND payload->>'change' = 'succeeded'",
    )
    .await;
    let charges = ctx
        .registry()
        .try_require::<dyn Charges>(paymentsapi::charges_rpc::REGISTRY_KEY)
        .expect("remote_factories provides the charges");
    let charge = charges.charge_by_key("giftcards".into(), "sale".into()).await.unwrap();
    assert_eq!(charge.unwrap().id, page.id);
    let paid = pages.page_by_key("giftcards".into(), "sale".into()).await.unwrap();
    assert_eq!(paid.unwrap().state, PageState::Paid);
}

/// Its owner sees and removes it, another module asks for it, and the job has the provider remove it.
async fn a_method_is_removed(caller: Arc<dyn Caller>, method: String, pool: &sqlx::PgPool) {
    let methods = paymentsrpc::methods_rpc::Client::new(caller.clone());
    let mine = methods.my_methods(Identity::user(CAT)).await.unwrap().methods;
    assert_eq!(mine.iter().map(|m| &m.id).collect::<Vec<_>>(), [&method]);
    let stranger = methods.remove_method(Identity::user(ANN), method.clone()).await;
    assert_eq!(stranger.unwrap_err().status, Status::NotFound);
    methods
        .remove_method(Identity::user(CAT), method.clone())
        .await
        .unwrap();
    let lookup = paymentsrpc::saved_methods_rpc::Client::new(caller);
    let held = lookup.saved_method(method).await.unwrap().unwrap();
    assert_eq!((held.user_id.as_str(), held.state), (CAT, HeldMethodState::Removed));
    wait_for(pool, "SELECT state = 'removed' FROM payments.methods").await;
}

async fn wait_for(pool: &sqlx::PgPool, sql: &'static str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while !sqlx::query_scalar::<_, bool>(sql).fetch_one(pool).await.unwrap() {
        assert!(Instant::now() < deadline, "never true: {sql}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The process serves the page of the pretended provider at the path gateway-svc forwards.
async fn a_card_is_saved_on_the_page(pool: &sqlx::PgPool, http_port: u16) {
    let saving: String = sqlx::query_scalar(
        "SELECT payments.fake_start_saving(gen_random_uuid()::text, NULL, 'https://shop.test/back', 'en') #>> '{ok,ref}'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let url = format!("http://127.0.0.1:{http_port}/payments/pretended/{saving}");
    let page = http.get(&url).send().await.unwrap().text().await.unwrap();
    assert!(page.contains("only pretends"), "{page}");
    let press = http
        .post(&url)
        .header("content-type", "application/x-www-form-urlencoded")
        .body("choice=good");
    let answer = press.send().await.unwrap();
    assert_eq!(answer.headers()["location"], "https://shop.test/back");
}

/// How many webhooks of the pretended provider were not taken, and the kept facts that a saving has moved.
async fn savings_told(pool: &sqlx::PgPool) -> (i64, Vec<String>) {
    let unsent = "SELECT count(*) FROM payments.fake_events WHERE sent_at IS NULL";
    let kept = "SELECT concat_ws(' ', provider, account, mode, s.state) FROM payments.webhook_facts f \
                  JOIN payments.fake_savings s ON s.ref = f.fact #>> '{saving,saving_ref}'";
    (
        sqlx::query_scalar(unsent).fetch_one(pool).await.unwrap(),
        sqlx::query_scalar(kept).fetch_all(pool).await.unwrap(),
    )
}

async fn wait_told(pool: &sqlx::PgPool, savings: usize, svc: &SvcProcess) {
    let expected = (0, vec!["fake pretended test saved".to_owned(); savings]);
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while savings_told(pool).await != expected {
        assert!(Instant::now() < deadline, "not told; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Waits until every fact kept has ended.
async fn wait_taken(pool: &sqlx::PgPool, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let waiting = "SELECT count(*) FROM payments.webhook_facts WHERE done_at IS NULL";
    while sqlx::query_scalar::<_, i64>(waiting).fetch_one(pool).await.unwrap() > 0 {
        assert!(Instant::now() < deadline, "not taken; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Logs the deletion of an account, as accounts does.
async fn delete_account(pool: &sqlx::PgPool, user: &str) {
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let deleted = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), &accountsevents::USER_DELETED, &deleted)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn wait_marked(pool: &sqlx::PgPool, users: &[&str], svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let marked = async || -> Vec<String> {
        sqlx::query_scalar("SELECT user_id FROM payments.purged_users ORDER BY user_id")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    while marked().await != users {
        assert!(Instant::now() < deadline, "not marked; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A process that serves no payments: the question fails and is never answered with "not armed".
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_does_not_know_the_call_gives_an_error() {
    let ca = edge::DevCA::generate().expect("dev ca");
    let peer = edge::Server::new()
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen");
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(peer.local_addr(), &ca).await.expect("dial"));
    let answer = paymentsrpc::providers_rpc::Client::new(caller).provider_status().await;
    assert_eq!(answer.unwrap_err().status, Status::NotFound);
}

/// The sessions of the killed process end a moment after it.
async fn drop_database(shared: &sqlx::PgPool, database: &str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    while let Err(e) = sqlx::query(sqlx::AssertSqlSafe(format!("DROP DATABASE {database}")))
        .execute(shared)
        .await
    {
        assert!(Instant::now() < deadline, "{database} was not dropped: {e}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}
