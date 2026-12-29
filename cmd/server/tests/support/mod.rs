//! The real monolith as a child process over an empty database of its own.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BOOT_HANG_GUARD: Duration = Duration::from_secs(120);

pub struct ServerProcess {
    child: Child,
    log: PathBuf,
}

impl ServerProcess {
    pub fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_else(|e| format!("<unreadable log: {e}>"))
    }
}

impl Drop for ServerProcess {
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

fn spawn_server(dir: &Path, port: u16, dsn: &str, extra: &[(&str, &str)]) -> ServerProcess {
    let log = dir.join("server.log");
    let out = std::fs::File::create(&log).expect("create server log");
    let err = out.try_clone().expect("clone server log handle");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_server"));
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        let ambient = [
            "TLS_",
            "CLIENT_",
            "RATE_LIMIT_",
            "EDGE_CA_",
            "ACME_",
            "MAIL_",
            "LORE_",
            "LOREHUB_",
            "STORE_",
            "SHIPPING_",
            "ERP_",
            "SHOP_",
            "WISHES_",
            "COMPANIES_",
            "PAYMENTS_",
            "SUBSCRIPTIONS_",
        ];
        if ambient.iter().any(|prefix| key.starts_with(prefix)) {
            cmd.env_remove(&key);
        }
    }
    let child = cmd
        .env("TLS_MODE", "off")
        .env("PORT", format!("127.0.0.1:{port}"))
        .env("CLIENT_EDGE_ADDR", format!("127.0.0.1:{}", free_udp_port()))
        .env("DATABASE_URL", dsn)
        .env("DATABASE_POOL_MAX_CONNECTIONS", "8")
        .env("ACCOUNTS_SIGNING_KEK", testdb::DEV_ACCOUNTS_SIGNING_KEK)
        .env("WEBHOOKS_SECRETS_KEK", testdb::DEV_WEBHOOKS_SECRETS_KEK)
        .env("ACCOUNTS_DEV_SEED", "1")
        .env("APIKEYS_DEV_SEED", "1")
        // lorehub's migrate requires it; the value is processctl::PROOF_LORE_LOGIN_AUDIENCE.
        .env("LORE_LOGIN_AUDIENCE", "lore-cli")
        .env("MAIL_PROVIDER", "log")
        .env("MAIL_FROM", "dev@localhost")
        .env("ERP_PROVIDER", "fake")
        .env("WISHES_SHOP_BASE_URL", "https://shop.example/kovan/")
        .envs(extra.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("spawn server binary");
    ServerProcess { child, log }
}

/// Waits for `/readyz` 200: the gateway then holds a token-state snapshot, so a bearer is checked.
async fn wait_ready(server: &mut ServerProcess, http: &reqwest::Client, origin: &str) {
    let deadline = Instant::now() + BOOT_HANG_GUARD;
    loop {
        if let Some(exit) = server.child.try_wait().expect("poll server child") {
            panic!(
                "server exited before it was ready ({exit}); log:\n{}",
                server.log_text()
            );
        }
        let last = match http.get(format!("{origin}/readyz")).send().await {
            Ok(resp) if resp.status().is_success() => return,
            Ok(resp) => format!("{} {}", resp.status(), resp.text().await.unwrap_or_default()),
            Err(e) => e.to_string(),
        };
        assert!(
            Instant::now() < deadline,
            "not ready within {BOOT_HANG_GUARD:?} (last: {last}); log:\n{}",
            server.log_text()
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// A ready monolith on `origin`.
pub struct Monolith {
    pub server: ServerProcess,
    pub http: reqwest::Client,
    pub origin: String,
    /// One connection to its database.
    pub pool: sqlx::PgPool,
    shared: sqlx::PgPool,
    database: String,
    dir: PathBuf,
}

impl Monolith {
    /// Boots it on a new database named after `tag`; `None` without a local Postgres.
    // Each test compiles this file for itself, and one may only need `boot_with`.
    #[allow(dead_code)]
    pub async fn boot(tag: &str) -> Option<Monolith> {
        Monolith::boot_with(tag, &[]).await
    }

    /// [`Monolith::boot`] with these variables on top.
    pub async fn boot_with(tag: &str, extra: &[(&str, &str)]) -> Option<Monolith> {
        let shared = testdb::test_pool().await?;
        let database: String =
            sqlx::query_scalar("SELECT 'server_' || $1 || '_' || replace(gen_random_uuid()::text, '-', '')")
                .bind(tag)
                .fetch_one(&shared)
                .await
                .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
            .execute(&shared)
            .await
            .unwrap();
        let shared_dsn = testdb::dsn();
        let (server_part, _) = shared_dsn.rsplit_once('/').expect("a DSN names a database");
        let dsn = format!("{server_part}/{database}?sslmode=disable");

        let dir = std::env::temp_dir().join(format!("server-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("mk temp dir");
        let port = free_tcp_port();
        let origin = format!("http://127.0.0.1:{port}");
        let mut server = spawn_server(&dir, port, &dsn, extra);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("http client");
        wait_ready(&mut server, &http, &origin).await;
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&dsn)
            .await
            .unwrap();
        Some(Monolith {
            server,
            http,
            origin,
            pool,
            shared,
            database,
            dir,
        })
    }

    /// A new guest's session: `token` and `user_id`.
    pub async fn guest(&self) -> serde_json::Value {
        let resp = self
            .http
            .post(format!("{}/accounts/guest", self.origin))
            .header("X-Api-Key", "dev-key-server")
            .json(&serde_json::json!({"clientId": "dev-game"}))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let guest = resp.json().await.expect("guest session");
        assert_eq!(status, 201, "{guest}; log:\n{}", self.server.log_text());
        guest
    }

    /// Stops the server and drops its database.
    pub async fn down(self) {
        drop(self.server);
        self.pool.close().await;
        drop_database(&self.shared, &self.database).await;
        let _ = std::fs::remove_dir_all(&self.dir);
    }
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
