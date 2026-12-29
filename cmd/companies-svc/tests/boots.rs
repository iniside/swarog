//! The real companies-svc binary against an empty database of its own: it migrates, gets ready once it reaches
//! the edge of its `accounts` and answers over its own edge, as gateway-svc and another module's process call it.
//! Its subscriptions take the state of a request for approval and the deletion of an account from the log, and its
//! worker mails the people of the request.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use accountsapi::{Contacts, UserContact};
use async_trait::async_trait;
use bus::AnyTx;
use companiesapi::{Buyer, CompanyDirectory, CompanyRole, OrderLimit, NOT_A_MANAGER, NO_INVITATION};
use lifecycle::Context;
use opsapi::{Caller, Error, Identity, Status};

const ANN: &str = "00000000-0000-4000-8000-00000000000a";
const BOB: &str = "00000000-0000-4000-8000-00000000000b";
const DAN: &str = "00000000-0000-4000-8000-00000000000d";
const EVE: &str = "00000000-0000-4000-8000-00000000000e";
const GUS: &str = "00000000-0000-4000-8000-00000000000c";
const NUMBER: &str = "5260250274";

/// The `accounts` companies-svc dials: everybody has verified the address of Gus and reads Polish.
struct Addresses;

#[async_trait]
impl Contacts for Addresses {
    async fn contact_of(&self, _user_id: String) -> Result<UserContact, Error> {
        Ok(UserContact::Address {
            email: "gus@mail.example".into(),
            verified: true,
            language: "pl".into(),
            guest: Some(false),
        })
    }
}

const BOOT_HANG_GUARD: Duration = Duration::from_secs(60);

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
    std::net::TcpListener::bind("127.0.0.1:0")
        .expect("probe tcp port")
        .local_addr()
        .expect("tcp local addr")
        .port()
}

fn free_udp_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .expect("probe udp port")
        .local_addr()
        .expect("udp local addr")
        .port()
}

fn spawn_svc(dir: &Path, http_port: u16, edge_port: u16, accounts: SocketAddr, dsn: &str) -> SvcProcess {
    let log = dir.join("companies.log");
    let out = std::fs::File::create(&log).expect("create log");
    let err = out.try_clone().expect("clone log handle");
    let child = Command::new(env!("CARGO_BIN_EXE_companies-svc"))
        .env_remove("ORCHESTRATOR_URL")
        .env("PORT", format!("127.0.0.1:{http_port}"))
        .env("EDGE_ADDR", format!("127.0.0.1:{edge_port}"))
        .env("EDGE_CA_CERT", dir.join("ca.pem"))
        .env("EDGE_CA_KEY", dir.join("ca.key"))
        .env("ACCOUNTS_EDGE_ADDR", accounts.to_string())
        .env("COMPANIES_SHOP_BASE_URL", "https://shop.example/kovan/")
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "2")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn companies-svc binary");
    SvcProcess { child, log }
}

async fn wait_ready(svc: &mut SvcProcess, http_port: u16) {
    let http = reqwest::Client::new();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = svc.child.try_wait().expect("poll child") {
            panic!(
                "companies-svc exited before it was ready ({exit}); log:\n{}",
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
async fn companies_svc_answers_over_its_edge_and_a_deleted_account_leaves_its_company() {
    let Some(shared) = testdb::test_pool().await else {
        return;
    };
    let database: String =
        sqlx::query_scalar("SELECT 'companies_svc_test_' || replace(gen_random_uuid()::text, '-', '')")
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

    let dir = std::env::temp_dir().join(format!("companies-svc-boots-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let ca = edge::DevCA::generate().expect("dev ca");
    ca.write_pem(
        dir.join("ca.pem").to_str().unwrap(),
        dir.join("ca.key").to_str().unwrap(),
    )
    .expect("write dev ca");
    let (http_port, edge_port) = (free_tcp_port(), free_udp_port());
    let mut accounts = edge::Server::new();
    accountsrpc::contacts_rpc::register_server(&mut accounts, Arc::new(Addresses));
    let accounts = accounts
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen as accounts");
    let mut svc = spawn_svc(&dir, http_port, edge_port, accounts.local_addr(), &dsn);
    wait_ready(&mut svc, http_port).await;

    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect(&dsn)
        .await
        .unwrap();
    let company: String = sqlx::query_scalar(
        "INSERT INTO companies.companies (name, tax_number, line1, line2, postal_code, city, country, active) \
         VALUES ('Alfa', $1, 'Prosta 1', '', '00-001', 'Warszawa', 'PL', true) RETURNING id",
    )
    .bind(NUMBER)
    .fetch_one(&pool)
    .await
    .unwrap();
    let add = async |user: &str, role: &str| -> String {
        sqlx::query_scalar("SELECT companies.add_person($1, $2, $3, NULL, 50, 200)")
            .bind(&company)
            .bind(user)
            .bind(role)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for (user, role) in [(ANN, "buyer"), (BOB, "buyer"), (DAN, "manager"), (EVE, "accountant")] {
        assert_eq!(add(user, role).await, "added");
    }

    let addr = format!("127.0.0.1:{edge_port}").parse().unwrap();
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(addr, &ca).await.expect("dial the edge"));
    let ctx = Context::new();
    for factory in companiesrpc::remote_factories() {
        factory(&ctx, caller.clone());
    }
    let directory = ctx
        .registry()
        .try_require::<dyn CompanyDirectory>(companiesapi::company_directory_rpc::REGISTRY_KEY)
        .expect("remote_factories provides the directory");
    let buyer = companiesrpc::buyer_rpc::Client::new(caller);

    let mine = async |user: &str| {
        let list = buyer.my_companies(Identity::user(user.to_string())).await;
        list.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text())).items
    };
    let may_buy = async |user: &str| {
        let answer = directory.company_for_buyer(user.to_string(), company.clone()).await;
        answer.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()))
    };
    let role = async |user: &str| {
        let answer = directory.company_role(user.to_string(), company.clone()).await;
        answer.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()))
    };
    assert_eq!(role(EVE).await, Some(CompanyRole::Accountant));
    assert_eq!(may_buy(EVE).await, None);
    let told = buyer.my_memberships(Identity::user(EVE)).await.unwrap().items;
    assert_eq!((told.len(), told[0].role), (1, CompanyRole::Accountant));
    let strange = buyer.company_people(Identity::user(NUMBER), company.clone()).await;
    assert_eq!(strange.unwrap_err().status, Status::NotFound);

    let seen = mine(ANN).await;
    assert_eq!((seen.len(), seen[0].tax_number.as_str()), (1, NUMBER));
    assert_eq!(may_buy(ANN).await.as_ref(), Some(&seen[0]));
    assert_eq!(may_buy(NUMBER).await, None);
    let found = directory.company_by_number("526-025-02-74".into()).await.unwrap();
    assert_eq!(
        found.map(|found| (found.company, found.active)),
        Some((seen[0].clone(), true))
    );
    assert_eq!(directory.company_by_number("1234563218".into()).await.unwrap(), None);

    let limit = OrderLimit {
        amount: 50_000,
        currency: "PLN".into(),
    };
    let set_limit = async |by: &str| {
        let who = Identity::user(by);
        let call = buyer.set_person_limit(who, company.clone(), BOB.into(), limit.clone());
        call.await
    };
    set_limit(DAN).await.unwrap();
    assert_eq!(may_buy(BOB).await.unwrap().order_limit, Some(limit.clone()));
    let refused = set_limit(ANN).await.unwrap_err();
    assert_eq!(refused.status, Status::Forbidden);
    assert!(refused.msg.starts_with(NOT_A_MANAGER), "{}", refused.msg);

    let invite = async |by: &str| {
        let (name, email, role) = ("Gus".into(), "gus@mail.example".into(), CompanyRole::Accountant);
        let who = Identity::user(by);
        let call = buyer.invite_person(who, company.clone(), Some(name), Some(email), Some(role), None, None);
        call.await
    };
    assert_eq!(invite(ANN).await.unwrap_err().status, Status::Forbidden);
    let made = invite(DAN)
        .await
        .unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
    let open = buyer.company_invitations(Identity::user(DAN), company.clone()).await;
    let open = open.unwrap();
    assert_eq!((open.items, open.can_invite), (vec![made.clone()], true));
    let mailed = "SELECT payload->>'to' FROM asyncevents.events WHERE topic = 'mail.send_requested'";
    let mailed: Vec<String> = sqlx::query_scalar(mailed).fetch_all(&pool).await.unwrap();
    assert_eq!(mailed, ["gus@mail.example"]);
    let withdrawn = buyer
        .withdraw_invitation(Identity::user(DAN), company.clone(), made.id)
        .await;
    withdrawn.unwrap();

    invite(DAN).await.unwrap();
    let body = "SELECT payload->>'body' FROM asyncevents.events WHERE topic = 'mail.send_requested' \
                 ORDER BY producer_xid DESC, tie_breaker DESC LIMIT 1";
    let body: String = sqlx::query_scalar(body).fetch_one(&pool).await.unwrap();
    let (_, link) = body.split_once("#/invitation?token=").expect("a link");
    let token = link.lines().next().unwrap().to_owned();
    let offered = buyer.look_at_invitation(token.clone()).await.unwrap();
    assert_eq!(offered.role, CompanyRole::Accountant);
    let accepted = buyer.accept_invitation(Identity::user(GUS), token.clone()).await;
    let accepted = accepted.unwrap_or_else(|e| panic!("{e:?}; log:\n{}", svc.log_text()));
    assert_eq!(
        (accepted.company_id.as_str(), accepted.joined),
        (company.as_str(), true)
    );
    assert_eq!(role(GUS).await, Some(CompanyRole::Accountant));
    let used = buyer.look_at_invitation(token.clone()).await.unwrap_err();
    assert!(used.msg.starts_with(NO_INVITATION), "{}", used.msg);
    let log = svc.log_text();
    assert!(!log.contains(&token) && !log.contains("mail.example"), "{log}");
    sqlx::query("UPDATE companies.invitations SET ended_at = now() - interval '31 days'")
        .execute(&pool)
        .await
        .unwrap();

    let transport = asyncevents::testing::transport(pool.clone());
    let bus = bus::Bus::with_transport(transport.handle());
    let mut tx = pool.begin().await.unwrap();
    for state in [
        storeevents::CompanyApprovalState::Waiting,
        storeevents::CompanyApprovalState::Approved,
    ] {
        let changed = storeevents::CompanyApprovalChanged {
            approval_id: NUMBER.into(),
            company_id: company.clone(),
            user_id: ANN.into(),
            revision: 1,
            state,
        };
        bus.emit_tx(AnyTx::new(&mut *tx), &storeevents::COMPANY_APPROVAL_CHANGED, &changed)
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let told = async || -> Vec<(String, String)> {
        sqlx::query_as("SELECT state, user_id FROM companies.approval_mails ORDER BY state")
            .fetch_all(&pool)
            .await
            .unwrap()
    };
    let to_dan = ("waiting".to_owned(), DAN.to_owned());
    while told().await != [("approved".to_owned(), ANN.to_owned()), to_dan.clone()] {
        assert!(
            Instant::now() < deadline,
            "{:?}; log:\n{}",
            told().await,
            svc.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let news = "SELECT payload->>'subject' FROM asyncevents.events \
                 WHERE topic = 'mail.send_requested' AND payload->>'kind' = 'company-approval' ORDER BY 1";
    let both = ["Prośba o zgodę na zamówienie: Alfa", "Zgoda na zamówienie: Alfa"];
    while sqlx::query_scalar::<_, String>(news).fetch_all(&pool).await.unwrap() != both {
        assert!(Instant::now() < deadline, "not mailed; log:\n{}", svc.log_text());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let mut tx = pool.begin().await.unwrap();
    for user in [ANN, EVE] {
        let deleted = accountsevents::UserDeleted {
            user_id: user.into(),
            handle: "Gone#0000".into(),
        };
        bus.emit_tx(AnyTx::new(&mut *tx), &accountsevents::USER_DELETED, &deleted)
            .await
            .unwrap();
    }
    let fire = schedulerevents::Fired {
        name: schedulerevents::schedule_names::USER_PURGE.into(),
    };
    bus.emit_tx(AnyTx::new(&mut *tx), &schedulerevents::FIRED, &fire)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    let addresses = "SELECT count(email) FROM companies.invitations";
    while may_buy(ANN).await.is_some()
        || role(EVE).await.is_some()
        || told().await != [to_dan.clone()]
        || sqlx::query_scalar::<_, i64>(addresses).fetch_one(&pool).await.unwrap() > 0
    {
        assert!(
            Instant::now() < deadline,
            "still in the company, or an address or a mail is kept; log:\n{}",
            svc.log_text()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(mine(ANN).await.is_empty());
    assert_eq!(mine(BOB).await, seen);
    assert_eq!(add(ANN, "buyer").await, "purged");

    drop(svc);
    pool.close().await;
    drop_database(&shared, &database).await;
    let _ = std::fs::remove_dir_all(&dir);
}

/// A process that serves no companies: the question fails and is never answered with "no".
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_does_not_know_the_call_gives_an_error() {
    let ca = edge::DevCA::generate().expect("dev ca");
    let peer = edge::Server::new()
        .listen("127.0.0.1:0".parse().unwrap(), &ca)
        .expect("listen");
    let caller: Arc<dyn Caller> = Arc::new(edge::Client::dial(peer.local_addr(), &ca).await.expect("dial"));
    let directory = companiesrpc::company_directory_rpc::Client::new(caller);
    let answer = directory.company_for_buyer(ANN.into(), BOB.into()).await;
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
