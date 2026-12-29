//! The real giftcards-svc binary against an empty database of its own, started twice, without its `accounts` and with
//! it: it migrates, gets ready, answers over its own edge, as gateway-svc and the portal in admin-svc call it, adds a card once `accounts` says who
//! asks, sells one on a page of another process and mails it once the log tells the payment, and takes the deletion of an account from the
//! log, one from before its first start too.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use bus::AnyTx;
use controlplane::{ControlPlane as _, InvokeCall, InvokeOutcome};
use giftcardsapi::{
    Cards, GiveBackAnswer, HistoryPage, HoldAnswer, Holds, MyCards, NewHold, NewPurchase, PurchaseState, ReleaseAnswer,
    Sales, GUEST_ACCOUNT,
};
use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};
use paymentsapi::{
    CancelAnswer, Charge, ChargeAnswer, ChargeState, Charges, ClosePageAnswer, NewCharge, NewPage, Page, PageAnswer,
    PageState, Pages, Refund, RefundAnswer, RefundState,
};
use paymentsevents::{ChargeChange, ChargeChanged};

const ANN: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
const GUEST: &str = "00000000-0000-4000-8000-00000000000d";
const CARD: &str = "00000000-0000-4000-8000-000000000001";
const BOOT_HANG_GUARD: Duration = Duration::from_secs(60);

/// The `accounts` giftcards-svc dials: everybody but one is registered.
struct Accounts;

#[async_trait]
impl Contacts for Accounts {
    async fn contact_of(&self, user_id: String) -> Result<UserContact, Error> {
        Ok(UserContact::Address {
            email: "bob@mail.example".into(),
            verified: true,
            language: "pl".into(),
            guest: Some(user_id == GUEST),
        })
    }
}

/// The `payments` giftcards-svc dials: a page for everybody.
struct Payments;

#[async_trait]
impl Pages for Payments {
    async fn open_page(&self, page: NewPage) -> Result<PageAnswer, Error> {
        Ok(PageAnswer::Page(Page {
            id: "a-charge".into(),
            state: PageState::Open,
            url: Some(format!("/pay/{}", page.key)),
            closing: false,
            amount: page.amount,
            currency: page.currency,
            provider: "fake".into(),
        }))
    }

    async fn page_by_key(&self, _: String, _: String) -> Result<Option<Page>, Error> {
        Ok(None)
    }

    async fn close_page(&self, _: String, _: String) -> Result<ClosePageAnswer, Error> {
        Ok(ClosePageAnswer::NoSuchPage)
    }
}

#[async_trait]
impl Charges for Payments {
    async fn charge(&self, _: NewCharge) -> Result<ChargeAnswer, Error> {
        Ok(ChargeAnswer::NoSuchMethod)
    }

    /// A card of 50 PLN whose whole price is back.
    async fn charge_by_key(&self, _: String, key: String) -> Result<Option<Charge>, Error> {
        Ok(Some(Charge {
            id: format!("charge of {key}"),
            state: ChargeState::Succeeded,
            decline_reason: None,
            method_id: String::new(),
            amount: 5_000,
            currency: "PLN".into(),
            provider: "fake".into(),
            payment_ref: None,
            paid_late: false,
            returned: Some(5_000),
            refunds: Some(Vec::new()),
            disputes: Some(Vec::new()),
        }))
    }

    async fn cancel_charge(&self, _: String, _: String) -> Result<CancelAnswer, Error> {
        Ok(CancelAnswer::NoSuchCharge)
    }

    async fn refund_charge(&self, _: String, _: String, key: String, amount: i64) -> Result<RefundAnswer, Error> {
        Ok(RefundAnswer::Refund(Refund {
            id: "a-refund".into(),
            key: Some(key),
            state: RefundState::Made,
            amount,
            currency: "PLN".into(),
            refund_ref: None,
        }))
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

fn spawn_svc(dir: &Path, http_port: u16, edge_port: u16, peers: &str, dsn: &str) -> SvcProcess {
    let log = dir.join("giftcards.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let child = Command::new(env!("CARGO_BIN_EXE_giftcards-svc"))
        .env_remove("ORCHESTRATOR_URL")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("ACCOUNTS_EDGE_ADDR", peers)
        .env("PAYMENTS_EDGE_ADDR", peers)
        .env("GIFTCARDS_SHOP_BASE_URL", "https://shop.example/")
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn giftcards-svc binary");
    SvcProcess { child, log }
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "giftcards-svc exited before it was ready ({exit}); log:\n{}",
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
async fn giftcards_svc_boots_with_and_without_its_accounts_adds_a_card_and_closes_it_with_the_account() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String =
        sqlx::query_scalar("SELECT 'giftcards_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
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

    let dir = std::env::temp_dir().join(format!("giftcards-svc-boots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let ca = edge::DevCA::generate().expect("dev ca");
    ca.write_pem(
        dir.join("ca.pem").to_str().unwrap(),
        dir.join("ca.key").to_str().unwrap(),
    )
    .expect("write dev ca");

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .unwrap();
    let plane = asyncevents::Plane::new(pool.clone(), dsn.clone()).unwrap();
    plane.migrate().await.unwrap();
    delete_account(&pool, ANN).await;

    let mut accounts = edge::Server::new();
    accountsrpc::contacts_rpc::register_server(&mut accounts, Arc::new(Accounts));
    paymentsrpc::pages_rpc::register_server(&mut accounts, Arc::new(Payments));
    paymentsrpc::charges_rpc::register_server(&mut accounts, Arc::new(Payments));
    let accounts = accounts.listen("127.0.0.1:0".parse().unwrap(), &ca).expect("listen");
    let nobody = format!("127.0.0.1:{}", free_udp_port());
    for (gone, accounts, there) in [
        (vec![ANN], nobody, false),
        (vec![ANN, BOB], accounts.local_addr().to_string(), true),
    ] {
        let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
        let mut svc = spawn_svc(&dir, http_port, edge_port, &accounts, &dsn);
        wait_ready(&mut svc, http_port).await;
        let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
        let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
        let ctx = Context::new();
        for factory in giftcardsrpc::remote_factories() {
            factory(&ctx, caller.clone());
        }
        let cards = ctx
            .registry()
            .try_require::<dyn Cards>(giftcardsapi::cards_rpc::REGISTRY_KEY)
            .expect("remote_factories provides the cards");
        let holds = ctx
            .registry()
            .try_require::<dyn Holds>(giftcardsapi::holds_rpc::REGISTRY_KEY)
            .expect("remote_factories provides the holds");
        let mine = cards.my_cards(Identity::user(BOB)).await;
        let mine = mine.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
        let nothing = MyCards {
            cards: None,
            money_on_cards: Some(false),
        };
        assert_eq!(mine, nothing);
        let history = async |limit| {
            cards
                .card_history(Identity::user(BOB), CARD.into(), String::new(), limit)
                .await
        };
        assert_eq!(history(0).await.unwrap(), HistoryPage::default());
        assert_eq!(history(-1).await.unwrap_err().status, Status::Invalid);
        let add = async |user: &str, code: &str| cards.add_card(Identity::user(user), code.into()).await;
        if there {
            let code = card_with_a_code(caller.clone()).await;
            buy_and_get_the_mail(&pool, &ctx, caller.clone(), &svc).await;
            let refused = add(GUEST, &code).await.unwrap_err();
            assert!(refused.msg.starts_with(GUEST_ACCOUNT), "{refused:?}");
            let added = add(BOB, &code).await;
            let card = added.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text())).card;
            let mine = cards.my_cards(Identity::user(BOB)).await.unwrap();
            assert_eq!(mine.cards, Some(vec![card.clone()]));
            for key in ["paid", "unpaid"] {
                let new = NewHold {
                    key: key.into(),
                    card_id: card.id.clone(),
                    user_id: BOB.into(),
                    order_id: Some("an-order".into()),
                    currency: "PLN".into(),
                    at_most: 1_000,
                    least_left: 0,
                };
                let held = HoldAnswer::Held {
                    amount: 1_000,
                    number: Some(card.number.clone()),
                };
                assert_eq!(holds.hold(new).await.unwrap(), held);
            }
            let give_back = async |key: &str| holds.give_back("paid".into(), key.into(), 500).await.unwrap();
            assert_eq!(give_back("1").await, GiveBackAnswer::Returned);
            delete_account(&pool, BOB).await;
            wait_closed(&pool, &card.id, &svc).await;
            wait_forgotten(&pool, &svc).await;
            assert_eq!(give_back("2").await, GiveBackAnswer::CardClosed);
            assert_eq!(holds.release("unpaid".into()).await.unwrap(), ReleaseAnswer::Released);
            wait_closed(&pool, &card.id, &svc).await;
        } else {
            assert_eq!(add(BOB, "a code").await.unwrap_err().status, Status::Unavailable);
        }
        wait_marked(&pool, &gone, &svc).await;
    }

    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// The operator switches gift cards on and issues a card, over the edge as the portal in admin-svc does. The code comes back
/// once.
async fn card_with_a_code(caller: Arc<dyn Caller>) -> String {
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller);
    let manifest = portal.manifests().await.expect("the control-plane face").remove(0);
    let call = |action: &str, input: &[(&str, &str)]| {
        let declared = manifest.actions.iter().find(|a| a.id == action);
        InvokeCall {
            module: manifest.module.clone(),
            action: declared.expect("a declared action").id.clone(),
            entity: None,
            input: input.iter().map(|(k, v)| ((*k).into(), (*v).into())).collect(),
            expected_revision: Some(0),
            reason: Some("a complaint".into()),
            operator: "ola".into(),
            item: None,
            items: Vec::new(),
            request_id: Some("a form".into()),
        }
    };
    let on = portal
        .invoke(call("change-gift-card-settings", &[("enabled", "true")]))
        .await;
    assert!(matches!(on, Ok(InvokeOutcome::Ok { .. })), "{on:?}");
    let input = [
        ("to", "nobody yet, show me the code"),
        ("value", r#"{"amount":"50","currency":"PLN"}"#),
    ];
    let issue = call("issue-gift-card", &input);
    let issued = portal.invoke(issue.clone()).await.expect("a card over the edge");
    let InvokeOutcome::Ok { reveal: Some(code), .. } = issued else {
        panic!("the code is shown: {issued:?}");
    };
    let again = portal.invoke(issue).await;
    assert!(matches!(again, Ok(InvokeOutcome::NoOp { .. })), "{again:?}");
    code.value
}

async fn wait_closed(pool: &sqlx::PgPool, card: &str, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let closed = async || -> bool {
        sqlx::query_scalar("SELECT closed_at IS NOT NULL AND balance = 0 FROM giftcards.cards WHERE id = $1")
            .bind(card)
            .fetch_one(pool)
            .await
            .unwrap()
    };
    while !closed().await {
        assert!(Instant::now() < deadline, "not closed; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// BOB buys a card for today over the edge, the log tells the payment as payments-svc does, and the code goes out, twice. Then the
/// operator takes the sale back, and payments gives the money back.
async fn buy_and_get_the_mail(pool: &sqlx::PgPool, ctx: &Context, caller: Arc<dyn Caller>, svc: &SvcProcess) {
    sqlx::query(
        "INSERT INTO asyncevents.subscriptions \
           (subscription_id, topic, contract_version, state, cursor_generation, cursor_xid, cursor_tie, \
            spec_hash, start_kind, updated_at) \
         VALUES ('mail', 'mail.send_requested', 1, 'active', 0, '0'::xid8, 0, 'test', 'genesis', now())",
    )
    .execute(pool)
    .await
    .unwrap();
    let sell = InvokeCall {
        module: "giftcards".into(),
        action: "change-gift-card-selling".into(),
        entity: None,
        input: [("enabled", "true"), ("amounts", "50")]
            .map(|(k, v)| (k.into(), v.into()))
            .into(),
        expected_revision: Some(0),
        reason: None,
        operator: "ola".into(),
        item: None,
        items: Vec::new(),
        request_id: None,
    };
    let portal = controlplanerpc::control_plane_rpc::Client::new(caller);
    let sold = portal.invoke(sell.clone()).await;
    assert!(matches!(sold, Ok(InvokeOutcome::Ok { .. })), "{sold:?}");
    let sales = ctx
        .registry()
        .try_require::<dyn Sales>(giftcardsapi::sales_rpc::REGISTRY_KEY)
        .expect("remote_factories provides the sales");
    let offer = sales.selling().await.unwrap().offer.expect("cards are sold");
    let asked = NewPurchase {
        amount: offer.amounts[0],
        currency: offer.currency,
        recipient_email: "eva@mail.example".into(),
        recipient_name: "Eva".into(),
        message: String::new(),
        day: offer.first_day,
        language: "en".into(),
        return_url: "https://shop.example/".into(),
    };
    let bought = sales.buy_card(Identity::user(BOB), CARD.into(), asked).await;
    let bought = bought.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
    assert_eq!(bought.url, Some(format!("/pay/{}", bought.id)));

    let paid = ChargeChanged {
        charge_id: "a-charge".into(),
        caller: "giftcards".into(),
        key: bought.id.clone(),
        user_id: BOB.into(),
        change: ChargeChange::Succeeded,
        provider: "fake".into(),
        amount: bought.amount,
        currency: bought.currency,
    };
    emit(pool, &paymentsevents::CHARGE_CHANGED, &paid).await;
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let state = async || {
        let found = sales.purchase(Identity::user(BOB), bought.id.clone()).await;
        found.unwrap().purchase.expect("the purchase").state
    };
    while state().await != PurchaseState::Sent {
        assert!(Instant::now() < deadline, "not sent; log:\n{}", svc.log_text());
        sqlx::query("UPDATE giftcards.purchases SET due_at = now() WHERE state = 'paid'")
            .execute(pool)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let mail: String =
        sqlx::query_scalar("SELECT payload::text FROM asyncevents.events WHERE topic = 'mail.send_requested'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(
        mail.contains("Hello, Eva!") && mail.contains("eva@mail.example"),
        "a mail for Eva"
    );
    assert!(!svc.log_text().contains("eva@mail.example"), "the address is logged");

    let again = sales
        .send_again(Identity::user(BOB), bought.id.clone(), "ewa@mail.example".into(), 3)
        .await;
    assert_eq!(again.unwrap().purchase.expect("the purchase").sends_left, Some(2));
    let take_back = InvokeCall {
        action: "take-back-gift-card-sale".into(),
        input: Default::default(),
        reason: Some("a complaint".into()),
        item: Some(bought.id.clone()),
        ..sell
    };
    let taken = portal.invoke(take_back).await;
    assert!(matches!(taken, Ok(InvokeOutcome::Ok { .. })), "{taken:?}");
    assert_eq!(state().await, PurchaseState::TakenBack);
    let given_back = async || -> bool {
        sqlx::query_scalar("SELECT state = 'made' FROM giftcards.sale_returns")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    while !given_back().await {
        assert!(Instant::now() < deadline, "not given back; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn wait_forgotten(pool: &sqlx::PgPool, svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let forgotten = async || -> bool {
        sqlx::query_scalar("SELECT num_nonnulls(user_id, recipient_email, recipient_name) = 0 FROM giftcards.purchases")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    while !forgotten().await {
        assert!(Instant::now() < deadline, "not forgotten; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Logs the deletion of an account, as accounts does.
async fn delete_account(pool: &sqlx::PgPool, user: &str) {
    let deleted = accountsevents::UserDeleted {
        user_id: user.into(),
        handle: "Gone#0000".into(),
    };
    emit(pool, &accountsevents::USER_DELETED, &deleted).await;
}

async fn emit<T: serde::Serialize + Send + Sync + 'static>(pool: &sqlx::PgPool, topic: &bus::EventType<T>, event: &T) {
    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let mut tx = pool.begin().await.unwrap();
    bus.emit_tx(AnyTx::new(&mut *tx), topic, event).await.unwrap();
    tx.commit().await.unwrap();
}

async fn wait_marked(pool: &sqlx::PgPool, users: &[&str], svc: &SvcProcess) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let marked = async || -> Vec<String> {
        sqlx::query_scalar("SELECT user_id FROM giftcards.purged_users ORDER BY user_id")
            .fetch_all(pool)
            .await
            .unwrap()
    };
    while marked().await != users {
        assert!(Instant::now() < deadline, "not marked; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A process that serves no gift cards: the question fails and is never answered with "switched off".
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_does_not_know_the_call_gives_an_error() {
    let ca = edge::DevCA::generate().expect("dev ca");
    let peer = edge::Server::new()
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen");
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(peer.local_addr(), &ca).await.expect("dial"));
    let answer = giftcardsrpc::cards_rpc::Client::new(caller.clone())
        .my_cards(Identity::user(BOB))
        .await;
    assert_eq!(answer.unwrap_err().status, Status::NotFound);
    let answer = giftcardsrpc::holds_rpc::Client::new(caller).release("a".into()).await;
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
