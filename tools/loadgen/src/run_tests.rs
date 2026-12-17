use super::*;

fn args(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_string).collect()
}

#[test]
fn parse_sizes_generators_by_users_and_quic_share() {
    let run = parse(&args("--users 100000 --duration-secs 600")).unwrap();
    assert_eq!(run.generators, 4);
    assert_eq!(run.users_per_generator, 25_000);
    assert_eq!(run.quic_users_per_generator, 7_500);
    assert_eq!(run.ramp_per_sec, 334);
    assert_eq!(run.ramp_per_generator, 84);
    assert_eq!(run.fronts, "40,30,30");
    let quic_heavy = parse(&args("--users 100000 --duration-secs 600 --fronts 0,1,0")).unwrap();
    assert_eq!(quic_heavy.generators, 10);
    assert_eq!(quic_heavy.quic_users_per_generator, 10_000);
    let small = parse(&args("--users 10000 --duration-secs 300 --ramp-per-sec 100")).unwrap();
    assert_eq!(
        (small.generators, small.users_per_generator, small.ramp_per_generator),
        (1, 10_000, 100)
    );
}

#[test]
fn parse_refuses_what_a_generator_cannot_run() {
    let err = parse(&args(
        "--users 100000 --generators 2 --duration-secs 600 --fronts 0,1,0",
    ))
    .unwrap_err();
    assert!(err.contains("QUIC users per generator"), "{err}");
    let err = parse(&args("--users 10000 --duration-secs 10 --ramp-per-sec 10")).unwrap_err();
    assert!(err.contains("do not all start"), "{err}");
    assert!(parse(&args("--duration-secs 10"))
        .unwrap_err()
        .contains("--users is required"));
    assert!(parse(&args("--users 3 --generators 4 --duration-secs 10")).is_err());
    assert!(parse(&args("--users 0 --duration-secs 10"))
        .unwrap_err()
        .contains("must be positive"));
    assert!(parse(&args("--users 10 --duration-secs 10 --fronts 1,2")).is_err());
    assert!(parse(&args("--users 10 --duration-secs 10 --bogus")).is_err());
    assert!(parse(&args("--users")).is_err());
}

#[test]
fn parse_defaults_leave_the_cpus_binaries_and_psql_to_the_host() {
    let run = parse(&args("--users 10 --duration-secs 10")).unwrap();
    assert_eq!(
        (
            run.server_cpu,
            run.generator_cpus.as_deref(),
            run.server_bin.as_deref(),
            run.psql.as_deref()
        ),
        (None, None, None, None)
    );
    assert_eq!(
        (
            run.fronts.as_str(),
            run.api_key.as_str(),
            run.party_hold_secs,
            run.smoke_only
        ),
        ("40,30,30", "dev-key-client", 0, false)
    );
}

#[test]
fn parse_takes_the_native_flags() {
    let run = parse(&args("--users 10 --duration-secs 10 --server-cpu 15 --generator-cpus 0-3,8 --server-bin bin/server --psql /usr/bin/psql")).unwrap();
    assert_eq!(run.server_cpu, Some(15));
    assert_eq!(run.generator_cpus.as_deref(), Some("0-3,8"));
    assert_eq!(run.server_bin, Some(PathBuf::from("bin/server")));
    assert_eq!(run.psql, Some(PathBuf::from("/usr/bin/psql")));
    // The list is kept in its canonical form, as config.json records it.
    assert_eq!(
        parse(&args("--smoke-only --generator-cpus 3,1,2"))
            .unwrap()
            .generator_cpus
            .as_deref(),
        Some("1-3")
    );
    for bad in [
        "--server-cpu -1",
        "--server-cpu x",
        "--generator-cpus 3-1",
        "--generator-cpus a",
        "--server-cpu",
        "--psql",
    ] {
        assert!(parse(&args(&format!("--smoke-only {bad}"))).is_err(), "{bad}");
    }
}

#[test]
fn removed_docker_and_remote_flags_are_unknown() {
    for flag in [
        "--remote host",
        "--remote-dir /opt/x",
        "--profile-cpu",
        "--profile-cpu 30",
        "--fresh",
        "--down",
        "--server-cpus 1",
    ] {
        let err = parse(&args(&format!("--users 10 --duration-secs 10 {flag}"))).unwrap_err();
        let name = flag.split_whitespace().next().unwrap();
        assert!(err.contains(&format!("unknown flag {name:?}")), "{flag}: {err}");
    }
    assert!(
        !USAGE.contains("--remote") && !USAGE.contains("--profile-cpu") && !USAGE.contains("--server-cpus"),
        "{USAGE}"
    );
}

#[test]
fn smoke_only_needs_no_load_size() {
    let run = parse(&args("--smoke-only --fronts 1,0,1")).unwrap();
    assert!(run.smoke_only);
    assert_eq!((run.generators, run.users_per_generator), (0, 0));
}

#[test]
fn the_api_key_and_party_hold_are_recorded_in_the_args() {
    let run = parse(&args(
        "--users 30 --duration-secs 600 --api-key other-client --party-hold-secs 300",
    ))
    .unwrap();
    let recorded = serde_json::to_value(&run).unwrap();
    assert_eq!(
        (recorded["api_key"].as_str(), recorded["party_hold_secs"].as_u64()),
        (Some("other-client"), Some(300))
    );
    assert!(parse(&args("--smoke-only --api-key")).is_err());
    assert!(parse(&args("--smoke-only --party-hold-secs 60"))
        .unwrap_err()
        .contains("--smoke-only"));
    assert_eq!(
        parse(&args("--smoke-only --party-hold-secs 0"))
            .unwrap()
            .party_hold_secs,
        0
    );
}

fn cpus(list: &str) -> CpuSet {
    CpuSet::parse(list).unwrap()
}

/// Siblings of an 8-CPU host with two threads per core: CPU n shares its core with n ^ 1.
fn pairs(cpu: usize) -> std::io::Result<CpuSet> {
    Ok([cpu, cpu ^ 1].into_iter().collect())
}

#[test]
fn the_server_gets_the_highest_cpu_and_the_generators_every_cpu_off_its_core() {
    let run = parse(&args("--smoke-only")).unwrap();
    let plan = plan_cpus(&run, &cpus("0-7"), pairs).unwrap();
    assert_eq!(
        plan,
        CpuPlan {
            server: 7,
            server_siblings: cpus("6-7"),
            generators: cpus("0-5")
        }
    );
    let run = parse(&args("--smoke-only --server-cpu 2")).unwrap();
    assert_eq!(
        plan_cpus(&run, &cpus("0-7"), pairs).unwrap().generators,
        cpus("0-1,4-7")
    );
}

#[test]
fn a_named_generator_set_may_hold_a_sibling_but_never_the_server_cpu() {
    let run = parse(&args("--smoke-only --generator-cpus 0-6")).unwrap();
    assert_eq!(plan_cpus(&run, &cpus("0-7"), pairs).unwrap().generators, cpus("0-6"));
    let err = plan_cpus(
        &parse(&args("--smoke-only --generator-cpus 5-7")).unwrap(),
        &cpus("0-7"),
        pairs,
    )
    .unwrap_err();
    assert!(err.contains("includes the server CPU 7"), "{err}");
    let err = plan_cpus(
        &parse(&args("--smoke-only --generator-cpus 0-9")).unwrap(),
        &cpus("0-7"),
        pairs,
    )
    .unwrap_err();
    assert!(err.contains("not inside"), "{err}");
    let err = plan_cpus(
        &parse(&args("--smoke-only --server-cpu 8")).unwrap(),
        &cpus("0-7"),
        pairs,
    )
    .unwrap_err();
    assert!(err.contains("--server-cpu 8"), "{err}");
    // One core with two threads leaves no CPU for the generators.
    let err = plan_cpus(&parse(&args("--smoke-only")).unwrap(), &cpus("0-1"), pairs).unwrap_err();
    assert!(err.contains("--generator-cpus"), "{err}");
}

#[test]
fn the_http_port_defaults_to_18080_and_refuses_junk() {
    assert_eq!(http_port(None), Ok(18080));
    assert_eq!(http_port(Some(" ")), Ok(18080));
    assert_eq!(http_port(Some("28080")), Ok(28080));
    for bad in ["0", "70000", "port"] {
        assert!(http_port(Some(bad)).unwrap_err().contains(HTTP_PORT_VAR), "{bad}");
    }
}

/// A loopback port nothing holds once this returns.
fn free_tcp_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

#[test]
fn the_port_guard_refuses_a_bound_http_port() {
    let held = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = held.local_addr().unwrap().port();
    let quic = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let err = port_guard(port, quic).unwrap_err();
    assert!(err.contains(&format!("127.0.0.1:{port} (TCP)")), "{err}");
}

#[test]
fn the_port_guard_refuses_a_bound_quic_port() {
    let held = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let quic = held.local_addr().unwrap().port();
    let err = port_guard(free_tcp_port(), quic).unwrap_err();
    assert!(err.contains(&format!("127.0.0.1:{quic} (UDP)")), "{err}");
}

#[test]
fn the_port_guard_passes_free_ports() {
    let quic = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    port_guard(free_tcp_port(), quic).unwrap();
}

#[test]
fn a_missing_server_binary_names_the_build_command() {
    let root = std::env::temp_dir().join(format!("loadgen-no-server-{}", std::process::id()));
    let err = server_binary(&root, None).unwrap_err();
    assert!(
        err.contains("cargo build --release -p server") && err.contains("--server-bin"),
        "{err}"
    );
    let exe = std::env::current_exe().unwrap();
    assert_eq!(
        server_binary(&root, Some(&exe)).unwrap(),
        exe,
        "an absolute --server-bin is taken as is"
    );
}

const PASSWORD: &str = "pw-never-recorded";

fn pg_settings() -> PgSettings {
    serde_json::from_value(json!({
        "max_connections": 300, "superuser_reserved_connections": 3, "reserved_connections": 0, "other_sessions": 4,
        "shared_preload_libraries": "pg_stat_statements", "pg_stat_statements_track": "all", "track_io_timing": "on",
        "server_version": "18.1", "pg_read_all_stats": true, "superuser": false,
    }))
    .unwrap()
}

#[test]
fn config_json_records_the_stack_binaries_head_workers_postgres_and_a_redacted_env() {
    let run = parse(&args("--users 10 --duration-secs 10 --server-cpu 7")).unwrap();
    let plan = plan_cpus(&run, &cpus("0-7"), pairs).unwrap();
    let exe = std::env::current_exe().unwrap();
    let ca = std::env::temp_dir().join("loadgen-ca");
    let url = format!("postgres://gamebackend:{PASSWORD}@localhost:5432/loadgen_native");
    let env = native::server_env(&ServerEnvInputs {
        database_url: &url,
        http_port: 18080,
        ca_cert: &ca.join("edge-ca.crt"),
        ca_key: &ca.join("edge-ca.key"),
    })
    .unwrap();
    let pg = pg_settings();
    let config = config_json(&RunConfig {
        args: &run,
        cpus: &plan,
        server_bin: &exe,
        loadgen_bin: &exe,
        head: "0123abcd",
        server_workers: 1,
        generator_workers: 6,
        pg: &pg,
        http_port: 18080,
        server_env: &env,
        udp_buffers: json!("n/a"),
    });

    assert_eq!(
        config["stack"],
        json!({"os": std::env::consts::OS, "server_cpu": 7, "server_siblings": "6-7", "generator_cpus": "0-5"})
    );
    for binary in ["server", "loadgen"] {
        assert_eq!(config["binaries"][binary]["path"], exe.display().to_string());
        assert!(
            config["binaries"][binary]["mtime_unix"].as_u64().unwrap() > 0,
            "{binary}"
        );
    }
    assert_eq!(config["head"], "0123abcd");
    assert_eq!(config["worker_threads"], json!({"server": 1, "generator": 6}));
    assert_eq!(config["postgres"]["server_version"], "18.1");
    assert_eq!(config["postgres"]["track_io_timing"], "on");
    assert_eq!(config["database"], "loadgen_native");
    assert_eq!(config["args"]["server_cpu"], 7);
    assert_eq!(config["udp_buffers"], "n/a");
    let recorded = config["server_environment"].as_object().unwrap();
    assert_eq!(recorded.len(), env.len(), "every server variable is recorded");
    assert_eq!(recorded["DATABASE_URL"], "<redacted>");
    assert_eq!(recorded["PORT"], "127.0.0.1:18080");
    assert!(
        !config.to_string().contains(PASSWORD),
        "the password never reaches config.json"
    );
}

#[test]
fn the_report_header_reads_the_keys_config_json_writes() {
    let run = parse(&args("--users 10 --duration-secs 10 --server-cpu 7")).unwrap();
    let plan = plan_cpus(&run, &cpus("0-7"), pairs).unwrap();
    let exe = std::env::current_exe().unwrap();
    let pg = pg_settings();
    let config = config_json(&RunConfig {
        args: &run,
        cpus: &plan,
        server_bin: &exe,
        loadgen_bin: &exe,
        head: "0123abcd",
        server_workers: 1,
        generator_workers: 6,
        pg: &pg,
        http_port: 18081,
        server_env: &[],
        udp_buffers: json!({"rmem_max": 212_992, "wmem_max": 425_984}),
    });

    let line = report::stack_line(&config);
    let expected = format!(
        "Server: pinned to CPU 7 (its core's CPUs: 6-7); generators on CPUs 0-5; OS {}. Postgres and other host processes \
are not kept off CPU 7. Ports: http 18081, quic {}. UDP buffer caps: rmem_max 212992, wmem_max 425984.",
        std::env::consts::OS,
        native::NATIVE_QUIC_ADDR,
    );
    assert_eq!(line, expected);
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
fn smoke_only_takes_the_baseline_before_the_smoke() {
    assert_eq!(setup_order(false), [Setup::Smoke, Setup::Baseline]);
    assert_eq!(setup_order(true), [Setup::Baseline, Setup::Smoke]);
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
    assert!(
        !PG_SNAPSHOT_SQL.contains("LIMIT"),
        "every statement of the database is collected"
    );
    for needle in [
        "track_io_timing",
        "toplevel",
        "userid",
        "shared_blk_read_time",
        "pg_stat_user_tables",
        "pg_stat_user_indexes",
        "seq_tup_read",
        "n_dead_tup",
        "idx_tup_read",
    ] {
        assert!(PG_SNAPSHOT_SQL.contains(needle), "{needle}");
    }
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
fn a_smoke_failure_names_the_servers_exit_when_the_server_is_gone() {
    let kept = Path::new("run/loadgen/1-smoke-failed");
    let alone = smoke_failed("exit code: 3", None::<&str>, kept);
    assert!(
        alone.contains("the smoke generator exited with exit code: 3; its files are in"),
        "{alone}"
    );
    assert!(!alone.contains("server"), "{alone}");
    let with_server = smoke_failed("exit code: 3", Some("exit code: 101"), kept);
    assert!(
        with_server.contains("and the server exited (exit code: 101) during the smoke"),
        "{with_server}"
    );
    assert!(with_server.contains("server.log"), "{with_server}");
}
