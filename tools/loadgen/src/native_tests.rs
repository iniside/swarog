use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

const HELPER_ENV: &str = "LOADGEN_NATIVE_SPIN_HELPER";
const HELPER_THREADS: usize = 4;

#[test]
fn cpu_list_round_trips() {
    for (text, len) in [("8-45,47", 39), ("0", 1), ("0-1,3,5-7", 6), ("1023", 1)] {
        let set = CpuSet::parse(text).unwrap();
        assert_eq!(set.to_string(), text);
        assert_eq!(set.len(), len);
    }
    assert_eq!(CpuSet::parse("3,1,2").unwrap().to_string(), "1-3");
    assert_eq!([5, 1, 2].into_iter().collect::<CpuSet>().to_string(), "1-2,5");
}

#[test]
fn cpu_list_rejects_malformed_lists() {
    for text in [
        "", ",", "1,", ",1", "a", "1-", "-1", "1--2", "5-3", "1,1", "0-2,2", " 1", "1 ", "+1", "1024", "0-5000",
    ] {
        let err = CpuSet::parse(text).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{text:?}");
    }
}

#[test]
fn proc_stat_cpu_ticks_are_utime_plus_stime() {
    let stat = "4242 (spin (x) y) R 1 4242 4242 0 -1 4194304 100 0 0 0 7 5 0 0 20 0 3 0 99 1000 50";
    assert_eq!(stat_cpu_ticks(stat), Some(12));
    assert_eq!(stat_cpu_ticks("4242 (spin) R 1"), None);
}

#[test]
fn a_cpu_is_in_its_own_sibling_set() {
    let logical = logical_cpus().unwrap();
    let cpu = logical.iter().last().unwrap();
    let siblings = core_siblings(cpu).unwrap();
    assert!(siblings.contains(cpu), "cpu {cpu} siblings {siblings}");
    assert!(siblings.is_subset(&logical), "siblings {siblings} logical {logical}");
}

#[cfg(windows)]
#[test]
fn windows_cpu_index_past_63_errors() {
    let err = core_siblings(64).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    let group = KillGroup::new().unwrap();
    let err = spawn_pinned(
        Command::new(std::env::current_exe().unwrap()),
        &CpuSet::single(64),
        &group,
    )
    .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
    assert!(err.to_string().contains("0-63"), "{err}");
}

/// Not a test on its own: the body of the child that `spawn_helper` starts. It spins on several threads,
/// reports the CPUs they ran on, and keeps spinning until killed (or a minute passes).
#[test]
fn spin_helper() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }
    let stop = Instant::now() + Duration::from_secs(60);
    let (seen_tx, seen_rx) = mpsc::channel::<CpuSet>();
    let spinners: Vec<_> = (0..HELPER_THREADS)
        .map(|_| {
            let seen_tx = seen_tx.clone();
            thread::spawn(move || {
                let sampled_until = Instant::now() + Duration::from_millis(300);
                let mut seen = BTreeSet::new();
                while Instant::now() < sampled_until {
                    seen.insert(imp::current_cpu());
                }
                seen_tx.send(seen.into_iter().collect()).unwrap();
                while Instant::now() < stop {
                    std::hint::spin_loop();
                }
            })
        })
        .collect();
    let ran_on: CpuSet = seen_rx
        .iter()
        .take(HELPER_THREADS)
        .flat_map(|set| set.iter().collect::<Vec<_>>())
        .collect();
    let parallelism = thread::available_parallelism().unwrap().get();
    let logical = logical_cpus().unwrap();
    println!("ready parallelism={parallelism} ran_on={ran_on} logical={logical}");
    for spinner in spinners {
        spinner.join().unwrap();
    }
}

struct Helper {
    child: Child,
    #[cfg(target_os = "linux")]
    parallelism: usize,
    ran_on: CpuSet,
    logical: CpuSet,
}

fn spawn_helper(cpus: &CpuSet, group: &KillGroup) -> Helper {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "native::tests::spin_helper",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = spawn_pinned(command, cpus, group).unwrap();
    let stdout = child.stdout.take().unwrap();
    let (line_tx, line_rx) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some((_, ready)) = line.split_once("ready ") {
                let _ = line_tx.send(ready.to_string());
                return;
            }
        }
    });
    let ready = line_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("helper reports ready");
    let field = |key: &str| {
        ready
            .split(' ')
            .find_map(|pair| pair.strip_prefix(key))
            .unwrap_or_else(|| panic!("{key} in {ready:?}"))
            .to_string()
    };
    Helper {
        child,
        #[cfg(target_os = "linux")]
        parallelism: field("parallelism=").parse().unwrap(),
        ran_on: CpuSet::parse(&field("ran_on=")).unwrap(),
        logical: CpuSet::parse(&field("logical=")).unwrap(),
    }
}

/// The two highest logical CPUs (one on a single-CPU host).
fn target_cpus() -> CpuSet {
    let logical = logical_cpus().unwrap();
    let skip = logical.len().saturating_sub(2);
    logical.iter().skip(skip).collect()
}

#[test]
fn a_pinned_child_runs_only_on_its_set_and_burns_cpu() {
    let cpus = target_cpus();
    let group = KillGroup::new().unwrap();
    let helper = spawn_helper(&cpus, &group);
    let pid = helper.child.id();

    assert_eq!(affinity_of(pid).unwrap(), cpus);
    assert!(
        helper.ran_on.is_subset(&cpus),
        "threads ran on {}, pinned to {cpus}",
        helper.ran_on
    );
    #[cfg(target_os = "linux")]
    assert_eq!(helper.parallelism, cpus.len());
    // A pinned process's logical_cpus is its own allowed set, not the machine's (Windows: not the system mask).
    assert_eq!(helper.logical, cpus);

    let before = cpu_time(pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let now = cpu_time(pid).unwrap();
        if now >= before + Duration::from_millis(200) {
            break;
        }
        assert!(Instant::now() < deadline, "cpu time {before:?} -> {now:?} in 30 s");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn spawning_never_changes_loadgens_own_affinity() {
    let me = std::process::id();
    let own = affinity_of(me).unwrap();
    let group = KillGroup::new().unwrap();

    let mut helper = spawn_helper(&target_cpus(), &group);
    assert_eq!(affinity_of(me).unwrap(), own, "after a pinned spawn");
    let _ = helper.child.kill();
    let _ = helper.child.wait();

    // A CPU the OS does not have: the spawn (Linux) or the child's SetProcessAffinityMask (Windows) fails.
    #[cfg(windows)]
    let present = imp::system_cpus().unwrap();
    #[cfg(target_os = "linux")]
    let present = CpuSet::parse(
        std::fs::read_to_string("/sys/devices/system/cpu/online")
            .unwrap()
            .trim(),
    )
    .unwrap();
    let bound = if cfg!(windows) { usize::BITS as usize } else { MAX_CPUS };
    let Some(absent) = (0..bound).find(|cpu| !present.contains(*cpu)) else {
        return;
    };
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "native::tests::spin_helper"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let err = spawn_pinned(command, &CpuSet::single(absent), &group).unwrap_err();
    assert_eq!(affinity_of(me).unwrap(), own, "after a failed pinned spawn ({err})");
    #[cfg(target_os = "linux")]
    assert!(err.to_string().contains("sched_setaffinity"), "{err}");
    // The child existed (created suspended) and must be gone: killed and reaped, so no handle keeps it open.
    #[cfg(windows)]
    {
        let text = err.to_string();
        assert!(text.contains("SetProcessAffinityMask"), "{err}");
        let pid: u32 = text
            .split_once("child pid ")
            .and_then(|(_, rest)| rest.split(' ').next())
            .and_then(|pid| pid.parse().ok())
            .unwrap_or_else(|| panic!("no child pid in {err}"));
        assert!(affinity_of(pid).is_err(), "failed child {pid} still exists ({err})");
    }
}

#[test]
fn dropping_the_kill_group_kills_the_child() {
    let group = KillGroup::new().unwrap();
    let mut helper = spawn_helper(&target_cpus(), &group);
    assert!(helper.child.try_wait().unwrap().is_none());

    drop(group);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = helper.child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "child {} still running after the group dropped",
            helper.child.id()
        );
        thread::sleep(Duration::from_millis(20));
    };
    // The helper spins for a minute on its own; a Job Object kill exits it with code 0.
    #[cfg(target_os = "linux")]
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(libc::SIGKILL),
        "{status}"
    );
    let _ = status;
}

fn sample_inputs(database_url: &str) -> (PathBuf, PathBuf, String) {
    let ca = std::env::temp_dir().join("loadgen-ca");
    (ca.join("edge-ca.crt"), ca.join("edge-ca.key"), database_url.to_string())
}

fn sample_env() -> Vec<(&'static str, String)> {
    let url = PgConn::parse(DEFAULT_PG_DSN).unwrap().server_database_url().unwrap();
    let (cert, key, url) = sample_inputs(&url);
    server_env(&ServerEnvInputs {
        database_url: &url,
        http_port: 18080,
        ca_cert: &cert,
        ca_key: &key,
    })
    .unwrap()
}

/// Every `- KEY[=value]` entry under `services.server.environment`; a bare `KEY` (passed from the host) has no value.
fn compose_server_entries(text: &str) -> Vec<(String, Option<String>)> {
    let mut entries = Vec::new();
    let (mut in_server, mut in_env) = (false, false);
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match line.len() - line.trim_start().len() {
            0 => (in_server, in_env) = (false, false),
            2 => (in_server, in_env) = (trimmed == "server:", false),
            4 if in_server => in_env = trimmed == "environment:",
            6 if in_server && in_env => {
                if let Some(entry) = trimmed.strip_prefix("- ") {
                    entries.push(match entry.split_once('=') {
                        Some((key, value)) => (key.to_string(), Some(value.to_string())),
                        None => (entry.to_string(), None),
                    });
                }
            }
            _ => {}
        }
    }
    entries
}

fn compose_server_keys(text: &str) -> Vec<String> {
    compose_server_entries(text).into_iter().map(|(key, _)| key).collect()
}

/// The native keys that differ from the compose dev profile on purpose, besides `LOAD_PROFILE`, each with the reason.
const NATIVE_OVERRIDES: [(&str, &str); 8] = [
    ("DATABASE_URL", "the run database loadgen_native on the host Postgres"),
    ("ACCOUNTS_OIDC_ISSUER", "the run's HTTP port"),
    ("PORT", "loopback bind on the run's HTTP port"),
    ("CLIENT_EDGE_ADDR", "loopback QUIC bind"),
    ("TLS_MODE", "off: the generators dial loopback"),
    ("EDGE_CA_CERT", "the run CA"),
    ("EDGE_CA_KEY", "the run CA"),
    ("DATABASE_POOL_MAX_CONNECTIONS", "load-profile raise to the run's pool"),
];

#[test]
fn every_native_value_is_the_dev_profile_value_or_a_named_override() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // compose merges the server env by key, the later file winning.
    let mut profile: BTreeMap<String, Option<String>> = BTreeMap::new();
    for file in ["compose.yaml", "compose.dev.yaml"] {
        profile.extend(compose_server_entries(
            &std::fs::read_to_string(root.join(file)).unwrap(),
        ));
    }
    let env = sample_env();
    for (key, value) in &env {
        let compose = profile.get(*key).cloned().flatten();
        let overridden = NATIVE_OVERRIDES
            .iter()
            .chain(LOAD_PROFILE.iter())
            .any(|(name, _)| name == key);
        if overridden {
            assert_ne!(
                compose.as_deref(),
                Some(value.as_str()),
                "{key} is overridden but equals the dev profile value: drop the override"
            );
        } else {
            assert_eq!(
                compose.as_deref(),
                Some(value.as_str()),
                "{key}: the native value is not the compose dev profile value"
            );
        }
    }
    for (name, reason) in NATIVE_OVERRIDES {
        assert!(
            !reason.is_empty() && env.iter().any(|(key, _)| *key == name),
            "NATIVE_OVERRIDES names {name}, which the native env lacks"
        );
    }
}

#[test]
fn every_compose_server_key_is_native_or_skipped_with_a_reason() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let env = sample_env();
    let native: Vec<&str> = env.iter().map(|(key, _)| *key).collect();
    let mut seen = BTreeSet::new();
    for file in ["compose.yaml", "compose.dev.yaml"] {
        let text = std::fs::read_to_string(root.join(file)).unwrap();
        let keys = compose_server_keys(&text);
        assert!(
            keys.iter().any(|key| key == "DATABASE_URL"),
            "{file}: the parser found no server env"
        );
        for key in keys {
            let skipped = NATIVE_ENV_SKIPPED
                .iter()
                .any(|(name, reason)| *name == key && !reason.is_empty());
            assert!(
                native.contains(&key.as_str()) != skipped,
                "{file}: server key {key} must be in exactly one of the native env and NATIVE_ENV_SKIPPED"
            );
            seen.insert(key);
        }
    }
    for (name, _) in NATIVE_ENV_SKIPPED {
        assert!(
            seen.contains(*name),
            "NATIVE_ENV_SKIPPED names {name}, which no compose server env has"
        );
    }
}

#[test]
fn the_native_server_env_is_pinned() {
    let ca = std::env::temp_dir().join("loadgen-ca");
    let expected: Vec<(&str, String)> = [
        (
            "DATABASE_URL",
            "postgres://gamebackend:gamebackend@localhost:5432/loadgen_native?sslmode=disable".to_string(),
        ),
        ("PORT", "127.0.0.1:18080".to_string()),
        ("CLIENT_EDGE_ADDR", "127.0.0.1:19100".to_string()),
        ("DATABASE_POOL_MAX_CONNECTIONS", "100".to_string()),
        ("TLS_MODE", "off".to_string()),
        ("EDGE_CA_CERT", ca.join("edge-ca.crt").display().to_string()),
        ("EDGE_CA_KEY", ca.join("edge-ca.key").display().to_string()),
        (
            "ACCOUNTS_OIDC_ISSUER",
            "http://localhost:18080/accounts/oidc".to_string(),
        ),
        (
            "ACCOUNTS_SIGNING_KEK",
            "c3dhcm9nLWRldi1hY2NvdW50cy1zaWduaW5nLWtlayE=".to_string(),
        ),
        (
            "WEBHOOKS_SECRETS_KEK",
            "c3dhcm9nLWRldi13ZWJob29rcy1zZWNyZXRzLWtlayE=".to_string(),
        ),
        ("LORE_LOGIN_AUDIENCE", "lore-cli".to_string()),
        ("LORE_ALLOCATOR", "system".to_string()),
        ("APIKEYS_DEV_SEED", "1".to_string()),
        ("ACCOUNTS_DEV_SEED", "1".to_string()),
        ("ACCOUNTS_OPEN_REGISTRATION", "1".to_string()),
        ("ACCOUNTS_COOKIE_SECURE", "0".to_string()),
        ("INVENTORY_DEV_GRANT", "1".to_string()),
        ("WALLET_DEV_SEED", "1".to_string()),
        ("ADMIN_COOKIE_SECURE", "0".to_string()),
        ("MAIL_PROVIDER", "log".to_string()),
        ("MAIL_FROM", "dev@localhost".to_string()),
        ("ERP_PROVIDER", "fake".to_string()),
        ("SHIPPING_POINTS_PROVIDER", "fake".to_string()),
        (
            "STORE_RETURN_ORIGINS",
            "http://127.0.0.1:8080,http://localhost:8080".to_string(),
        ),
        ("RATE_LIMIT_RPS", "1000000".to_string()),
        ("RATE_LIMIT_BURST", "1000000".to_string()),
        ("CLIENT_MAX_CONNS_PER_IP", "100000".to_string()),
        ("PUSH_MAX_CONNECTIONS_PER_IP", "100000".to_string()),
        ("CLIENT_RATE_LIMIT_RPS", "1000000".to_string()),
        ("CLIENT_RATE_LIMIT_BURST", "1000000".to_string()),
        ("CLIENT_CONN_RATE_LIMIT_RPS", "1000000".to_string()),
        ("CLIENT_CONN_RATE_LIMIT_BURST", "1000000".to_string()),
        ("PUSH_INVOKE_IP_RPS", "1000000".to_string()),
        ("PUSH_INVOKE_IP_BURST", "1000000".to_string()),
        ("PUSH_INBOUND_RPS", "1000000".to_string()),
        ("PUSH_INBOUND_BURST", "1000000".to_string()),
    ]
    .to_vec();
    assert_eq!(sample_env(), expected);
}

#[test]
fn the_server_env_refuses_a_relative_ca_path() {
    let relative = Path::new("run/loadgen-ca/edge-ca.crt");
    let absolute = std::env::temp_dir().join("edge-ca.key");
    let inputs = ServerEnvInputs {
        database_url: "postgres://u@h:5432/loadgen_native",
        http_port: 18080,
        ca_cert: relative,
        ca_key: &absolute,
    };
    assert!(server_env(&inputs).is_err());
}

/// The database a URL names: the first path segment after the authority.
fn database_of(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let rest = rest.rsplit_once('@').map_or(rest, |(_, after)| after);
    let path = rest.split_once('/')?.1;
    path.split(['/', '?']).next()
}

#[test]
fn no_native_value_names_the_gamebackend_database() {
    let env = sample_env();
    for (key, value) in &env {
        assert_ne!(database_of(value), Some("gamebackend"), "{key}={value}");
    }
    let url = &env.iter().find(|(key, _)| *key == "DATABASE_URL").unwrap().1;
    assert_eq!(database_of(url), Some(NATIVE_DATABASE));
    for dsn in [
        "postgresql://gamebackend@127.0.0.1:5433?sslmode=disable",
        "postgresql://gamebackend@127.0.0.1:5433",
    ] {
        let url = PgConn::parse(dsn).unwrap().server_database_url();
        assert_eq!(
            url.as_deref(),
            Ok("postgres://gamebackend@127.0.0.1:5433/loadgen_native?sslmode=disable"),
            "{dsn}"
        );
    }
    for mode in ["require", "prefer", "verify-full"] {
        let dsn = format!("postgresql://gamebackend:hunter-pw@127.0.0.1:5433?sslmode={mode}");
        let err = PgConn::parse(&dsn).unwrap().server_database_url().unwrap_err();
        assert!(
            err.contains(&format!("sslmode={mode}")) && err.contains("storage trial") && !err.contains("hunter"),
            "{err}"
        );
    }
    for sql in [drop_database_sql(), create_database_sql()] {
        assert!(sql.contains(NATIVE_DATABASE) && !sql.contains("gamebackend"), "{sql}");
    }
}

#[test]
fn a_child_env_is_the_list_plus_the_inherited_variables() {
    let env = sample_env();
    let mut command = Command::new("server");
    set_child_env(&mut command, &env);
    let keys: BTreeSet<String> = command
        .get_envs()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    let mut expected: BTreeSet<String> = env.iter().map(|(key, _)| key.to_string()).collect();
    expected.extend(
        INHERITED_ENV
            .iter()
            .filter(|key| std::env::var_os(key).is_some())
            .map(|key| key.to_string()),
    );
    assert_eq!(keys, expected);
}

#[test]
fn the_dsn_base_parses_role_password_host_and_port() {
    let conn = PgConn::parse(DEFAULT_PG_DSN).unwrap();
    assert_eq!(
        (
            conn.host.as_str(),
            conn.port,
            conn.user.as_str(),
            conn.password.as_deref()
        ),
        ("localhost", 5432, "gamebackend", Some("gamebackend"))
    );
    let conn = PgConn::parse("postgres://runner:p%40ss%3Aword@[::1]").unwrap();
    assert_eq!(
        (conn.host.as_str(), conn.port, conn.password.as_deref()),
        ("::1", 5432, Some("p@ss:word"))
    );
    assert_eq!(
        conn.server_database_url().as_deref(),
        Ok("postgres://runner:p%40ss%3Aword@[::1]:5432/loadgen_native?sslmode=disable")
    );
    assert_eq!(
        PgConn::parse("postgres://runner@db.local:6000/").unwrap().password,
        None
    );
}

#[test]
fn the_dsn_base_rejects_a_database_and_malformed_parts_without_echoing_the_password() {
    for dsn in [
        "postgres://runner:hunter-pw@localhost:5432/gamebackend",
        "postgres://runner:hunter-pw@localhost:5432?application_name=x",
        "mysql://runner:hunter-pw@localhost:5432",
        "postgres://localhost:5432",
        "postgres://:hunter-pw@localhost:5432",
        "postgres://runner:hunter-pw@localhost:port",
        "postgres://runner:hunter-pw@:5432",
        "postgres://runner:hunter%zz@localhost:5432",
    ] {
        let err = PgConn::parse(dsn).unwrap_err();
        assert!(!err.contains("hunter"), "{dsn}: {err}");
    }
    let conn = PgConn::parse("postgres://runner:hunter-pw@localhost:5432").unwrap();
    assert!(!format!("{conn:?}").contains("hunter"));
}

#[test]
fn host_psql_argv_has_no_password_and_names_the_run_database() {
    let conn = PgConn::parse("postgres://runner:hunter-pw%40x@127.0.0.1:5433?sslmode=disable").unwrap();
    let native = Psql::native(Path::new("psql"), &conn);
    let args = native.args("SELECT 1");
    assert!(args.windows(2).any(|pair| pair == ["-d", NATIVE_DATABASE]), "{args:?}");
    assert!(
        args.windows(2).any(|pair| pair == ["-U", "runner"]) && args.contains(&"-w".to_string()),
        "{args:?}"
    );
    let admin = Psql::admin(Path::new("psql"), &conn);
    assert!(admin
        .args("SELECT 1")
        .windows(2)
        .any(|pair| pair == ["-d", MAINTENANCE_DATABASE]));
    for read_only in [false, true] {
        let command = native.command(read_only, "SELECT 1");
        assert!(!command.get_args().any(|arg| arg.to_string_lossy().contains("hunter")));
        let env = |name: &str| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.map(|value| value.to_string_lossy().into_owned()))
        };
        assert_eq!(env("PGPASSWORD"), Some(Some("hunter-pw@x".to_string())));
        assert_eq!(env("PGSSLMODE"), Some(Some("disable".to_string())));
        let options = read_only.then(|| Some("-c default_transaction_read_only=on".to_string()));
        assert_eq!(env("PGOPTIONS"), options);
    }
}

#[test]
fn host_psql_env_is_the_inherited_variables_plus_its_own_pg_variables() {
    let conn = PgConn::parse("postgres://runner:hunter-pw@127.0.0.1:5433").unwrap();
    let command = Psql::admin(Path::new("psql"), &conn).command(true, "SELECT 1");
    let keys: BTreeSet<String> = command
        .get_envs()
        .map(|(key, _)| key.to_string_lossy().into_owned())
        .collect();
    let mut expected: BTreeSet<String> = ["PGCONNECT_TIMEOUT", "PGPASSWORD", "PGSSLMODE", "PGOPTIONS"]
        .map(str::to_string)
        .into();
    expected.extend(
        INHERITED_ENV
            .iter()
            .filter(|key| std::env::var_os(key).is_some())
            .map(|key| key.to_string()),
    );
    assert!(expected.contains("PATH"), "the test host has no PATH");
    assert_eq!(
        keys, expected,
        "psql must get a cleared env: a host PGHOSTADDR or PGSERVICE could redirect DROP/CREATE"
    );
    let sslmode = command
        .get_envs()
        .find(|(key, _)| *key == "PGSSLMODE")
        .and_then(|(_, value)| value);
    assert_eq!(
        sslmode,
        Some(std::ffi::OsStr::new("disable")),
        "psql must connect in the server's sslmode"
    );
}

#[test]
fn the_newest_postgres_install_wins_by_numeric_version() {
    let root = std::env::temp_dir().join(format!("loadgen-psql-install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    for version in ["9.6", "17", "19"] {
        let bin = root.join(version).join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("psql.exe"), b"").unwrap();
    }
    std::fs::create_dir_all(root.join("20").join("bin")).unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    let found = newest_installed_psql(&root);
    std::fs::remove_dir_all(&root).unwrap();
    assert_eq!(found, Some(root.join("19").join("bin").join("psql.exe")));
}

#[test]
fn an_explicit_psql_that_does_not_exist_is_an_error_naming_the_flag() {
    let missing = std::env::temp_dir().join("loadgen-no-such-psql.exe");
    assert!(find_psql(Some(&missing)).unwrap_err().contains("--psql"));
}

fn ready() -> PgSettings {
    PgSettings {
        max_connections: 200,
        superuser_reserved_connections: 3,
        reserved_connections: 0,
        other_sessions: 10,
        shared_preload_libraries: "pg_stat_statements".to_string(),
        pg_stat_statements_track: Some("all".to_string()),
        track_io_timing: "on".to_string(),
        server_version: "19.0".to_string(),
        pg_read_all_stats: true,
        superuser: false,
    }
}

#[test]
fn the_preflight_answer_parses_with_an_unset_track() {
    let text = "{\"max_connections\" : 100, \"superuser_reserved_connections\" : 3, \"reserved_connections\" : 0, \
                \"other_sessions\" : 2, \"shared_preload_libraries\" : \"\", \"pg_stat_statements_track\" : null, \
                \"track_io_timing\" : \"off\", \"server_version\" : \"19.0\", \"pg_read_all_stats\" : false, \
                \"superuser\" : true}\n";
    let settings = PgSettings::parse(text).unwrap();
    assert_eq!(
        (
            settings.free_sessions(),
            settings.pg_stat_statements_track,
            settings.pg_read_all_stats,
            settings.superuser
        ),
        (95, None, false, true)
    );
    assert!(PgSettings::parse("not json").is_err());
}

#[test]
fn the_preflight_needs_pool_plus_pipe_plus_headroom_free_sessions() {
    assert!(ready().check("gamebackend").is_ok());
    let exact = PgSettings {
        max_connections: 141,
        ..ready()
    };
    assert_eq!(exact.free_sessions(), 128);
    assert!(exact.check("gamebackend").is_ok());
    let short = PgSettings {
        max_connections: 140,
        ..ready()
    };
    let err = short.check("gamebackend").unwrap_err();
    assert!(
        err.contains("ALTER SYSTEM SET max_connections = 141;") && err.contains("restart Postgres"),
        "{err}"
    );
    let reserved = PgSettings {
        max_connections: 148,
        reserved_connections: 8,
        ..ready()
    };
    assert_eq!(reserved.free_sessions(), 127);
    assert!(reserved.check("gamebackend").is_err());
    let busy = PgSettings {
        max_connections: 141,
        other_sessions: 11,
        ..ready()
    };
    assert!(busy.check("gamebackend").is_err());
    let superuser = PgSettings {
        max_connections: 141,
        superuser_reserved_connections: 4,
        ..ready()
    };
    assert!(superuser.check("gamebackend").is_err());
}

#[test]
fn the_preflight_needs_pg_stat_statements_preloaded() {
    let none = PgSettings {
        shared_preload_libraries: String::new(),
        ..ready()
    };
    let err = none.check("gamebackend").unwrap_err();
    assert!(
        err.contains("ALTER SYSTEM SET shared_preload_libraries = 'pg_stat_statements';")
            && err.contains("restart Postgres"),
        "{err}"
    );
    let other = PgSettings {
        shared_preload_libraries: "auto_explain".to_string(),
        ..ready()
    };
    assert!(other
        .check("gamebackend")
        .unwrap_err()
        .contains("'auto_explain,pg_stat_statements'"));
    let quoted = PgSettings {
        shared_preload_libraries: "\"pg_stat_statements\", auto_explain".to_string(),
        ..ready()
    };
    assert!(quoted.check("gamebackend").is_ok());
}

#[test]
fn the_preflight_needs_track_all() {
    for track in [Some("top"), Some("none"), None] {
        let settings = PgSettings {
            pg_stat_statements_track: track.map(str::to_string),
            ..ready()
        };
        let err = settings.check("gamebackend").unwrap_err();
        assert!(
            err.contains("ALTER SYSTEM SET pg_stat_statements.track = 'all';") && err.contains("pg_reload_conf()"),
            "{err}"
        );
    }
    let both = PgSettings {
        shared_preload_libraries: String::new(),
        pg_stat_statements_track: None,
        ..ready()
    };
    let err = both.check("gamebackend").unwrap_err();
    assert!(
        err.contains("shared_preload_libraries") && err.contains("pg_stat_statements.track"),
        "{err}"
    );
}

#[test]
fn the_preflight_needs_pg_read_all_stats_or_superuser() {
    let blind = PgSettings {
        pg_read_all_stats: false,
        ..ready()
    };
    let err = blind.check("gamebackend").unwrap_err();
    assert!(err.contains("GRANT pg_read_all_stats TO \"gamebackend\";"), "{err}");
    assert!(blind.check("Load Runner").unwrap_err().contains("TO \"Load Runner\";"));
    // A lowercase reserved word is still an identifier only when quoted.
    assert!(blind.check("user").unwrap_err().contains("TO \"user\";"));
    assert!(PgSettings {
        pg_read_all_stats: false,
        superuser: true,
        ..ready()
    }
    .check("postgres")
    .is_ok());
    assert!(PREFLIGHT_SQL.contains("pg_has_role('pg_read_all_stats', 'USAGE')") && PREFLIGHT_SQL.contains("rolsuper"));
}

#[test]
fn the_preflight_needs_pg_read_all_settings_or_superuser_before_reading_settings() {
    let blind = Privileges {
        pg_read_all_settings: false,
        superuser: false,
    };
    let err = blind.check("gamebackend").unwrap_err();
    assert!(err.contains("GRANT pg_read_all_settings TO \"gamebackend\";"), "{err}");
    assert!(blind.check("Load Runner").unwrap_err().contains("TO \"Load Runner\";"));
    assert!(Privileges {
        pg_read_all_settings: true,
        superuser: false
    }
    .check("gamebackend")
    .is_ok());
    assert!(Privileges {
        pg_read_all_settings: false,
        superuser: true
    }
    .check("postgres")
    .is_ok());
    assert_eq!(
        Privileges::parse("{\"pg_read_all_settings\" : false, \"superuser\" : true}\n").unwrap(),
        Privileges {
            pg_read_all_settings: false,
            superuser: true
        },
    );
    // The privilege query itself must read no superuser-only setting.
    assert!(
        PRIVILEGE_SQL.contains("pg_has_role(current_user, 'pg_read_all_settings', 'USAGE')")
            && PRIVILEGE_SQL.contains("rolsuper")
    );
    assert!(!PRIVILEGE_SQL.contains("current_setting"));
}

#[test]
fn the_run_database_needs_the_extension_and_the_reset_grant() {
    assert!(DatabaseCheck {
        extension: true,
        reset: true
    }
    .check("gamebackend")
    .is_ok());
    for check in [
        DatabaseCheck {
            extension: false,
            reset: false,
        },
        DatabaseCheck {
            extension: true,
            reset: false,
        },
    ] {
        let err = check.check("gamebackend").unwrap_err();
        assert!(
            err.contains("CREATE EXTENSION IF NOT EXISTS pg_stat_statements;"),
            "{err}"
        );
        assert!(
            err.contains("GRANT EXECUTE ON FUNCTION pg_stat_statements_reset TO \"gamebackend\";"),
            "{err}"
        );
        assert!(err.contains("GRANT pg_read_all_stats TO \"gamebackend\";"), "{err}");
        assert!(err.contains("GRANT pg_read_all_settings TO \"gamebackend\";"), "{err}");
    }
    assert!(DatabaseCheck {
        extension: false,
        reset: false
    }
    .check("Load Runner")
    .unwrap_err()
    .contains("TO \"Load Runner\";"));
    assert_eq!(
        DatabaseCheck::parse("{\"extension\" : true, \"reset\" : false}\n").unwrap(),
        DatabaseCheck {
            extension: true,
            reset: false
        }
    );
}

const FLEET_HELPER_ENV: &str = "LOADGEN_NATIVE_FLEET_HELPER";
const FLEET_OUT_ENV: &str = "LOADGEN_NATIVE_FLEET_OUT";
const FLEET_TRIGGER_ENV: &str = "LOADGEN_NATIVE_FLEET_TRIGGER";

/// Not a test on its own: the body of a fleet child. It writes its `TOKIO_WORKER_THREADS` to `FLEET_OUT_ENV`, waits
/// for the file `FLEET_TRIGGER_ENV` names to exist, then exits with the code `exit:<n>` names, or sleeps on `hang`.
/// The minute-long sleeps are hang guards only: no test outcome waits for one to end.
#[test]
fn fleet_helper() {
    let Some(mode) = std::env::var_os(FLEET_HELPER_ENV) else {
        return;
    };
    let mode = mode.into_string().unwrap();
    if let Some(out) = std::env::var_os(FLEET_OUT_ENV) {
        let workers = std::env::var("TOKIO_WORKER_THREADS").unwrap_or_default();
        std::fs::write(out, workers).unwrap();
    }
    if let Some(trigger) = std::env::var_os(FLEET_TRIGGER_ENV) {
        let guard = Instant::now() + Duration::from_secs(60);
        while !Path::new(&trigger).exists() && Instant::now() < guard {
            thread::sleep(Duration::from_millis(10));
        }
    }
    if let Some(code) = mode.strip_prefix("exit:") {
        std::process::exit(code.parse().unwrap());
    }
    thread::sleep(Duration::from_secs(60));
}

fn fleet_child(mode: &str, out: Option<&Path>) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "native::tests::fleet_helper", "--test-threads=1"])
        .env(FLEET_HELPER_ENV, mode)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(out) = out {
        command.env(FLEET_OUT_ENV, out);
    }
    command
}

fn read_when_written(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            if !text.is_empty() {
                return text;
            }
        }
        assert!(Instant::now() < deadline, "{} not written in 30 s", path.display());
        thread::sleep(Duration::from_millis(20));
    }
}

fn fleet_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loadgen-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn stats_rows(stats: Vec<u8>) -> Vec<serde_json::Value> {
    String::from_utf8(stats)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn pids_of(rows: &[serde_json::Value], role: &str) -> BTreeSet<u64> {
    rows.iter()
        .filter(|row| row["role"] == role)
        .map(|row| row["pid"].as_u64().unwrap())
        .collect()
}

fn gen_exit(name: &str, state: &str, exit_code: Option<i64>) -> GenExit {
    GenExit {
        name: name.to_string(),
        state: state.to_string(),
        exit_code,
    }
}

#[test]
fn the_fleet_turns_exits_into_gen_exits_and_kills_a_generator_past_the_drain_grace() {
    let dir = fleet_dir("fleet");
    let (server_out, hang_out) = (dir.join("server.txt"), dir.join("hang.txt"));
    let all = logical_cpus().unwrap();
    let server_cpu = CpuSet::single(all.iter().last().unwrap());
    let mut fleet = Fleet::new().unwrap();
    let server = fleet
        .spawn(
            Role::Server,
            "server",
            fleet_child("hang", Some(&server_out)),
            &server_cpu,
        )
        .unwrap();
    let ok = fleet
        .spawn(Role::Generator, "gen-0", fleet_child("exit:0", None), &all)
        .unwrap();
    let failed = fleet
        .spawn(Role::Generator, "gen-1", fleet_child("exit:3", None), &all)
        .unwrap();
    let hung = fleet
        .spawn(Role::Generator, "gen-2", fleet_child("hang", Some(&hang_out)), &all)
        .unwrap();
    assert_eq!((server.worker_threads, hung.worker_threads), (1, all.len()));
    assert_eq!(read_when_written(&server_out), server.worker_threads.to_string());
    assert_eq!(read_when_written(&hang_out), hung.worker_threads.to_string());

    // The grace "expires" once only gen-2 runs and three passes have sampled, not on a clock.
    let timing = DriveTiming {
        duration: Duration::ZERO,
        drain_grace: Duration::from_secs(3600),
        sample_every: Duration::from_millis(50),
    };
    let mut stats = Vec::new();
    let (mut ticks, mut passes) = (0, 0);
    let outcome = fleet
        .drive_until(
            timing,
            &mut stats,
            |_| ticks += 1,
            |_, running| {
                passes += 1;
                running == 1 && passes >= 3
            },
        )
        .unwrap();

    assert!(ticks >= 3, "{ticks} ticks");
    assert!(outcome.server_exit.is_none());
    assert_eq!(
        outcome.generators,
        vec![
            gen_exit("gen-0", "exited", Some(0)),
            gen_exit("gen-1", "exited", Some(3)),
            gen_exit("gen-2", "killed", None)
        ]
    );
    assert!(
        fleet.server_exit().unwrap().is_none(),
        "the drive leaves the server running"
    );

    let rows = stats_rows(stats);
    assert_eq!(pids_of(&rows, "server"), BTreeSet::from([u64::from(server.pid)]));
    let generators = pids_of(&rows, "generator");
    assert!(
        generators.contains(&u64::from(hung.pid)),
        "generator rows {generators:?}"
    );
    assert!(
        generators.is_subset(&BTreeSet::from([
            u64::from(ok.pid),
            u64::from(failed.pid),
            u64::from(hung.pid)
        ])),
        "{generators:?}"
    );
    assert!(rows.iter().all(|row| row.as_object().unwrap().len() == 4
        && row["t_ms"].is_u64()
        && row["cpu_pct"].as_f64().unwrap() >= 0.0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_server_exit_mid_drive_ends_the_drive_and_is_returned() {
    let dir = fleet_dir("fleet-server-exit");
    let (server_out, trigger) = (dir.join("server.txt"), dir.join("exit-now"));
    let all = logical_cpus().unwrap();
    let mut fleet = Fleet::new().unwrap();
    let mut server_child = fleet_child("exit:7", Some(&server_out));
    server_child.env(FLEET_TRIGGER_ENV, &trigger);
    let server = fleet
        .spawn(
            Role::Server,
            "server",
            server_child,
            &CpuSet::single(all.iter().last().unwrap()),
        )
        .unwrap();
    fleet
        .spawn(Role::Generator, "gen-0", fleet_child("hang", None), &all)
        .unwrap();
    read_when_written(&server_out);

    // The server exits once the second pass has sampled it; the grace never expires, so only the server's exit
    // ends this drive before the hung generator's one-minute hang guard.
    let timing = DriveTiming {
        duration: Duration::ZERO,
        drain_grace: Duration::from_secs(3600),
        sample_every: Duration::from_millis(50),
    };
    let mut stats = Vec::new();
    let mut ticks = 0;
    let outcome = fleet
        .drive_until(
            timing,
            &mut stats,
            |_| {
                ticks += 1;
                if ticks == 2 {
                    std::fs::write(&trigger, "").unwrap();
                }
            },
            |_, _| false,
        )
        .unwrap();

    assert_eq!(
        outcome.server_exit.and_then(|status| status.code()),
        Some(7),
        "{outcome:?}"
    );
    assert_eq!(outcome.generators, vec![gen_exit("gen-0", "killed", None)]);
    assert_eq!(
        pids_of(&stats_rows(stats), "server"),
        BTreeSet::from([u64::from(server.pid)])
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Blocks until the child `pid` has exited, without reaping it, so the fleet still reads its exit status.
fn wait_exited_unreaped(pid: u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        // SAFETY: the handle is checked before use and closed once.
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            assert!(!handle.is_null(), "OpenProcess {pid}");
            let waited = WaitForSingleObject(handle, 30_000);
            CloseHandle(handle);
            assert_eq!(waited, WAIT_OBJECT_0, "pid {pid} did not exit in 30 s");
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: `info` is a zeroed out-parameter; WNOWAIT leaves the child waitable for the fleet.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let waited = libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT);
            assert_eq!(waited, 0, "waitid {pid}: {}", std::io::Error::last_os_error());
        }
    }
}

#[test]
fn a_server_exit_in_the_pass_that_sees_the_last_generator_end_is_returned() {
    let dir = fleet_dir("fleet-last-pass");
    let (server_out, generator_out, trigger) = (dir.join("server.txt"), dir.join("gen.txt"), dir.join("exit-now"));
    let all = logical_cpus().unwrap();
    let mut fleet = Fleet::new().unwrap();
    let mut server_child = fleet_child("exit:7", Some(&server_out));
    server_child.env(FLEET_TRIGGER_ENV, &trigger);
    let server = fleet
        .spawn(
            Role::Server,
            "server",
            server_child,
            &CpuSet::single(all.iter().last().unwrap()),
        )
        .unwrap();
    let mut generator_child = fleet_child("exit:0", Some(&generator_out));
    generator_child.env(FLEET_TRIGGER_ENV, &trigger);
    let generator = fleet.spawn(Role::Generator, "gen-0", generator_child, &all).unwrap();
    read_when_written(&server_out);
    read_when_written(&generator_out);

    // Both exit inside the first pass, after its CPU sample and before it reaps anyone, so that one pass sees the
    // last generator gone and the server gone.
    let timing = DriveTiming {
        duration: Duration::ZERO,
        drain_grace: Duration::from_secs(3600),
        sample_every: Duration::from_millis(50),
    };
    let mut stats = Vec::new();
    let mut ticks = 0;
    let outcome = fleet
        .drive_until(
            timing,
            &mut stats,
            |_| {
                ticks += 1;
                if ticks == 1 {
                    std::fs::write(&trigger, "").unwrap();
                    wait_exited_unreaped(generator.pid);
                    wait_exited_unreaped(server.pid);
                }
            },
            |_, _| false,
        )
        .unwrap();

    assert_eq!(ticks, 1);
    assert_eq!(
        outcome.server_exit.and_then(|status| status.code()),
        Some(7),
        "{outcome:?}"
    );
    assert_eq!(outcome.generators, vec![gen_exit("gen-0", "exited", Some(0))]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_fleet_without_a_server_is_an_error_before_the_drive() {
    let all = logical_cpus().unwrap();
    let mut fleet = Fleet::new().unwrap();
    fleet
        .spawn(Role::Generator, "gen-0", fleet_child("exit:0", None), &all)
        .unwrap();
    let timing = DriveTiming {
        duration: Duration::ZERO,
        drain_grace: Duration::ZERO,
        sample_every: Duration::from_millis(10),
    };
    let mut ticks = 0;
    let err = fleet.drive(timing, &mut Vec::new(), |_| ticks += 1).unwrap_err();
    assert!(err.contains("no server"), "{err}");
    assert_eq!(ticks, 0, "no pass runs");
}

#[test]
fn the_fleet_waits_for_the_smoke_run_and_keeps_it_out_of_the_drive() {
    let all = logical_cpus().unwrap();
    let mut fleet = Fleet::new().unwrap();
    fleet
        .spawn(
            Role::Server,
            "server",
            fleet_child("hang", None),
            &CpuSet::single(all.iter().last().unwrap()),
        )
        .unwrap();
    let smoke = fleet
        .spawn(Role::Smoke, "smoke", fleet_child("exit:4", None), &all)
        .unwrap();
    assert_eq!(fleet.wait(smoke.pid).unwrap().code(), Some(4));
    assert_eq!(
        fleet.wait(smoke.pid).unwrap().code(),
        Some(4),
        "a second wait returns the kept status"
    );
    let timing = DriveTiming {
        duration: Duration::ZERO,
        drain_grace: Duration::from_secs(3600),
        sample_every: Duration::from_millis(10),
    };
    let outcome = fleet
        .drive_until(timing, &mut Vec::new(), |_| {}, |_, _| false)
        .unwrap();
    assert!(
        outcome.generators.is_empty() && outcome.server_exit.is_none(),
        "{outcome:?}"
    );
}

#[test]
fn generator_and_smoke_argv_and_env() {
    let target = DriveTarget {
        http_port: 18080,
        ca: PathBuf::from("/run/loadgen-ca/edge-ca.crt"),
        fronts: "40,30,30".to_string(),
        api_key: "dev-key-client".to_string(),
    };
    let load = GeneratorLoad {
        users: 2000,
        ramp_per_sec: 50,
        duration_secs: 120,
        party_hold_secs: 30,
    };
    let out = Path::new("/run/loadgen/current");
    let shared = [
        "drive",
        "--http-base",
        "http://127.0.0.1:18080",
        "--quic-addr",
        "127.0.0.1:19100",
        "--ca",
        "/run/loadgen-ca/edge-ca.crt",
        "--fronts",
        "40,30,30",
        "--api-key",
        "dev-key-client",
    ];
    let args = |command: &Command| {
        command
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let envs = |command: &Command| {
        command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_str().unwrap().to_string(),
                    value.map(|value| value.to_str().unwrap().to_string()),
                )
            })
            .collect::<BTreeMap<_, _>>()
    };
    let program = Path::new("loadgen");

    let generator = generator_command(program, &target, load, out);
    let mut expected: Vec<String> = shared.iter().map(|arg| arg.to_string()).collect();
    expected.extend(
        [
            "--users",
            "2000",
            "--ramp-per-sec",
            "50",
            "--duration-secs",
            "120",
            "--party-hold-secs",
            "30",
            "--out-dir",
            "/run/loadgen/current",
        ]
        .map(String::from),
    );
    assert_eq!(args(&generator), expected);
    assert!(
        envs(&generator).keys().all(|key| INHERITED_ENV.contains(&key.as_str())),
        "{:?}",
        envs(&generator)
    );

    let smoke = smoke_command(program, &target, Path::new("/run/smoke"));
    let mut expected: Vec<String> = shared.iter().map(|arg| arg.to_string()).collect();
    expected.extend(["--smoke", "--out-dir", "/run/smoke"].map(String::from));
    assert_eq!(args(&smoke), expected);
    let smoke_env = envs(&smoke);
    assert_eq!(smoke_env.get("LOADGEN_PARTY_HOLD_SECS"), Some(&Some("0".to_string())));
    assert!(
        smoke_env
            .keys()
            .all(|key| key == "LOADGEN_PARTY_HOLD_SECS" || INHERITED_ENV.contains(&key.as_str())),
        "{smoke_env:?}"
    );
}

/// Not a test on its own: prints the child's RLIMIT_NOFILE as `nofile <soft> <hard>`.
#[cfg(target_os = "linux")]
#[test]
fn nofile_helper() {
    if std::env::var_os(HELPER_ENV).is_none() {
        return;
    }
    let mut files: libc::rlimit = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) }, 0);
    println!("nofile {} {}", files.rlim_cur, files.rlim_max);
}

#[cfg(target_os = "linux")]
#[test]
fn a_pinned_linux_child_has_its_open_files_soft_limit_at_the_hard_limit() {
    use std::os::unix::process::CommandExt;
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "native::tests::nofile_helper",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(HELPER_ENV, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Lowers the soft limit before spawn_pinned's own pre_exec runs, so the child only sees soft == hard if it was raised.
    unsafe {
        command.pre_exec(|| {
            let mut files: libc::rlimit = std::mem::zeroed();
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut files) != 0 {
                return Err(io::Error::last_os_error());
            }
            files.rlim_cur = files.rlim_max.min(64);
            if libc::setrlimit(libc::RLIMIT_NOFILE, &files) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let group = KillGroup::new().unwrap();
    let child = spawn_pinned(command, &target_cpus(), &group).unwrap();
    let output = child.wait_with_output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text
        .lines()
        .find_map(|line| line.split_once("nofile ").map(|(_, rest)| rest.to_string()))
        .expect("nofile line");
    let (soft, hard) = line.split_once(' ').unwrap();
    assert_eq!(soft, hard, "{text}");
    assert!(
        hard.parse::<u64>().unwrap() > 64,
        "hard limit {hard}: the test cannot tell a raise from the lowered value"
    );
}

#[test]
fn the_server_pipe_mirrors_match_core_app() {
    assert_eq!(SERVER_PIPE_CLIENTS as usize, app::DEFAULT_PIPE_CLIENTS);
    assert_eq!(SERVER_PIPE_TX_CONNECTIONS as usize, app::DEFAULT_PIPE_TX_CONNECTIONS);
}
