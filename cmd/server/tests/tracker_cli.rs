//! The tracker CLI end to end against the real monolith (dev seeds on): a parent signed in by
//! password as `dev-game` creates an agent and issues it a session through the CLI, and the agent
//! works an item through the CLI with `--json`. Every write the agent makes must land in the
//! database with `on_behalf_of` = the parent, which only holds when the agent's session reaches
//! tracker as the agent (the issued session) and tracker resolves its parent; a CLI that sent the
//! parent's token, or an agent profile minted for another client, fails the asserts below.
//!
//! `#[ignore]`d: it needs a prebuilt CLI, `cargo build -p tracker-cli`, named by `TRACKER_CLI_BIN`
//! (`server` takes no dependency on the CLI, archcheck forbids it). Run it with
//! `TRACKER_CLI_BIN=target/debug/tracker.exe cargo test -p server --test tracker_cli -- --ignored`
//! (`docs/reference/testing.md`). Device login is a browser step, covered by the CLI's stub tests.

use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use sqlx::PgPool;
use trackerapi::{AUTHZ_KIND, CONTRIBUTOR_ROLE, LINK_DISCOVERED_FROM, PROJECT_CREATOR_ROLE, SOURCE_DISCOVERED};

const BOOT_HANG_GUARD: Duration = Duration::from_secs(90);
const DECLARE_HANG_GUARD: Duration = Duration::from_secs(60);
const API_KEY: &str = "dev-key-server";
const PARENT_CLIENT: &str = "dev-game";
const AGENT_CLIENT: &str = "tracker-cli";
const SESSION_ID: &str = "tracker-cli-e2e-session";
const TITLE: &str = "Wire the tracker CLI end to end";
const DISTINCT_BECAUSE: &str = "the CLI half, not the server half";

struct ServerProcess {
    child: Child,
    log: PathBuf,
}

impl ServerProcess {
    fn log_text(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_else(|e| format!("<unreadable log: {e}>"))
    }
}

impl Drop for ServerProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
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

fn nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_nanos()
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("clock").as_secs()
}

/// A project key (2-10 uppercase letters) no earlier run took.
fn project_key() -> String {
    let mut n = nanos();
    let mut key = String::from("CLI");
    for _ in 0..7 {
        key.push((b'A' + (n % 26) as u8) as char);
        n /= 26;
    }
    key
}

fn spawn_server(dir: &Path, port: u16) -> ServerProcess {
    let log = dir.join("server.log");
    let out = std::fs::File::create(&log).expect("create server log");
    let err = out.try_clone().expect("clone server log handle");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_server"));
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        if key.starts_with("TLS_")
            || key.starts_with("CLIENT_")
            || key.starts_with("RATE_LIMIT_")
            || key.starts_with("EDGE_CA_")
            || key.starts_with("ACME_")
            || key.starts_with("MAIL_")
            || key.starts_with("LORE_")
            || key.starts_with("LOREHUB_")
        {
            cmd.env_remove(&key);
        }
    }
    cmd.env("TLS_MODE", "off")
        .env("PORT", format!("127.0.0.1:{port}"))
        .env("CLIENT_EDGE_ADDR", format!("127.0.0.1:{}", free_udp_port()))
        .env("DATABASE_URL", testdb::dsn())
        .env("ACCOUNTS_SIGNING_KEK", testdb::DEV_ACCOUNTS_SIGNING_KEK)
        .env("WEBHOOKS_SECRETS_KEK", testdb::DEV_WEBHOOKS_SECRETS_KEK)
        .env("ACCOUNTS_DEV_SEED", "1")
        .env("APIKEYS_DEV_SEED", "1")
        .env("ACCOUNTS_OPEN_REGISTRATION", "1")
        // lorehub's migrate requires it; the value is processctl::PROOF_LORE_LOGIN_AUDIENCE.
        .env("LORE_LOGIN_AUDIENCE", "lore-cli")
        .env("DATABASE_POOL_MAX_CONNECTIONS", "8")
        .env("MAIL_PROVIDER", "log")
        .env("MAIL_FROM", "dev@localhost")
        .env("ERP_PROVIDER", "fake");
    let child = cmd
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
        if Instant::now() >= deadline {
            panic!(
                "{origin}/readyz not 200 within {BOOT_HANG_GUARD:?} (last: {last}); log:\n{}",
                server.log_text()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn post(http: &reqwest::Client, url: String, bearer: Option<&str>, body: Value) -> (u16, Value) {
    let mut request = http.post(&url).header("X-Api-Key", API_KEY).json(&body);
    if let Some(token) = bearer {
        request = request.bearer_auth(token);
    }
    let resp = request.send().await.unwrap_or_else(|e| panic!("POST {url}: {e}"));
    let status = resp.status().as_u16();
    let text = resp.text().await.expect("response body");
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text)))
}

/// The `tracker` binary under its own config root, with the harness session variables pinned.
struct Cli {
    bin: PathBuf,
    root: PathBuf,
}

struct Ran {
    code: i32,
    json: Value,
    stderr: String,
}

impl Cli {
    fn run(&self, args: &[&str]) -> Ran {
        let mut cmd = Command::new(&self.bin);
        for name in [
            "TRACKER_PROFILE",
            "TRACKER_CLAIM",
            "TRACKER_ON_BEHALF_OF",
            "TRACKER_MODEL",
            "CODEX_THREAD_ID",
            "CLAUDE_CODE_SESSION_ID",
        ] {
            cmd.env_remove(name);
        }
        let output = cmd
            .args(args)
            .env("TRACKER_CONFIG_DIR", &self.root)
            .env("TRACKER_SESSION_ID", SESSION_ID)
            .stdin(Stdio::null())
            .output()
            .unwrap_or_else(|e| panic!("run {}: {e}", self.bin.display()));
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let json = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
            panic!("tracker {args:?}: stdout is not one JSON document ({e}): {stdout:?}; stderr: {stderr}")
        });
        Ran {
            code: output.status.code().unwrap_or(-1),
            json,
            stderr,
        }
    }

    /// The plain-text run: exit code, stdout, stderr (no `--json`).
    fn text(&self, args: &[&str]) -> (i32, String, String) {
        let output = Command::new(&self.bin)
            .args(args)
            .env_remove("TRACKER_PROFILE")
            .env_remove("TRACKER_CLAIM")
            .env_remove("TRACKER_ON_BEHALF_OF")
            .env_remove("TRACKER_MODEL")
            .env_remove("CODEX_THREAD_ID")
            .env_remove("CLAUDE_CODE_SESSION_ID")
            .env("TRACKER_CONFIG_DIR", &self.root)
            .env("TRACKER_SESSION_ID", SESSION_ID)
            .stdin(Stdio::null())
            .output()
            .unwrap_or_else(|e| panic!("run {}: {e}", self.bin.display()));
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&output.stdout).into_owned(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    }

    /// Runs the plain-text form and expects exit `code`; returns stdout.
    fn say(&self, code: i32, args: &[&str]) -> String {
        let (got, stdout, stderr) = self.text(args);
        assert_eq!(
            got, code,
            "tracker {args:?}: exit {got} (want {code}); stdout {stdout}; stderr {stderr}"
        );
        stdout
    }

    /// Runs and expects exit `code`.
    fn expect(&self, code: i32, args: &[&str]) -> Value {
        let ran = self.run(args);
        assert_eq!(
            ran.code, code,
            "tracker {args:?}: exit {} (want {code}); stdout {}; stderr {}",
            ran.code, ran.json, ran.stderr
        );
        ran.json
    }

    fn read(&self, relative: &str) -> Value {
        let path = self.root.join(relative);
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    fn write(&self, relative: &str, value: &Value) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().expect("parent dir")).expect("mk config dir");
        std::fs::write(&path, serde_json::to_vec_pretty(value).expect("encode")).expect("write config file");
    }
}

fn str_of<'a>(value: &'a Value, path: &str) -> &'a str {
    value
        .pointer(path)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("no string at {path} in {value}"))
}

/// The parent's global `project-creator` role on `tracker`, as `authzctl grant-global` writes a
/// global role; retried until tracker's background catalog declaration has landed the role.
async fn grant_project_creator(pool: &PgPool, user: &str, server: &ServerProcess) {
    let deadline = Instant::now() + DECLARE_HANG_GUARD;
    loop {
        let done = sqlx::query(
            "INSERT INTO authz.global_roles (kind, principal_kind, principal_id, role) \
             VALUES ($1, 'user', $2, $3)",
        )
        .bind(AUTHZ_KIND)
        .bind(user)
        .bind(PROJECT_CREATOR_ROLE)
        .execute(pool)
        .await;
        match done {
            Ok(_) => return,
            Err(e) if Instant::now() >= deadline => {
                panic!(
                    "no tracker project-creator role within {DECLARE_HANG_GUARD:?} ({e}); log:\n{}",
                    server.log_text()
                )
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "spawns the monolith and the prebuilt CLI: set TRACKER_CLI_BIN and pass --ignored"]
async fn the_cli_runs_an_agent_through_a_project_on_behalf_of_its_parent() {
    let bin = PathBuf::from(std::env::var("TRACKER_CLI_BIN").unwrap_or_else(|_| {
        panic!("TRACKER_CLI_BIN is unset: run `cargo build -p tracker-cli` and set it to target/debug/tracker(.exe)")
    }));
    assert!(
        bin.is_file(),
        "TRACKER_CLI_BIN={} is no file: run `cargo build -p tracker-cli`",
        bin.display()
    );
    let Some(pool) = testdb::test_pool().await else {
        return;
    };

    let dir = std::env::temp_dir().join(format!("server-tracker-cli-{}-{}", std::process::id(), nanos()));
    std::fs::create_dir_all(&dir).expect("mk temp dir");
    let port = free_port();
    let origin = format!("http://127.0.0.1:{port}");
    let mut server = spawn_server(&dir, port);
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .expect("http client");
    wait_ready(&mut server, &http, &origin).await;

    // The dev key every CLI call sends must admit the accounts and tracker ops.
    let policy: String = sqlx::query_scalar(
        "SELECT r.policy FROM apikeys.keys k JOIN apikeys.roles r ON r.name = k.role WHERE k.name = 'dev-server'",
    )
    .fetch_one(&pool)
    .await
    .expect("dev-server key policy");
    assert_eq!(policy, "full", "{API_KEY} must admit accounts.*Agent and tracker.*");

    // The parent: registered and signed in by password as dev-game.
    let email = format!("tracker-cli-e2e-{}@example.test", nanos());
    let password = "Tracker CLI e2e password 1";
    let register =
        json!({ "email": email, "password": password, "displayName": "CLI Parent", "clientId": PARENT_CLIENT });
    let (status, answer) = post(&http, format!("{origin}/accounts/register"), None, register).await;
    assert_eq!(status, 201, "register: {answer}");
    let login = json!({ "email": email, "password": password, "clientId": PARENT_CLIENT });
    let (status, signed_in) = post(&http, format!("{origin}/accounts/login"), None, login).await;
    assert_eq!(status, 200, "login: {signed_in}");
    let parent_id = str_of(&signed_in, "/user_id").to_string();
    let login_token = str_of(&signed_in, "/token").to_string();
    let login_refresh = str_of(&signed_in, "/refresh_token").to_string();
    assert!(
        !login_refresh.is_empty(),
        "dev-game must hold the refresh grant: {signed_in}"
    );

    grant_project_creator(&pool, &parent_id, &server).await;
    let key = project_key();
    let project = json!({ "key": key, "name": "CLI end to end", "description": "", "public": false });
    let (status, created) = post(&http, format!("{origin}/tracker/projects"), Some(&login_token), project).await;
    assert_eq!(status, 201, "create project: {created}");
    let project_id = str_of(&created, "/id").to_string();

    // The parent's profile and tokens in the CLI's documented files. The access token is
    // written as expired, so the first call refreshes at /accounts/oidc/token under the lock.
    let cli = Cli {
        bin,
        root: dir.join("tracker"),
    };
    cli.write(
        "profiles/parent.json",
        &json!({ "gateway": origin, "api_key": API_KEY, "client_id": PARENT_CLIENT, "project": key }),
    );
    cli.write(
        "tokens/parent.json",
        &json!({ "access_token": login_token, "refresh_token": login_refresh, "expires_at": now_secs() - 1 }),
    );

    // The parent files the item the agent picks up; the profile's project key resolves to its id.
    let seeded = cli.expect(
        0,
        &[
            "--profile",
            "parent",
            "--json",
            "create",
            TITLE,
            "--type",
            "chore",
            "--no-claim",
        ],
    );
    let seeded_key = str_of(&seeded, "/created/key").to_string();
    let rotated = cli.read("tokens/parent.json");
    assert_ne!(
        str_of(&rotated, "/refresh_token"),
        login_refresh,
        "the expired parent token was not refreshed: {rotated}"
    );
    assert!(
        rotated["expires_at"].as_u64().expect("expires_at") > now_secs(),
        "refreshed expiry: {rotated}"
    );
    assert_eq!(
        cli.read("profiles/parent.json")["projects"][&key],
        json!(project_id),
        "the key->uuid cache"
    );

    // The parent creates its agent and issues it a session into profile "agent".
    let agent = cli.expect(0, &["--profile", "parent", "--json", "agent", "create", "reviewer"]);
    let agent_id = str_of(&agent, "/id").to_string();
    let agent_handle = str_of(&agent, "/handle").to_string();
    let listed = cli.expect(0, &["--profile", "parent", "--json", "agent", "list"]);
    assert!(
        listed["agents"]
            .as_array()
            .expect("agents")
            .iter()
            .any(|known| known["id"] == json!(agent_id)),
        "agent list: {listed}"
    );
    let parent_bearer = str_of(&cli.read("tokens/parent.json"), "/access_token").to_string();
    let member = json!({ "handle": agent_handle, "role": CONTRIBUTOR_ROLE });
    let (status, answer) = post(
        &http,
        format!("{origin}/tracker/projects/{project_id}/members"),
        Some(&parent_bearer),
        member,
    )
    .await;
    assert_eq!(status, 201, "add the agent as contributor: {answer}");
    let issued = cli.expect(
        0,
        &[
            "--json",
            "agent",
            "session",
            &agent_handle,
            "--profile",
            "agent",
            "--from",
            "parent",
            "--client-id",
            AGENT_CLIENT,
        ],
    );
    assert_eq!(
        issued,
        json!({ "profile": "agent", "agent": agent_id, "profile_created": true }),
        "agent session"
    );
    let agent_profile = cli.read("profiles/agent.json");
    assert_eq!(
        agent_profile["client_id"],
        json!(AGENT_CLIENT),
        "agent profile: {agent_profile}"
    );
    assert_eq!(
        agent_profile["gateway"],
        json!(origin),
        "agent profile: {agent_profile}"
    );
    let agent_tokens = cli.read("tokens/agent.json");
    assert_ne!(
        str_of(&agent_tokens, "/access_token"),
        parent_bearer,
        "the agent profile holds the parent's token"
    );

    // The agent: ready, claim, create (a duplicate, then distinct, linked to the claim), comment,
    // renew, mine, unclaim; then claim its own item and move it out of in-progress.
    let ready = cli.expect(0, &["--profile", "agent", "--json", "ready", "--project", &key]);
    assert!(
        ready["items"]
            .as_array()
            .expect("items")
            .iter()
            .any(|item| item["key"] == json!(seeded_key)),
        "ready: {ready}"
    );
    let claimed = cli.expect(
        0,
        &[
            "--profile",
            "agent",
            "--json",
            "claim",
            &seeded_key,
            "--model",
            "e2e-model",
        ],
    );
    assert_eq!(str_of(&claimed, "/item/key"), seeded_key, "claim: {claimed}");
    let claim_file = cli.read(&format!("claims/agent/{SESSION_ID}.json"));
    assert_eq!(
        claim_file["claims"][0]["key"],
        json!(seeded_key),
        "claim file: {claim_file}"
    );
    assert_eq!(
        claim_file["claims"][0]["token"], claimed["token"],
        "claim file: {claim_file}"
    );

    let dup = cli.expect(
        3,
        &[
            "--profile",
            "agent",
            "--json",
            "create",
            TITLE,
            "--type",
            "chore",
            "--project",
            &key,
        ],
    );
    assert!(dup["created"].is_null(), "duplicate create created: {dup}");
    assert!(
        dup["candidates"]
            .as_array()
            .expect("candidates")
            .iter()
            .any(|c| c["key"] == json!(seeded_key)),
        "duplicate candidates: {dup}"
    );
    let distinct = cli.expect(
        0,
        &[
            "--profile",
            "agent",
            "--json",
            "create",
            TITLE,
            "--type",
            "chore",
            "--project",
            &key,
            "--distinct-because",
            DISTINCT_BECAUSE,
        ],
    );
    let distinct_key = str_of(&distinct, "/created/key").to_string();
    assert_ne!(distinct_key, seeded_key);

    cli.expect(
        0,
        &[
            "--profile",
            "agent",
            "--json",
            "comment",
            &seeded_key,
            "--body",
            "picked up by the e2e agent",
        ],
    );
    let renewed = cli.expect(0, &["--profile", "agent", "--json", "renew", "--ttl", "1200"]);
    assert_eq!(str_of(&renewed, "/key"), seeded_key, "renew: {renewed}");
    let claim_file = cli.read(&format!("claims/agent/{SESSION_ID}.json"));
    assert!(
        claim_file["claims"][0]["expires_at"].as_u64().expect("expires_at") > now_secs() + 900,
        "claim file after renew: {claim_file}"
    );
    let mine = cli.expect(0, &["--profile", "agent", "--json", "mine"]);
    let held: Vec<&str> = mine["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| str_of(item, "/key"))
        .collect();
    assert_eq!(held, [seeded_key.as_str()], "mine: {mine}");
    let released = cli.expect(0, &["--profile", "agent", "--json", "unclaim"]);
    assert_eq!(str_of(&released, "/key"), seeded_key, "unclaim: {released}");
    let claim_file = cli.read(&format!("claims/agent/{SESSION_ID}.json"));
    assert_eq!(
        claim_file["claims"],
        json!([]),
        "claim file after unclaim: {claim_file}"
    );

    // Leaving in-progress releases the claim on the server and in the claim file.
    cli.expect(0, &["--profile", "agent", "--json", "claim", &distinct_key]);
    let claim_file = cli.read(&format!("claims/agent/{SESSION_ID}.json"));
    assert_eq!(
        claim_file["claims"][0]["key"],
        json!(distinct_key),
        "claim file: {claim_file}"
    );
    let moved = cli.expect(
        0,
        &[
            "--profile",
            "agent",
            "--json",
            "state",
            &distinct_key,
            "needs-check",
            "--current",
        ],
    );
    assert_eq!(moved["state"], json!("needs-check"), "state: {moved}");
    let claim_file = cli.read(&format!("claims/agent/{SESSION_ID}.json"));
    assert_eq!(
        claim_file["claims"],
        json!([]),
        "claim file after leaving in-progress: {claim_file}"
    );

    // The database: every agent write is the agent's, on behalf of the parent.
    let item_of = |key: &str| {
        let n: i64 = key
            .rsplit('-')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or_else(|| panic!("item key {key}"));
        n
    };
    let row: (Option<String>, Option<String>, String) = sqlx::query_as(
        "SELECT i.created_by::text, i.on_behalf_of::text, i.state \
         FROM tracker.items i WHERE i.project_id = $1::uuid AND i.n = $2",
    )
    .bind(&project_id)
    .bind(item_of(&distinct_key))
    .fetch_one(&pool)
    .await
    .expect("the agent's item");
    assert_eq!(
        row,
        (
            Some(agent_id.clone()),
            Some(parent_id.clone()),
            "needs-check".to_string()
        ),
        "the agent's item"
    );

    let seeded_row: (Option<String>, Option<String>, String) = sqlx::query_as(
        "SELECT i.created_by::text, i.claimed_by::text, i.state FROM tracker.items i WHERE i.project_id = $1::uuid AND i.n = $2",
    )
    .bind(&project_id)
    .bind(item_of(&seeded_key))
    .fetch_one(&pool)
    .await
    .expect("the seeded item");
    assert_eq!(
        seeded_row,
        (Some(parent_id.clone()), None, "open".to_string()),
        "seeded item after unclaim"
    );

    let comment: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT c.author::text, c.on_behalf_of::text FROM tracker.comments c \
         JOIN tracker.items i ON i.id = c.item_id WHERE i.project_id = $1::uuid AND i.n = $2",
    )
    .bind(&project_id)
    .bind(item_of(&seeded_key))
    .fetch_one(&pool)
    .await
    .expect("the agent's comment");
    assert_eq!(comment, (Some(agent_id.clone()), Some(parent_id.clone())), "comment");

    // The distinct create links to the item the agent held; its history row 1 keeps the reason.
    let linked: Vec<(String, String)> = sqlx::query_as(
        "SELECT l.kind, l.source FROM tracker.links l \
         JOIN tracker.items f ON f.id::text = l.from_id JOIN tracker.items t ON t.id::text = l.to_id \
         WHERE l.from_kind = 'item' AND l.to_kind = 'item' AND f.project_id = $1::uuid AND f.n = $2 AND t.n = $3",
    )
    .bind(&project_id)
    .bind(item_of(&distinct_key))
    .bind(item_of(&seeded_key))
    .fetch_all(&pool)
    .await
    .expect("the distinct item's links");
    assert_eq!(
        linked,
        [(LINK_DISCOVERED_FROM.to_string(), SOURCE_DISCOVERED.to_string())],
        "links: {linked:?}"
    );
    let because: Option<String> = sqlx::query_scalar(
        "SELECT h.changes -> 'distinct_because' ->> 1 FROM tracker.item_history h \
         JOIN tracker.items i ON i.id = h.item_id WHERE i.project_id = $1::uuid AND i.n = $2 AND h.version = 1",
    )
    .bind(&project_id)
    .bind(item_of(&distinct_key))
    .fetch_one(&pool)
    .await
    .expect("the distinct item's history row 1");
    assert_eq!(
        because.as_deref(),
        Some(DISTINCT_BECAUSE),
        "distinct_because in history row 1"
    );

    // Every history row past the parent's create: the claim and unclaim of the seeded item, the
    // agent's create, claim and state change of its own.
    let history: Vec<(Option<String>, Option<String>, String)> = sqlx::query_as(
        "SELECT h.actor::text, h.on_behalf_of::text, h.reason FROM tracker.item_history h \
         JOIN tracker.items i ON i.id = h.item_id \
         WHERE i.project_id = $1::uuid AND (i.n = $3 OR (i.n = $2 AND h.version > 1)) ORDER BY i.n, h.version",
    )
    .bind(&project_id)
    .bind(item_of(&seeded_key))
    .bind(item_of(&distinct_key))
    .fetch_all(&pool)
    .await
    .expect("the items' history");
    let reasons: Vec<&str> = history.iter().map(|(_, _, reason)| reason.as_str()).collect();
    assert_eq!(
        reasons,
        ["claim", "unclaim", "create", "claim", "set-state"],
        "history: {history:?}"
    );
    for (actor, on_behalf_of, reason) in &history {
        assert_eq!(
            actor.as_deref(),
            Some(agent_id.as_str()),
            "history row {reason}: {history:?}"
        );
        assert_eq!(
            on_behalf_of.as_deref(),
            Some(parent_id.as_str()),
            "history row {reason}: {history:?}"
        );
    }
    roadmap_run(&cli, &key, &seeded_key, &distinct_key);
    drop(server);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The roadmap through the real CLI under `dev-key-server` (no role policy): the parent keeps the roadmap, the
/// agent files items on it, and the title resolver reads closed milestones too.
fn roadmap_run(cli: &Cli, key: &str, seeded_key: &str, filed_key: &str) {
    let title = "Beta Launch";
    let created = cli.say(
        0,
        &[
            "--profile",
            "parent",
            "milestone",
            "create",
            title,
            "--due",
            "2027-03-01",
            "--body",
            "first cut",
        ],
    );
    assert!(
        created.starts_with("created Beta Launch"),
        "milestone create: {created}"
    );
    let edited = cli.say(
        0,
        &[
            "--profile",
            "parent",
            "milestone",
            "edit",
            title,
            "--due",
            "2027-04-15",
            "--current",
        ],
    );
    assert!(edited.starts_with("edited Beta Launch"), "milestone edit: {edited}");

    let roadmap = cli.say(0, &["--profile", "parent", "milestone", "list"]);
    assert!(
        roadmap.contains("Beta Launch  open  due 2027-04-15  0/0 done"),
        "list after create and edit: {roadmap}"
    );
    let shown = cli.say(0, &["--profile", "parent", "milestone", "show", "beta LAUNCH"]);
    assert!(
        shown.starts_with("Beta Launch  open  due 2027-04-15") && shown.contains("first cut"),
        "milestone show by title in another case: {shown}"
    );

    let set = cli.say(
        0,
        &[
            "--profile",
            "agent",
            "set-fields",
            filed_key,
            "--milestone",
            "beta LAUNCH",
            "--current",
        ],
    );
    assert!(
        set.contains("milestone set to Beta Launch"),
        "agent set-fields --milestone: {set}"
    );
    let listed = cli.expect(
        0,
        &[
            "--profile",
            "agent",
            "--json",
            "list",
            "--project",
            key,
            "--fields",
            "milestone",
        ],
    );
    let milestone_of = |item_key: &str| -> Value {
        listed["items"]
            .as_array()
            .expect("items")
            .iter()
            .find(|item| item["key"] == json!(item_key))
            .unwrap_or_else(|| panic!("{item_key} not listed: {listed}"))["milestone"]["title"]
            .clone()
    };
    assert_eq!(
        milestone_of(filed_key),
        json!(title),
        "list --fields milestone: {listed}"
    );
    assert_ne!(
        milestone_of(seeded_key),
        json!(title),
        "the other item is on no milestone: {listed}"
    );
    let plain = cli.say(
        0,
        &["--profile", "agent", "list", "--project", key, "--fields", "milestone"],
    );
    let line_of = |item_key: &str| {
        plain
            .lines()
            .find(|line| line.starts_with(item_key))
            .unwrap_or_else(|| panic!("{item_key} not in the list text: {plain}"))
            .to_string()
    };
    assert!(line_of(filed_key).contains("[Beta Launch]"), "list text: {plain}");
    assert!(!line_of(seeded_key).contains('['), "list text: {plain}");
    let item_text = cli.say(0, &["--profile", "agent", "show", filed_key]);
    assert!(
        item_text
            .lines()
            .next()
            .is_some_and(|first| first.contains("[Beta Launch]")),
        "show: {item_text}"
    );
    let on_it = cli.say(0, &["--profile", "parent", "milestone", "list"]);
    assert!(
        on_it.contains("Beta Launch  open  due 2027-04-15  0/1 done"),
        "roadmap with the item: {on_it}"
    );
    let filed = cli.say(
        0,
        &[
            "--profile",
            "agent",
            "create",
            "Paint the lighthouse",
            "--type",
            "chore",
            "--project",
            key,
            "--milestone",
            "beta launch",
            "--no-claim",
        ],
    );
    assert!(
        filed.trim_end().ends_with("Paint the lighthouse  [Beta Launch]"),
        "create --milestone: {filed}"
    );
    let both = cli.say(0, &["--profile", "parent", "milestone", "list"]);
    assert!(
        both.contains("Beta Launch  open  due 2027-04-15  0/2 done"),
        "roadmap with the created item: {both}"
    );

    let closed = cli.say(0, &["--profile", "parent", "milestone", "close", title, "--current"]);
    assert!(
        closed.contains("Beta Launch is now closed"),
        "milestone close: {closed}"
    );
    let before = cli.expect(0, &["--profile", "agent", "--json", "show", seeded_key]);
    let (code, stdout, stderr) = cli.text(&[
        "--profile",
        "agent",
        "set-fields",
        seeded_key,
        "--milestone",
        title,
        "--current",
    ]);
    assert_eq!(
        code, 2,
        "set-fields on a closed milestone: stdout {stdout}; stderr {stderr}"
    );
    assert!(
        stderr.contains("is closed in") && !stderr.contains("no milestone"),
        "the closed milestone must resolve, then be refused: {stderr}"
    );
    let after = cli.expect(0, &["--profile", "agent", "--json", "show", seeded_key]);
    assert_eq!(
        after["item"]["version"], before["item"]["version"],
        "the refused set-fields wrote: {before} then {after}"
    );
    assert!(
        after["item"]["milestone"]["title"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "the refused set-fields moved the item: {after}"
    );

    let deleted = cli.say(0, &["--profile", "parent", "milestone", "delete", title, "--current"]);
    assert!(
        deleted.starts_with("deleted Beta Launch"),
        "milestone delete: {deleted}"
    );
    let item_text = cli.say(0, &["--profile", "agent", "show", filed_key]);
    assert!(!item_text.contains("[Beta Launch]"), "show after delete: {item_text}");
    let roadmap = cli.say(0, &["--profile", "parent", "milestone", "list"]);
    assert!(!roadmap.contains("Beta Launch"), "list after delete: {roadmap}");
}
