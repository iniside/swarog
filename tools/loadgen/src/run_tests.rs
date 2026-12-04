use super::*;

/// The gateway of the generators' bridge network in compose.loadgen.yaml.
const GENERATOR_GATEWAY: &str = "172.29.93.1";

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

#[test]
fn parse_sizes_generators_by_players_and_quic_share() {
    let run = parse(&args("--players 100000 --duration-secs 600")).unwrap();
    assert_eq!(run.generators, 4);
    assert_eq!(run.players_per_generator, 25_000);
    assert_eq!(run.quic_players_per_generator, 7_500);
    assert_eq!(run.ramp_per_sec, 334);
    assert_eq!(run.ramp_per_generator, 84);
    assert_eq!(run.fronts, "40,30,30");
    let quic_heavy = parse(&args("--players 100000 --duration-secs 600 --fronts 0,1,0")).unwrap();
    assert_eq!(quic_heavy.generators, 10);
    assert_eq!(quic_heavy.quic_players_per_generator, 10_000);
    let small = parse(&args("--players 10000 --duration-secs 300 --ramp-per-sec 100")).unwrap();
    assert_eq!((small.generators, small.players_per_generator, small.ramp_per_generator), (1, 10_000, 100));
}

#[test]
fn parse_refuses_what_a_generator_cannot_run() {
    let err = parse(&args("--players 100000 --generators 2 --duration-secs 600 --fronts 0,1,0")).unwrap_err();
    assert!(err.contains("QUIC players per generator"), "{err}");
    let err = parse(&args("--players 10000 --duration-secs 10 --ramp-per-sec 10")).unwrap_err();
    assert!(err.contains("do not all start"), "{err}");
    assert!(parse(&args("--duration-secs 10")).unwrap_err().contains("--players is required"));
    assert!(parse(&args("--players 3 --generators 4 --duration-secs 10")).is_err());
    assert!(parse(&args("--players 0 --duration-secs 10")).unwrap_err().contains("must be positive"));
    assert!(parse(&args("--players 10 --duration-secs 10 --fronts 1,2")).is_err());
    assert!(parse(&args("--players 10 --duration-secs 10 --bogus")).is_err());
    assert!(parse(&args("--players")).is_err());
}

#[test]
fn smoke_only_needs_no_load_size() {
    let run = parse(&args("--smoke-only --fresh --fronts 1,0,1")).unwrap();
    assert!(run.smoke_only && run.fresh && !run.down);
    assert_eq!(run.generators, 0);
    assert_eq!(
        compose_env(&run, None),
        vec![
            ("LOADGEN_FRONTS".to_string(), "1,0,1".to_string()),
            ("LOADGEN_SERVER_CPUS".to_string(), "1".to_string()),
            ("LOADGEN_API_KEY".to_string(), "dev-key-client".to_string()),
            ("LOADGEN_SERVER_PROFILE".to_string(), "release".to_string())
        ]
    );
}

#[test]
fn profile_cpu_records_after_the_ramp_and_builds_the_profiling_server() {
    // 20 players per generator at 2 per second: a 10 s ramp, so the window opens 20 s into the drive.
    let run = parse(&args("--players 20 --duration-secs 120 --ramp-per-sec 2 --profile-cpu --down")).unwrap();
    assert_eq!(run.profile_cpu_secs, Some(PROFILE_DEFAULT_SECS));
    assert!(run.down, "a valueless --profile-cpu leaves the next flag alone");
    assert_eq!(profile_delay_secs(&run), 20);
    let env = compose_env(&run, None);
    assert!(env.contains(&("LOADGEN_SERVER_PROFILE".to_string(), "profiling".to_string())), "{env:?}");
    assert!(!env.iter().any(|(key, _)| key == "LOADGEN_PROFILE_DELAY_SECS" || key == "LOADGEN_PROFILE_AT_UNIX"), "{env:?}");
    assert!(env.contains(&("LOADGEN_PROFILE_SECS".to_string(), "60".to_string())), "{env:?}");
    let run = parse(&args("--players 20 --duration-secs 150 --ramp-per-sec 2 --profile-cpu 128")).unwrap();
    assert_eq!(run.profile_cpu_secs, Some(128), "20 + 128 + the 2 s margin fits 150");
    let err = parse(&args("--players 20 --duration-secs 150 --ramp-per-sec 2 --profile-cpu 129")).unwrap_err();
    assert!(err.contains("does not end 2 s before --duration-secs 150"), "{err}");
    assert!(parse(&args("--smoke-only --profile-cpu 20")).unwrap_err().contains("--smoke-only"));
    assert!(parse(&args("--players 20 --duration-secs 120 --profile-cpu 0")).unwrap_err().contains("must be positive"));
    assert!(parse(&args("--players 20 --duration-secs 120 --profile-cpu soon")).is_err());
    let plain = compose_env(&parse(&args("--players 20 --duration-secs 120")).unwrap(), None);
    assert!(plain.contains(&("LOADGEN_SERVER_PROFILE".to_string(), "release".to_string())), "{plain:?}");
    assert!(!plain.iter().any(|(key, _)| key.starts_with("LOADGEN_PROFILE_")), "{plain:?}");
}

#[test]
fn one_off_containers_are_not_generators() {
    assert_eq!(GENERATOR_IDS_ARGS, ["ps", "-a", "-q", "loadgen"]);
    let text = "False 2026-12-02T20:45:49.5Z\nTrue 2026-12-02T20:40:00Z\nFalse 2026-12-02T20:45:50Z\n";
    assert_eq!(earliest_started_unix(&without_oneoffs(text)).unwrap(), earliest_started_unix("2026-12-02T20:45:49.5Z").unwrap());
    assert!(INSPECT_STARTED_FORMAT.contains("com.docker.compose.oneoff"));
}

#[test]
fn the_perf_target_is_the_start_plus_the_delay_and_compose_sleeps_until_it() {
    assert_eq!(perf_target_env(1_000_000, 20), ("LOADGEN_PROFILE_AT_UNIX".to_string(), "1000020".to_string()));
    let compose = include_str!("../../../compose.loadgen.yaml");
    let perf = compose.split("\n  perf:\n").nth(1).expect("the perf service");
    assert!(perf.contains("LOADGEN_PROFILE_AT_UNIX") && !perf.contains("LOADGEN_PROFILE_DELAY_SECS"), "{perf}");
    assert!(perf.contains("\"$${LOADGEN_PROFILE_AT_UNIX:?}\""), "an empty target must fail, not start at once: {perf}");
    assert!(perf.contains("sleep \"$$left\" || exit 1"), "{perf}");
}

#[test]
fn the_window_starts_at_the_earliest_generator_start_rounded_up() {
    // 2026-12-02T20:45:49Z is 1_796_244_349 s; a fraction rounds up, the earliest line wins.
    assert_eq!(earliest_started_unix("2026-12-02T20:45:49Z\n").unwrap(), 1_796_244_349);
    assert_eq!(earliest_started_unix("2026-12-02T20:45:49.000000000Z").unwrap(), 1_796_244_349);
    assert_eq!(earliest_started_unix("2026-12-02T20:45:50.5Z\n2026-12-02T20:45:49.482123456Z\n").unwrap(), 1_796_244_350);
    assert_eq!(earliest_started_unix("1970-01-01T00:00:00Z").unwrap(), 0);
    assert_eq!(earliest_started_unix("2024-03-01T00:00:00Z").unwrap(), 1_709_251_200);
    assert!(earliest_started_unix("").is_err());
    assert!(earliest_started_unix("2026-12-02T20:45:49+01:00").is_err());
    assert!(earliest_started_unix("0001-01-01T00:00:00Z").is_err(), "a container that never started");
    assert!(earliest_started_unix("soon").is_err());
}

#[test]
fn the_perf_wait_runs_after_the_after_snapshot_and_the_plans() {
    assert_eq!(post_drive_order(true), vec![PostDrive::SnapshotAfter, PostDrive::ExplainTop, PostDrive::FinishPerf]);
    assert_eq!(post_drive_order(false), vec![PostDrive::SnapshotAfter, PostDrive::ExplainTop]);
}

#[test]
fn the_default_server_build_stays_release_and_perf_is_opt_in() {
    let dockerfile = include_str!("../../../Dockerfile");
    assert!(dockerfile.contains("ARG SERVER_PROFILE=release"), "the image default is the release profile");
    let compose = include_str!("../../../compose.loadgen.yaml");
    assert!(compose.contains("SERVER_PROFILE: ${LOADGEN_SERVER_PROFILE:-release}"));
    let perf = compose.split("\n  perf:\n").nth(1).expect("the perf service");
    assert!(perf.contains("profiles: [perf]") && perf.contains("pid: \"service:server\""), "{perf}");
    assert!(perf.contains("perf record -F 99 --call-graph dwarf -p 1"), "{perf}");
}

#[test]
fn the_api_key_reaches_the_generators_and_the_recorded_args() {
    let run = parse(&args("--players 10 --duration-secs 10 --api-key other-client")).unwrap();
    assert!(compose_env(&run, None).contains(&("LOADGEN_API_KEY".to_string(), "other-client".to_string())));
    assert_eq!(serde_json::to_value(&run).unwrap()["api_key"], "other-client", "config.json records it under args");
    assert!(parse(&args("--smoke-only --api-key")).is_err());
}

#[test]
fn the_server_is_limited_to_one_cpu_unless_told_otherwise() {
    assert_eq!(parse(&args("--smoke-only")).unwrap().server_cpus, "1");
    let run = parse(&args("--players 10 --duration-secs 10 --server-cpus 2.5")).unwrap();
    assert_eq!(run.server_cpus, "2.5");
    assert!(compose_env(&run, None).contains(&("LOADGEN_SERVER_CPUS".to_string(), "2.5".to_string())));
    for bad in ["0", "-1", "many", "NaN"] {
        let err = parse(&args(&format!("--smoke-only --server-cpus {bad}"))).unwrap_err();
        assert!(err.contains("--server-cpus"), "{err}");
    }
}

#[test]
fn generator_env_carries_the_per_generator_share() {
    let run = parse(&args("--players 30 --generators 4 --duration-secs 60 --ramp-per-sec 9")).unwrap();
    let env = compose_env(&run, None);
    assert!(env.contains(&("LOADGEN_PLAYERS".to_string(), "8".to_string())));
    assert!(env.contains(&("LOADGEN_RAMP_PER_SEC".to_string(), "3".to_string())));
    assert!(env.contains(&("LOADGEN_DURATION_SECS".to_string(), "60".to_string())));
}

#[test]
fn live_blockers_reads_tasklist_and_ps() {
    let tasklist = "\"System\",\"4\",\"Services\",\"0\",\"8 K\"\n\"cargo.exe\",\"100\",\"Console\",\"1\",\"9,000 K\"\n\"rustc.exe\",\"101\",\"Console\",\"1\",\"1 K\"\n\"cargo.exe\",\"102\",\"Console\",\"1\",\"1 K\"\n\"loadgen.exe\",\"103\",\"Console\",\"1\",\"1 K\"\n\"cargo-watch.exe\",\"104\",\"Console\",\"1\",\"1 K\"\n";
    assert_eq!(live_blockers(tasklist, true), vec!["cargo", "rustc"]);
    let ps = "systemd\n/usr/bin/devctl\nbash\nverifyctl\nloadgen\n";
    assert_eq!(live_blockers(ps, false), vec!["devctl", "verifyctl"]);
    assert!(live_blockers("\"explorer.exe\",\"1\"\n", true).is_empty());
}

#[test]
fn utc_stamp_formats_civil_time() {
    assert_eq!(utc_stamp(0), "19700101-000000");
    assert_eq!(utc_stamp(951_782_400 + 3_723), "20000229-010203");
    assert_eq!(utc_stamp(1_798_761_599), "20261231-235959");
}

#[test]
fn parse_compose_ps_reads_lines_and_arrays() {
    let lines = "{\"Name\":\"swarog-loadgen-loadgen-1\",\"State\":\"exited\",\"ExitCode\":0}\n{\"Name\":\"swarog-loadgen-loadgen-2\",\"State\":\"running\",\"ExitCode\":0}\n";
    let replicas = parse_compose_ps(lines).unwrap();
    assert_eq!(replicas.len(), 2);
    assert_eq!(replicas[1].state, "running");
    let array = "[{\"Name\":\"g\",\"State\":\"exited\",\"ExitCode\":1}]";
    assert_eq!(parse_compose_ps(array).unwrap()[0].exit_code, Some(1));
    assert!(parse_compose_ps("  \n").unwrap().is_empty());
    assert!(parse_compose_ps("not json").is_err());
}

#[test]
fn smoke_only_takes_the_baseline_before_the_smoke() {
    assert_eq!(setup_order(false), [Setup::Smoke, Setup::Baseline]);
    assert_eq!(setup_order(true), [Setup::Baseline, Setup::Smoke]);
}

#[test]
fn unobserved_keeps_names_and_drops_stale_states() {
    let stale = vec![GenExit { name: "g-1".to_string(), state: "running".to_string(), exit_code: Some(0) }];
    assert_eq!(unobserved(stale), vec![GenExit { name: "g-1".to_string(), state: NOT_OBSERVED.to_string(), exit_code: None }]);
}

#[test]
fn redact_hides_secrets_in_the_server_environment() {
    let env = json!({"DATABASE_URL": "postgres://u:p@h/db", "ACCOUNTS_SIGNING_KEK": "k", "MAIL_SMTP_PASSWORD": null, "PORT": ":8080"});
    let redacted = redact(&env);
    assert_eq!(redacted["DATABASE_URL"], "<redacted>");
    assert_eq!(redacted["ACCOUNTS_SIGNING_KEK"], "<redacted>");
    assert_eq!(redacted["MAIL_SMTP_PASSWORD"], Value::Null);
    assert_eq!(redacted["PORT"], ":8080");
}

#[test]
fn snapshot_sql_reads_every_statement_and_the_table_and_index_views() {
    assert!(!PG_SNAPSHOT_SQL.contains("LIMIT"), "every statement of the database is collected");
    for needle in ["track_io_timing", "toplevel", "userid", "shared_blk_read_time", "pg_stat_user_tables", "pg_stat_user_indexes", "seq_tup_read", "n_dead_tup", "idx_tup_read"] {
        assert!(PG_SNAPSHOT_SQL.contains(needle), "{needle}");
    }
}

#[test]
fn the_explain_session_is_read_only_and_the_snapshot_session_is_not() {
    let read_only = psql_args(true, "EXPLAIN (GENERIC_PLAN) SELECT 1");
    let at = read_only.iter().position(|arg| arg == "-e").expect("an env flag");
    assert_eq!(read_only[at + 1], "PGOPTIONS=-c default_transaction_read_only=on");
    assert!(at < read_only.iter().position(|arg| arg == "postgres").unwrap(), "the flag is an exec option: {read_only:?}");
    assert_eq!(read_only.last().unwrap(), "EXPLAIN (GENERIC_PLAN) SELECT 1");
    assert!(!psql_args(false, "SELECT 1").iter().any(|arg| arg.contains("PGOPTIONS")));
}

#[test]
fn psql_runs_against_the_host_network_port() {
    let args = psql_args(false, "SELECT 1");
    let at = args.iter().position(|arg| arg == "-p").expect("a port flag");
    assert_eq!(args[at + 1], "15432");
    assert!(include_str!("../../../compose.loadgen.yaml").contains("port=15432"), "the profile starts postgres on the same port");
}

#[test]
fn the_load_profile_runs_the_stack_on_the_host_network_and_the_generators_on_a_bridge() {
    let compose = include_str!("../../../compose.loadgen.yaml");
    assert_eq!(compose.matches("network_mode: host").count(), 4, "postgres, admin-seed, server, perf; not the generators");
    assert!(compose.contains("networks: [generators]") && compose.contains("subnet: 172.29.93.0/24"));
    assert!(compose.contains(&format!("gateway: {GENERATOR_GATEWAY}")));
    assert!(compose.contains("net.ipv4.ip_local_port_range: \"20000 65535\""), "a bridge generator may set its own port range");
    assert!(compose.contains("PLAYER_EDGE_ADDR=:19100"));
    let host = format!("${{{SERVER_HOST_VAR}:-{GENERATOR_GATEWAY}}}");
    assert!(compose.contains(&format!("{host}:{QUIC_PORT}")), "the generators dial the gateway unless the run names a host");
    assert!(compose.contains(&format!("http://{host}:")), "the generators dial the HTTP port at the same host");
    assert!(compose.contains("listen_addresses=127.0.0.1"), "postgres listens on loopback only");
}

#[test]
fn config_json_names_the_address_the_generators_dial() {
    let run = parse(&args("--smoke-only")).unwrap();
    assert!(compose_env(&run, None).iter().all(|(key, _)| key != SERVER_HOST_VAR), "a local run leaves the compose default");
    let env = compose_env(&run, Some("159.69.137.186"));
    assert!(env.contains(&(SERVER_HOST_VAR.to_string(), "159.69.137.186".to_string())));
    let services = json!({ "loadgen": { "entrypoint": [
        "/usr/local/bin/loadgen", "drive", "--http-base", "http://159.69.137.186:18081", "--quic-addr", "159.69.137.186:19100", "--ca", "/ca/edge-ca.crt"
    ] } });
    assert_eq!(generator_flag(&services, "--http-base"), json!("http://159.69.137.186:18081"));
    assert_eq!(generator_flag(&services, "--quic-addr"), json!("159.69.137.186:19100"));
    let cut = json!({ "loadgen": { "entrypoint": ["/usr/local/bin/loadgen", "drive", "--quic-addr"] } });
    assert_eq!(generator_flag(&cut, "--quic-addr"), Value::Null);
    assert_eq!(generator_flag(&json!({}), "--http-base"), Value::Null);
}

#[test]
fn compose_drops_an_inherited_server_host_unless_the_run_sets_one() {
    let server_host = |compose: &Compose| {
        let command = compose.command(&["config"]);
        let found = command.get_envs().find(|(key, _)| *key == std::ffi::OsStr::new(SERVER_HOST_VAR)).map(|(_, value)| value.map(|v| v.to_os_string()));
        found
    };
    let run = parse(&args("--smoke-only")).unwrap();
    let local = Compose { root: PathBuf::from("."), env: compose_env(&run, None), host: Host::Local };
    assert_eq!(server_host(&local), Some(None), "removed, so a shell value cannot reach compose");
    let remote = Compose { root: PathBuf::from("."), env: compose_env(&run, Some("159.69.137.186")), host: Host::Local };
    assert_eq!(server_host(&remote), Some(Some(std::ffi::OsString::from("159.69.137.186"))));
}

#[test]
fn the_generator_network_mode_is_read_from_the_resolved_compose_config() {
    let bridge = json!({ "loadgen": { "networks": { "generators": null } } });
    assert_eq!(generator_network_mode(&bridge), json!("bridge"));
    assert_eq!(generator_network_mode(&json!({ "loadgen": { "network_mode": "host" } })), json!("host"));
    assert_eq!(generator_network_mode(&json!({})), Value::Null);
}

#[test]
fn net_sysctl_readback_is_parsed() {
    let text = "net.core.rmem_max = 33554432\nnet.core.wmem_max = 212992\n";
    assert_eq!(
        parse_net_sysctls(text).unwrap(),
        NetSysctls { rmem_max: 33_554_432, wmem_max: 212_992 }
    );
    let rmem_only = "net.core.rmem_max = 1\n";
    assert!(parse_net_sysctls(rmem_only).unwrap_err().contains("wmem_max"));
    assert!(parse_net_sysctls("net.core.rmem_max = x\nnet.core.wmem_max = 1\n").is_err());
    let two_values = "net.core.rmem_max = 1 2\nnet.core.wmem_max = 1\n";
    assert!(parse_net_sysctls(two_values).unwrap_err().contains("want 1"));
}

#[test]
fn net_sysctl_readback_survives_wsl_nuls() {
    // wsl.exe output read as UTF-16-in-bytes: a BOM and a NUL after every character.
    let text = "net.core.rmem_max = 33554432\nnet.core.wmem_max = 33554432\n";
    let wide: String = std::iter::once('\u{feff}').chain(text.chars().flat_map(|c| [c, '\0'])).collect();
    assert_eq!(parse_net_sysctls(&wide).unwrap(), parse_net_sysctls(text).unwrap());
}

#[test]
fn a_failed_plans_write_is_recorded_for_the_report() {
    let dir = std::env::temp_dir().join(format!("loadgen-plans-{}-{}", std::process::id(), line!()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    plans_failed(&dir, "loadgen run: write pg-plans.txt: disk full");
    let recorded = std::fs::read_to_string(dir.join(report::PLANS_ERROR_FILE)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(recorded, "loadgen run: write pg-plans.txt: disk full");
}

#[test]
fn wait_sample_excludes_the_sampling_backend() {
    assert!(PG_WAIT_SQL.contains("pid <> pg_backend_pid()"));
    assert!(PG_WAIT_SQL.contains("datname = current_database()"));
}

#[test]
fn the_load_profile_turns_on_track_io_timing() {
    assert!(include_str!("../../../compose.loadgen.yaml").contains("track_io_timing=on"));
}

#[test]
fn party_hold_reaches_the_generators_and_config_json() {
    let run = parse(&args("--players 30 --duration-secs 600 --party-hold-secs 300")).unwrap();
    assert_eq!(run.party_hold_secs, 300);
    assert!(compose_env(&run, None).contains(&("LOADGEN_PARTY_HOLD_SECS".to_string(), "300".to_string())));
    assert_eq!(serde_json::to_value(&run).unwrap()["party_hold_secs"], 300);
    let plain = parse(&args("--players 30 --duration-secs 600")).unwrap();
    assert!(compose_env(&plain, None).contains(&("LOADGEN_PARTY_HOLD_SECS".to_string(), "0".to_string())));
}

#[test]
fn party_hold_is_refused_with_smoke_only_and_kept_out_of_the_smoke() {
    assert!(parse(&args("--smoke-only --party-hold-secs 60")).unwrap_err().contains("--smoke-only"));
    assert_eq!(parse(&args("--smoke-only --party-hold-secs 0")).unwrap().party_hold_secs, 0);
    let smoke = smoke_command("/out/smoke");
    let service = smoke.iter().position(|arg| *arg == "loadgen").unwrap();
    let env = smoke.iter().position(|arg| *arg == "LOADGEN_PARTY_HOLD_SECS=0").unwrap();
    assert!(env < service && smoke[env - 1] == "-e", "{smoke:?}");
}

/// The program and its arguments, as the OS receives them.
fn argv(command: &Command) -> Vec<String> {
    std::iter::once(command.get_program()).chain(command.get_args()).map(|word| word.to_string_lossy().into_owned()).collect()
}

fn ssh_host() -> Host {
    Host::Ssh { alias: "bench".to_string(), dir: "/srv/swarog".to_string() }
}

/// The argv every compose call starts with, project, profiles and files included.
const COMPOSE_PREFIX: [&str; 14] = [
    "docker", "compose", "-p", "swarog-loadgen", "--profile", "loadgen", "--profile", "perf",
    "-f", "compose.yaml", "-f", "compose.dev.yaml", "-f", "compose.loadgen.yaml",
];

const SSH_PREFIX: [&str; 16] = [
    "ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3",
    "bench", "cd", "--", "'/srv/swarog'", "&&", "exec", "env",
];

fn expected(prefix: &[&str], rest: &[&str]) -> Vec<String> {
    prefix.iter().chain(rest).map(|word| word.to_string()).collect()
}

#[test]
fn a_local_stack_call_keeps_the_docker_argv() {
    let run = parse(&args("--smoke-only")).unwrap();
    let compose = Compose { root: PathBuf::from("repo"), env: compose_env(&run, None), host: Host::Local };
    let up = compose.command(&["up", "-d", "postgres", "server"]);
    assert_eq!(argv(&up), expected(&COMPOSE_PREFIX, &["up", "-d", "postgres", "server"]));
    assert_eq!(up.get_current_dir(), Some(Path::new("repo")));
    assert!(up.get_envs().any(|(key, value)| key == "LOADGEN_FRONTS" && value == Some(std::ffi::OsStr::new(&run.fronts))));
    let sql = "SELECT 'a b'";
    let plain = ["exec", "-T", "postgres", "psql", "-p", "15432", "-U", "gamebackend", "-d", "gamebackend", "-v", "ON_ERROR_STOP=1", "-At", "-c", sql];
    let psql = psql_args(false, sql);
    assert_eq!(argv(&compose.command(&psql.iter().map(String::as_str).collect::<Vec<_>>())), expected(&COMPOSE_PREFIX, &plain));
    let read_only = [
        "exec", "-T", "-e", "PGOPTIONS=-c default_transaction_read_only=on", "postgres", "psql", "-p", "15432", "-U", "gamebackend", "-d",
        "gamebackend", "-v", "ON_ERROR_STOP=1", "-At", "-c", sql,
    ];
    let psql = psql_args(true, sql);
    assert_eq!(argv(&compose.command(&psql.iter().map(String::as_str).collect::<Vec<_>>())), expected(&COMPOSE_PREFIX, &read_only));
    let ids = vec!["a1".to_string(), "b2".to_string()];
    let stats = stats_command(&Host::Local, &ids);
    assert_eq!(argv(&stats), ["docker", "stats", "--no-stream", "--format", "json", "a1", "b2"]);
    assert!(stats.get_current_dir().is_none() && stats.get_envs().count() == 0, "stats inherits the environment and directory");
    let inspect = inspect_command(&Host::Local, &ids);
    assert_eq!(argv(&inspect), ["docker", "inspect", "--format", INSPECT_STARTED_FORMAT, "a1", "b2"]);
    assert!(inspect.get_current_dir().is_none() && inspect.get_envs().count() == 0);
    let read = ["docker", "run", "--rm", "--network", "host", "alpine:3.22", "sysctl", "net.core.rmem_max", "net.core.wmem_max"];
    assert_eq!(argv(&sysctl_read_command(&Host::Local)), read);
    let set = "sysctl -w net.core.rmem_max=33554432 net.core.wmem_max=33554432";
    let want: Vec<&str> = if cfg!(windows) {
        vec!["wsl.exe", "-d", "docker-desktop", "-u", "root", "sh", "-c", set]
    } else {
        vec!["docker", "run", "--rm", "--privileged", "--network", "host", "alpine:3.22", "sh", "-c", set]
    };
    assert_eq!(argv(&sysctl_set_command(&Host::Local)), want);
}

#[test]
fn a_remote_stack_call_quotes_each_word_and_passes_the_compose_env_before_docker() {
    let run = parse(&args("--smoke-only --api-key it's")).unwrap();
    let compose = Compose { root: PathBuf::from("repo"), env: compose_env(&run, None), host: ssh_host() };
    let sql = "SELECT 'a b'";
    let psql = psql_args(true, sql);
    let command = compose.command(&psql.iter().map(String::as_str).collect::<Vec<_>>());
    let mut want = expected(&SSH_PREFIX, &["-u", "'LOADGEN_SERVER_HOST'"]);
    want.extend(compose_env(&run, None).iter().map(|(key, value)| crate::host::quote(&format!("{key}={value}"))));
    assert!(want.contains(&"'LOADGEN_API_KEY=it'\\''s'".to_string()));
    want.extend(COMPOSE_PREFIX.iter().map(|word| crate::host::quote(word)));
    want.extend(
        ["exec", "-T", "-e", "'PGOPTIONS=-c default_transaction_read_only=on'", "postgres", "psql", "-p", "15432", "-U", "gamebackend"]
            .iter()
            .map(|word| if word.starts_with('\'') { word.to_string() } else { crate::host::quote(word) }),
    );
    want.extend(["'-d'", "'gamebackend'", "'-v'", "'ON_ERROR_STOP=1'", "'-At'", "'-c'", "'SELECT '\\''a b'\\'''"].map(String::from));
    assert_eq!(argv(&command), want);
    assert!(command.get_current_dir().is_none() && command.get_envs().count() == 0, "the env travels in the argv, not ssh's environment");
    let set_host = Compose { env: compose_env(&run, Some("10.0.0.2")), ..compose };
    let config = argv(&set_host.command(&["config"]));
    assert!(!config.contains(&"-u".to_string()), "a run that sets the server host does not unset it");
    assert!(config.contains(&"'LOADGEN_SERVER_HOST=10.0.0.2'".to_string()));
    let ids = vec!["a1".to_string()];
    assert_eq!(argv(&stats_command(&ssh_host(), &ids)), expected(&SSH_PREFIX, &["'docker'", "'stats'", "'--no-stream'", "'--format'", "'json'", "'a1'"]));
    let mut inspect = expected(&SSH_PREFIX, &["'docker'", "'inspect'", "'--format'"]);
    inspect.extend([crate::host::quote(INSPECT_STARTED_FORMAT), "'a1'".to_string()]);
    assert_eq!(argv(&inspect_command(&ssh_host(), &ids)), inspect);
    let set = argv(&sysctl_set_command(&ssh_host()));
    assert_eq!(set[SSH_PREFIX.len()..SSH_PREFIX.len() + 3], ["'docker'", "'run'", "'--rm'"], "a remote host never goes through wsl.exe");
}


#[test]
fn a_remote_run_takes_profile_cpu() {
    let run = parse(&args("--players 20 --duration-secs 120 --ramp-per-sec 2 --profile-cpu --remote bench")).unwrap();
    assert_eq!((run.profile_cpu_secs, run.remote.map(|remote| remote.alias)), (Some(PROFILE_DEFAULT_SECS), Some("bench".to_string())));
}

/// Each call of `per_host` as (host, argv).
fn calls(stack: &Compose, generators: &Compose, verb: &[&str], services: &[&str]) -> Vec<(Host, Vec<String>)> {
    per_host(stack, generators, verb, services).into_iter().map(|(compose, call)| (compose.host.clone(), argv(&compose.command(&call)))).collect()
}

fn quoted(words: &[&str]) -> Vec<String> {
    words.iter().map(|word| crate::host::quote(word)).collect()
}

/// The ssh argv of a compose call on `ssh_host()` with `env`: everything after the env words.
fn after_env(argv: &[String], env: &[(String, String)]) -> Vec<String> {
    argv[SSH_PREFIX.len() + env.len()..].to_vec()
}

#[test]
fn a_local_run_keeps_its_mixed_compose_calls_whole() {
    let run = parse(&args("--smoke-only")).unwrap();
    let stack = Compose { root: PathBuf::from("repo"), env: compose_env(&run, None), host: Host::Local };
    let generators = Compose { root: PathBuf::from("repo"), env: compose_env(&run, None), host: Host::Local };
    assert_eq!(
        calls(&stack, &generators, &["build"], &["server", "loadgen", "perf"]),
        vec![(Host::Local, expected(&COMPOSE_PREFIX, &["build", "server", "loadgen", "perf"]))]
    );
    assert_eq!(
        calls(&stack, &generators, &["rm", "-f", "-s"], &["loadgen", "perf"]),
        vec![(Host::Local, expected(&COMPOSE_PREFIX, &["rm", "-f", "-s", "loadgen", "perf"]))]
    );
    let sampled = docker_sampled(&stack, &generators, true);
    assert_eq!(sampled.len(), 1, "one host, one sample of the whole project");
    assert_eq!(argv(&sampled[0].0.command(&docker_sample_ps(sampled[0].1))), expected(&COMPOSE_PREFIX, &["ps", "-q"]));
}

#[test]
fn a_remote_run_splits_mixed_compose_calls_per_host() {
    let run = parse(&args("--smoke-only")).unwrap();
    let env = compose_env(&run, Some("10.0.0.2"));
    let stack = Compose { root: PathBuf::from("repo"), env: env.clone(), host: ssh_host() };
    let generators = Compose { root: PathBuf::from("repo"), env: env.clone(), host: Host::Local };
    let remote = |rest: &[&str]| {
        let mut want = quoted(&COMPOSE_PREFIX);
        want.extend(quoted(rest));
        want
    };
    let split = |verb: &[&str], services: &[&str]| -> Vec<(Host, Vec<String>)> {
        calls(&stack, &generators, verb, services)
            .into_iter()
            .map(|(host, argv)| if host == Host::Local { (host, argv) } else { (host, after_env(&argv, &env)) })
            .collect()
    };
    assert_eq!(
        split(&["build"], &["server", "loadgen", "perf"]),
        vec![(ssh_host(), remote(&["build", "server", "perf"])), (Host::Local, expected(&COMPOSE_PREFIX, &["build", "loadgen"]))]
    );
    assert_eq!(split(&["build"], &["server", "loadgen"]), vec![(ssh_host(), remote(&["build", "server"])), (Host::Local, expected(&COMPOSE_PREFIX, &["build", "loadgen"]))]);
    assert_eq!(
        split(&["rm", "-f", "-s"], &["loadgen", "perf"]),
        vec![(ssh_host(), remote(&["rm", "-f", "-s", "perf"])), (Host::Local, expected(&COMPOSE_PREFIX, &["rm", "-f", "-s", "loadgen"]))]
    );
    assert_eq!(split(&["rm", "-f", "-s"], &["loadgen"]), vec![(Host::Local, expected(&COMPOSE_PREFIX, &["rm", "-f", "-s", "loadgen"]))], "a host with no service gets no call");
    let sampled = |profiling: bool| -> Vec<(Host, Vec<String>)> {
        docker_sampled(&stack, &generators, profiling)
            .into_iter()
            .map(|(compose, services)| {
                let argv = argv(&compose.command(&docker_sample_ps(services)));
                if compose.host == Host::Local { (Host::Local, argv) } else { (compose.host.clone(), after_env(&argv, &env)) }
            })
            .collect()
    };
    assert_eq!(sampled(false), vec![(ssh_host(), remote(&["ps", "-q", "postgres", "server"])), (Host::Local, expected(&COMPOSE_PREFIX, &["ps", "-q", "loadgen"]))]);
    assert_eq!(
        sampled(true),
        vec![(ssh_host(), remote(&["ps", "-q", "postgres", "server", "perf"])), (Host::Local, expected(&COMPOSE_PREFIX, &["ps", "-q", "loadgen"]))],
        "a remote sidecar is sampled on its host"
    );
}

#[test]
fn the_compose_env_carries_every_variable_the_compose_file_reads_with_the_run_values_on_top() {
    let run = parse(&args("--smoke-only --fronts 1,0,1")).unwrap();
    let shell = |key: &str| match key {
        "LOADGEN_SERVER_MEM" => Some("16g".to_string()),
        "LOADGEN_FRONTS" => Some("9,9,9".to_string()),
        "LOADGEN_HTTP_PORT" => Some("1".to_string()),
        "LOADGEN_SERVER_HOST" => Some("192.0.2.9".to_string()),
        "LOADGEN_PLAYERS" => Some("7".to_string()),
        "SWAROG_FEATURES" => Some("loadtest".to_string()),
        "SWAROG_DB_PASSWORD" => Some("db-secret".to_string()),
        "ACCOUNTS_SIGNING_KEK" => Some("kek-secret".to_string()),
        "MAIL_SMTP_PASSWORD" => Some("smtp-secret".to_string()),
        "SWAROG_TLS_DIR" => Some("/local/tls".to_string()),
        "PATH" => Some("/bin".to_string()),
        _ => None,
    };
    let env = run_env(&run, None, "18081", shell);
    let value = |key: &str| {
        let found: Vec<&String> = env.iter().filter(|(name, _)| name == key).map(|(_, value)| value).collect();
        assert!(found.len() <= 1, "{key} is set once: {env:?}");
        found.first().map(|value| value.as_str())
    };
    assert_eq!(value("LOADGEN_SERVER_MEM"), Some("16g"), "a variable the run does not own is forwarded");
    assert_eq!(value("LOADGEN_PLAYERS"), Some("7"), "a smoke run leaves the load variables to the shell, as before");
    assert_eq!(value("LOADGEN_FRONTS"), Some("1,0,1"), "the run's value wins");
    assert_eq!(value("LOADGEN_HTTP_PORT"), Some("18081"), "the port the run's HTTP client dials");
    assert_eq!(value(SERVER_HOST_VAR), None, "a shell server host is never forwarded");
    assert_eq!(value("PATH"), None);
    let remote = run_env(&run, Some("10.0.0.2"), "18080", shell);
    assert!(remote.contains(&(SERVER_HOST_VAR.to_string(), "10.0.0.2".to_string())));
    let over_ssh = argv(&Compose { root: PathBuf::from("repo"), env: remote.clone(), host: ssh_host() }.command(&["up"]));
    assert!(over_ssh.contains(&"'LOADGEN_SERVER_MEM=16g'".to_string()) && over_ssh.contains(&"'LOADGEN_HTTP_PORT=18080'".to_string()), "{over_ssh:?}");
    assert!(over_ssh.contains(&"'SWAROG_FEATURES=loadtest'".to_string()), "a compose.yaml build arg reaches the host's compose: {over_ssh:?}");
    for key in COMPOSE_VARS_NOT_FORWARDED {
        assert_eq!(value(key), None, "{key} is never forwarded");
        assert!(!remote.iter().any(|(name, _)| name == key), "{key} is never forwarded: {remote:?}");
        assert!(!over_ssh.iter().any(|arg| arg.contains(key)), "{key} stays out of the ssh argv: {over_ssh:?}");
    }
    assert!(!over_ssh.iter().any(|arg| arg.contains("secret") || arg.contains("/local/tls")), "{over_ssh:?}");
}

#[test]
fn compose_vars_list_every_variable_of_every_compose_file() {
    let files = [
        ("compose.yaml", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../compose.yaml"))),
        ("compose.dev.yaml", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../compose.dev.yaml"))),
        ("compose.loadgen.yaml", include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../compose.loadgen.yaml"))),
    ];
    assert_eq!(files.map(|(name, _)| name), COMPOSE_FILES, "every file the run's compose loads is scanned");
    let is_name = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_';
    let mut found: Vec<String> = Vec::new();
    for (_, text) in files {
        // `${VAR}` interpolation; `$${VAR}` is the container shell's, not compose's.
        for (at, _) in text.match_indices("${") {
            if at > 0 && text.as_bytes()[at - 1] == b'$' {
                continue;
            }
            found.push(text[at + 2..].chars().take_while(|c| is_name(*c)).collect());
        }
        // A pass-through `environment` entry: `- VAR` with no value.
        for line in text.lines() {
            if let Some(name) = line.trim().strip_prefix("- ").filter(|name| !name.is_empty() && name.chars().all(is_name)) {
                found.push(name.to_string());
            }
        }
    }
    found.sort();
    found.dedup();
    assert!(found.iter().all(|name| !name.is_empty()), "{found:?}");
    let forwarded: Vec<String> = COMPOSE_VARS.iter().map(|name| name.to_string()).collect();
    let excluded: Vec<String> = COMPOSE_VARS_NOT_FORWARDED.iter().map(|name| name.to_string()).collect();
    let both: Vec<&String> = forwarded.iter().filter(|name| excluded.contains(name)).collect();
    assert!(both.is_empty(), "a variable is either forwarded or not: {both:?}");
    let mut listed: Vec<String> = forwarded.into_iter().chain(excluded).collect();
    listed.sort();
    assert_eq!(listed, found, "every compose variable is forwarded or excluded, and nothing else is listed");
}

#[test]
fn the_http_client_dials_only_the_family_the_generators_dial() {
    assert_eq!(http_bind_address("127.0.0.1"), IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    assert_eq!(http_bind_address("[2001:db8::1]"), IpAddr::V6(Ipv6Addr::UNSPECIFIED));
    assert_eq!(http_bind_address("bench.example.org"), IpAddr::V4(Ipv4Addr::UNSPECIFIED), "a name counts as IPv4, as for the generators");
    // A server reachable over IPv6 alone, behind a name that resolves to both families: the IPv4-bound client must not
    // reach it, while a client of its IPv6 address does.
    let Ok(listener) = std::net::TcpListener::bind("[::1]:0") else { return };
    let port = listener.local_addr().unwrap().port().to_string();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0u8; 1024];
            let _ = stream.read(&mut request);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok");
        }
    });
    assert_eq!(Http::new("[::1]", &port).unwrap().get("/readyz").unwrap().0, 200);
    let v4 = Http::new("localhost", &port).unwrap().get("/readyz");
    assert!(v4.is_err(), "the IPv4-bound client reached the IPv6-only server: {v4:?}");
}

/// A command that runs for about `secs` seconds.
fn slow_command(secs: u32) -> Command {
    if cfg!(windows) {
        let mut command = Command::new("ping");
        command.args(["-n", &(secs + 1).to_string(), "127.0.0.1"]);
        command
    } else {
        let mut command = Command::new("sleep");
        command.arg(secs.to_string());
        command
    }
}

#[test]
fn a_remote_sample_that_outlives_its_tick_is_killed() {
    let start = Instant::now();
    let err = sample_output(&ssh_host(), slow_command(5), Some(start + Duration::from_millis(300)), "docker stats on bench").unwrap_err();
    assert!(err.contains("docker stats on bench") && err.contains("killed"), "{err}");
    assert!(start.elapsed() < Duration::from_secs(3), "killed at the deadline, not waited out: {:?}", start.elapsed());
    let quick = sample_output(&ssh_host(), slow_command(0), Some(Instant::now() + Duration::from_secs(10)), "quick").unwrap();
    assert!(quick.status.success());
}

#[test]
fn a_remote_status_keeps_the_end_of_stderr() {
    let mut command = if cfg!(windows) { Command::new("cmd") } else { Command::new("sh") };
    if cfg!(windows) {
        command.args(["/C", "echo", "first", "1>&2", "&", "echo", "boom", "1>&2", "&", "exit", "/b", "3"]);
    } else {
        command.args(["-c", "echo first >&2; echo boom >&2; exit 3"]);
    }
    let (status, tail) = status_keeping_stderr(command).unwrap();
    assert_eq!(status.code(), Some(3));
    assert_eq!(tail.lines().map(str::trim).collect::<Vec<_>>(), ["first", "boom"]);
}

#[test]
fn a_remote_perf_window_reads_the_host_clock_just_before_the_generators_start() {
    use DriveStart::*;
    assert_eq!(drive_start_order(false, false), vec![RemoveGenerators, GeneratorsUp]);
    assert_eq!(drive_start_order(false, true), vec![RemoveGenerators, GeneratorsUp], "no perf, no host clock or clear");
    assert_eq!(drive_start_order(true, false), vec![RemoveGenerators, GeneratorsUp, ReadGeneratorsStart, StartPerf], "locally the window keeps StartedAt");
    assert_eq!(
        drive_start_order(true, true),
        vec![RemoveGenerators, ClearPerfOutput, ReadHostClock, GeneratorsUp, StartPerf],
        "the remote output is emptied before perf starts, and the host clock is read just before the generators' up"
    );
}

#[test]
fn the_perf_target_comes_from_a_host_clock_reading() {
    let clock = host_clock("1796244349.987654321\n", 1_796_244_349_000, 1_796_244_349_400).unwrap();
    assert_eq!(clock, HostClock { unix_secs: 1_796_244_349, offset_ms: 787 }, "seconds floored as date +%s; offset against the round trip's midpoint");
    assert_eq!(perf_target_env(clock.unix_secs, 20), ("LOADGEN_PROFILE_AT_UNIX".to_string(), "1796244369".to_string()));
    assert_eq!(host_clock("1796244349.5", 1_796_244_350_000, 1_796_244_350_000).unwrap().offset_ms, -500, "a host behind this machine");
    assert!(host_clock("1796244349.%N", 0, 0).is_err(), "a date without %N");
    assert!(host_clock("1796244349", 0, 0).is_err());
    assert!(host_clock("", 0, 0).is_err());
}

#[test]
fn the_remote_perf_output_is_cleared_in_a_container_and_copied_back_file_by_file() {
    assert!(perf_output_clear_command(&Host::Local).is_none(), "the local current is fresh already");
    let clear = argv(&perf_output_clear_command(&ssh_host()).unwrap());
    assert_eq!(
        after_env(&clear, &[]),
        quoted(&["docker", "run", "--rm", "-v", "/srv/swarog/run/loadgen/current:/out", ALPINE_IMAGE, "find", "/out", "-mindepth", "1", "-delete"])
    );
    assert!(compose_text().contains("./run/loadgen/current:/out"), "PERF_OUT_DIR is the sidecar's bind source");
    assert_eq!(perf_file_script("perf.log"), "if [ -f 'run/loadgen/current/perf.log' ]; then echo present && cat 'run/loadgen/current/perf.log'; else echo absent; fi");
    assert_eq!(copied_file(b"present\nline 1\nline 2\n").unwrap(), Some(&b"line 1\nline 2\n"[..]));
    assert_eq!(copied_file(b"present\n").unwrap(), Some(&b""[..]), "an empty file is copied");
    assert_eq!(copied_file(b"absent\n").unwrap(), None);
    assert!(copied_file(b"").is_err() && copied_file(b"what\n").is_err());
}

fn compose_text() -> &'static str {
    include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../compose.loadgen.yaml"))
}

/// A sidecar whose `copy_back` writes `files` into the run directory, as a remote copy does.
struct FakeSidecar {
    wait: Result<(), String>,
    files: Vec<(&'static str, &'static str)>,
    copy: Result<(), String>,
    removed: std::cell::Cell<bool>,
}

impl FakeSidecar {
    fn new(wait: Result<(), String>, files: Vec<(&'static str, &'static str)>, copy: Result<(), String>) -> FakeSidecar {
        FakeSidecar { wait, files, copy, removed: std::cell::Cell::new(false) }
    }
}

impl PerfSidecar for FakeSidecar {
    fn wait(&self) -> Result<(), String> {
        self.wait.clone()
    }

    fn copy_back(&self, dir: &Path) -> Result<(), String> {
        for (name, text) in &self.files {
            std::fs::write(dir.join(name), text).unwrap();
        }
        self.copy.clone()
    }

    fn remove(&self) {
        self.removed.set(true);
    }
}

fn perf_dir(line: u32) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("loadgen-perf-{}-{line}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn a_perf_failure_reads_the_log_after_it_is_copied_back() {
    let dir = perf_dir(line!());
    let sidecar = FakeSidecar::new(Ok(()), vec![(report::PERF_LOG_FILE, "start\nperf: permission denied\n")], Ok(()));
    perf_failed(&sidecar, &dir, "loadgen run: no window start");
    let recorded = std::fs::read_to_string(dir.join(report::PERF_ERROR_FILE)).unwrap();
    assert!(recorded.starts_with("loadgen run: no window start") && recorded.contains("perf: permission denied"), "{recorded}");
    let failed_copy = FakeSidecar::new(Ok(()), Vec::new(), Err("loadgen run: the copy of perf.log on bench exited with 255".to_string()));
    perf_failed(&failed_copy, &dir, "boom");
    let recorded = std::fs::read_to_string(dir.join(report::PERF_ERROR_FILE)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(recorded.starts_with("boom\nloadgen run: the copy of perf.log"), "a failed copy is part of the error: {recorded}");
}

#[test]
fn finish_perf_copies_back_after_the_wait_and_before_it_records_a_failure() {
    let dir = perf_dir(line!());
    let failed = FakeSidecar::new(Err("the perf sidecar exited with 1".to_string()), vec![(report::PERF_LOG_FILE, "inferno: no stacks\n")], Ok(()));
    finish_perf(&failed, &dir);
    let recorded = std::fs::read_to_string(dir.join(report::PERF_ERROR_FILE)).unwrap();
    assert!(recorded.starts_with("the perf sidecar exited with 1") && recorded.contains("inferno: no stacks"), "{recorded}");
    assert!(failed.removed.get());
    std::fs::remove_dir_all(&dir).unwrap();

    let dir = perf_dir(line!());
    let clean = FakeSidecar::new(Ok(()), vec![(report::PERF_SVG_FILE, "<svg/>"), (report::PERF_FOLDED_FILE, "main;work 3\n")], Ok(()));
    finish_perf(&clean, &dir);
    assert!(!dir.join(report::PERF_ERROR_FILE).exists() && dir.join(report::PERF_SVG_FILE).is_file() && clean.removed.get());
    std::fs::remove_dir_all(&dir).unwrap();

    let dir = perf_dir(line!());
    std::fs::write(dir.join(report::PERF_ERROR_FILE), "the start failed").unwrap();
    let late = FakeSidecar::new(Err("not waited for".to_string()), Vec::new(), Err("copy failed".to_string()));
    finish_perf(&late, &dir);
    let recorded = std::fs::read_to_string(dir.join(report::PERF_ERROR_FILE)).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(recorded, "the start failed", "an earlier failure is not waited on and stays the recorded one");
    assert!(late.removed.get());
}

#[test]
fn config_json_marks_a_local_and_a_remote_stack() {
    let net = NetSysctls { rmem_max: UDP_BUFFER_MAX, wmem_max: UDP_BUFFER_MAX };
    let services = json!({ "server": { "network_mode": "host" } });
    let local_args = parse(&args("--smoke-only")).unwrap();
    let local = config_json(&local_args, &services, &services, "18080", net, stack_json(None));
    let mut keys: Vec<&str> = local.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        [
            "args", "generators", "network_mode", "ports", "postgres_command", "server_cpus", "server_environment", "server_mem_limit",
            "stack", "udp_buffers",
        ],
        "a local run keeps its keys and adds stack alone"
    );
    assert_eq!(local["stack"], json!({ "remote": false }));
    assert!(local["args"].get("remote").is_none(), "{}", local["args"]);
    assert_eq!(local["udp_buffers"], json!({ "rmem_max": UDP_BUFFER_MAX, "wmem_max": UDP_BUFFER_MAX }));

    let remote_args = parse(&args("--smoke-only --remote bench --remote-dir /srv/swarog")).unwrap();
    let remote = remote_args.remote.clone().unwrap();
    let generators = json!({ "loadgen": { "entrypoint": ["loadgen", "drive", "--http-base", "http://192.0.2.7:18080", "--quic-addr", "192.0.2.7:19100"] } });
    let record = RemoteStack { remote: &remote, host: "192.0.2.7", commit: "00468a0c", clock_offset_ms: -42 };
    let config = config_json(&remote_args, &services, &generators, "18080", net, stack_json(Some(&record)));
    assert_eq!(
        config["stack"],
        json!({ "remote": true, "alias": "bench", "host": "192.0.2.7", "dir": "/srv/swarog", "commit": "00468a0c", "clock_offset_ms": -42 })
    );
    assert_eq!((config["generators"]["http_base"].clone(), config["generators"]["quic_addr"].clone()), (json!("http://192.0.2.7:18080"), json!("192.0.2.7:19100")));
}
