use super::super::*;
use super::support::*;

#[test]
fn client_request_limit_defaults_and_burst_semantics() {
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(cfg.client_rate_limit_rps, 20.0);
    assert_eq!(cfg.client_rate_limit_burst, 40);
    assert_eq!(cfg.client_conn_rate_limit_rps, 10.0);
    assert_eq!(cfg.client_conn_rate_limit_burst, 20);
}

#[test]
fn rate_parser_table() {
    let cases = [
        ("unset", None, RateZeroPolicy::Allow, Ok(None)),
        ("blank", Some("  "), RateZeroPolicy::Reject, Ok(None)),
        (
            "positive",
            Some(" 7.5 "),
            RateZeroPolicy::Allow,
            Ok(Some(7.5)),
        ),
        (
            "zero allowed",
            Some("0"),
            RateZeroPolicy::Allow,
            Ok(Some(0.0)),
        ),
        (
            "zero rejected",
            Some("0"),
            RateZeroPolicy::Reject,
            Err(RateParseError::ZeroRejected),
        ),
        (
            "negative",
            Some("-0.25"),
            RateZeroPolicy::Allow,
            Err(RateParseError::Negative),
        ),
        (
            "nan",
            Some("NaN"),
            RateZeroPolicy::Allow,
            Err(RateParseError::NonFinite),
        ),
        (
            "infinity",
            Some("inf"),
            RateZeroPolicy::Allow,
            Err(RateParseError::NonFinite),
        ),
        (
            "negative infinity",
            Some("-inf"),
            RateZeroPolicy::Allow,
            Err(RateParseError::NonFinite),
        ),
        (
            "malformed",
            Some("fast"),
            RateZeroPolicy::Allow,
            Err(RateParseError::Malformed),
        ),
    ];

    for (name, value, zero_policy, expected) in cases {
        assert_eq!(parse_rate(value, zero_policy), expected, "{name}");
    }
}

#[test]
fn rate_resolver_applies_surface_fallbacks_and_zero_policy() {
    let cases = [
        (
            "gateway rejects zero",
            Some("0"),
            20.0,
            RateZeroPolicy::Reject,
            ResolvedRate {
                value: 20.0,
                invalid: Some(RateParseError::ZeroRejected),
            },
        ),
        (
            "gateway invalid falls back on",
            Some("bad"),
            20.0,
            RateZeroPolicy::Reject,
            ResolvedRate {
                value: 20.0,
                invalid: Some(RateParseError::Malformed),
            },
        ),
        (
            "module zero stays off",
            Some("0"),
            0.0,
            RateZeroPolicy::Allow,
            ResolvedRate {
                value: 0.0,
                invalid: None,
            },
        ),
        (
            "module invalid falls back off",
            Some("-1"),
            0.0,
            RateZeroPolicy::Allow,
            ResolvedRate {
                value: 0.0,
                invalid: Some(RateParseError::Negative),
            },
        ),
        (
            "client per-ip allows zero",
            Some("0"),
            20.0,
            RateZeroPolicy::Allow,
            ResolvedRate {
                value: 0.0,
                invalid: None,
            },
        ),
        (
            "client per-ip invalid uses default",
            Some("NaN"),
            20.0,
            RateZeroPolicy::Allow,
            ResolvedRate {
                value: 20.0,
                invalid: Some(RateParseError::NonFinite),
            },
        ),
        (
            "client per-connection invalid uses default",
            Some("many"),
            10.0,
            RateZeroPolicy::Allow,
            ResolvedRate {
                value: 10.0,
                invalid: Some(RateParseError::Malformed),
            },
        ),
    ];

    for (name, value, default, zero_policy, expected) in cases {
        assert_eq!(
            resolve_rate(value, default, zero_policy),
            expected,
            "{name}"
        );
    }
}

#[test]
fn normalize_mailto_avoids_double_prefix() {
    assert_eq!(normalize_mailto("you@example.com"), "mailto:you@example.com");
    assert_eq!(
        normalize_mailto("mailto:you@example.com"),
        "mailto:you@example.com"
    );
}

#[test]
fn validate_requires_passes_when_provider_present() {
    let mods = vec![
        Fake::boxed("characters", &[]),
        Fake::boxed("inventory", &["characters"]),
    ];
    validate_requires(&mods).unwrap();
}

#[test]
fn validate_requires_fails_when_provider_absent() {
    let mods = vec![Fake::boxed("inventory", &["characters"])];
    let err = validate_requires(&mods).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("\"inventory\""), "{msg}");
    assert!(msg.contains("\"characters\""), "{msg}");
    assert!(msg.contains("no provider is present"), "{msg}");
}

#[test]
fn validate_requires_satisfied_by_remote_stub() {
    // The provider is a name-only stand-in (as `remote::Stub` will be) reporting
    // the provider's name — the name-based check can't tell it from a real module.
    let mods = vec![
        Fake::boxed("characters", &[]), // stub for a peer's `characters`
        Fake::boxed("inventory", &["characters"]),
    ];
    validate_requires(&mods).unwrap();
}

#[test]
fn config_defaults_when_env_absent() {
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(cfg.database_url.as_deref(), Some(DEFAULT_DSN));
    assert_eq!(cfg.listen_addr, ":8080");
    assert_eq!(cfg.edge_addr, ":9000");
    assert_eq!(cfg.client_edge_addr, ":9100");
    assert_eq!(cfg.client_max_conns, edge::DEFAULT_CLIENT_MAX_CONNS);
    assert_eq!(cfg.client_max_conns, 100_000);
    assert_eq!(cfg.client_max_conns_per_ip, edge::DEFAULT_CLIENT_MAX_CONNS_PER_IP);
}

#[test]
fn config_client_conn_caps_override_and_fall_back() {
    // Explicit values parse; blank/unparseable falls back to the defaults (the grace-knob
    // shape), and `0` is an accepted explicit opt-out (unlimited).
    let cfg = Config::from_values(
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some("4096".into()),
        Some("8".into()),
    );
    assert_eq!(cfg.client_max_conns, 4096);
    assert_eq!(cfg.client_max_conns_per_ip, 8);

    let cfg = Config::from_values(
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some("  ".into()),
        Some("not-a-number".into()),
    );
    assert_eq!(cfg.client_max_conns, edge::DEFAULT_CLIENT_MAX_CONNS);
    assert_eq!(cfg.client_max_conns_per_ip, edge::DEFAULT_CLIENT_MAX_CONNS_PER_IP);

    let cfg = Config::from_values(
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
        Some("0".into()),
        Some("0".into()),
    );
    assert_eq!(cfg.client_max_conns, 0);
    assert_eq!(cfg.client_max_conns_per_ip, 0);
}

#[test]
fn config_defaults_when_env_blank() {
    let cfg = Config::from_values(
        Some("  ".into()),
        Some("".into()),
        Some("   ".into()),
        Some(" ".into()),
        Some("  ".into()),
        Some("  ".into()),
        Some("  ".into()),
        None,
        Some("  ".into()),
        Some("  ".into()),
    );
    assert_eq!(cfg.database_url.as_deref(), Some(DEFAULT_DSN));
    assert_eq!(cfg.listen_addr, ":8080");
    assert_eq!(cfg.edge_addr, ":9000");
    assert_eq!(cfg.client_edge_addr, ":9100");
    assert_eq!(cfg.edge_drain_grace, std::time::Duration::from_millis(5000));
    assert_eq!(cfg.http_drain_grace, std::time::Duration::from_millis(5000));
    assert_eq!(
        cfg.module_stop_grace,
        std::time::Duration::from_millis(5000)
    );
}

#[test]
fn config_overrides_from_env() {
    let cfg = Config::from_values(
        Some("postgres://u:p@db:5432/x".into()),
        Some("9090".into()),
        Some(":9001".into()),
        Some(":9101".into()),
        Some("250".into()),
        Some("750".into()),
        Some("1200".into()),
        None,
        None,
        None,
    );
    assert_eq!(cfg.database_url.as_deref(), Some("postgres://u:p@db:5432/x"));
    // Bare port gets the leading colon (Go's normalizeAddr).
    assert_eq!(cfg.listen_addr, ":9090");
    assert_eq!(cfg.edge_addr, ":9001");
    assert_eq!(cfg.client_edge_addr, ":9101");
    assert_eq!(cfg.edge_drain_grace, std::time::Duration::from_millis(250));
    assert_eq!(cfg.http_drain_grace, std::time::Duration::from_millis(750));
    assert_eq!(
        cfg.module_stop_grace,
        std::time::Duration::from_millis(1200)
    );
}

#[test]
fn config_drain_grace_defaults_when_unset_or_unparseable() {
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(cfg.edge_drain_grace, std::time::Duration::from_millis(5000));
    assert_eq!(cfg.http_drain_grace, std::time::Duration::from_millis(5000));
    let cfg = Config::from_values(
        None,
        None,
        None,
        None,
        Some("not-a-number".into()),
        Some("not-a-number".into()),
        Some("not-a-number".into()),
        None,
        None,
        None,
    );
    assert_eq!(cfg.edge_drain_grace, std::time::Duration::from_millis(5000));
    assert_eq!(cfg.http_drain_grace, std::time::Duration::from_millis(5000));
    assert_eq!(
        cfg.module_stop_grace,
        std::time::Duration::from_millis(5000)
    );
}

#[test]
fn config_http_request_timeout_default_override_and_zero_disables() {
    // Default ON at 30s when the env var is unset/blank/unparseable (grace-knob shape).
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(
        cfg.http_request_timeout,
        Some(std::time::Duration::from_millis(30000))
    );
    let cfg = Config::from_values(
        None, None, None, None, None, None, None,
        Some("not-a-number".into()),
        None, None,
    );
    assert_eq!(
        cfg.http_request_timeout,
        Some(std::time::Duration::from_millis(30000))
    );
    // Explicit positive value overrides.
    let cfg = Config::from_values(
        None, None, None, None, None, None, None,
        Some("1500".into()),
        None, None,
    );
    assert_eq!(
        cfg.http_request_timeout,
        Some(std::time::Duration::from_millis(1500))
    );
    // Explicit `0` disables the layer entirely.
    let cfg = Config::from_values(
        None, None, None, None, None, None, None,
        Some("0".into()),
        None, None,
    );
    assert_eq!(cfg.http_request_timeout, None);
    // The builder mirrors the env: a zero Duration also disables.
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .with_request_timeout_default(std::time::Duration::from_secs(5));
    assert_eq!(
        cfg.http_request_timeout,
        Some(std::time::Duration::from_secs(5))
    );
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None)
        .with_request_timeout_default(std::time::Duration::ZERO);
    assert_eq!(cfg.http_request_timeout, None);
}

#[test]
fn config_accepts_colon_port_form() {
    let cfg =
        Config::from_values(None, Some(":8081".into()), None, None, None, None, None, None, None, None);
    assert_eq!(cfg.listen_addr, ":8081");
}

#[test]
fn without_db_clears_dsn_and_keeps_the_rest() {
    let cfg = Config::from_values(
        Some("postgres://u:p@db:5432/x".into()),
        Some("9090".into()),
        Some(":9001".into()),
        Some(":9101".into()),
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .without_db();
    assert_eq!(cfg.database_url, None);
    // Everything else survives the opt-out.
    assert_eq!(cfg.listen_addr, ":9090");
    assert_eq!(cfg.edge_addr, ":9001");
    assert_eq!(cfg.client_edge_addr, ":9101");
}

#[test]
fn rate_limit_default_off_unless_set() {
    // Module hosts leave it unset (opt-in); the gateway builder turns it always-on.
    let cfg = Config::from_values(None, None, None, None, None, None, None, None, None, None);
    assert_eq!(cfg.rate_limit_default, None);
    let gw = cfg.without_db().with_rate_limit_default(20.0, 40);
    assert_eq!(gw.rate_limit_default, Some((20.0, 40)));
    // The other opt-outs survive alongside it.
    assert_eq!(gw.database_url, None);
}

#[test]
fn db_pool_max_resolves_default_on_unset_blank_and_garbage() {
    // Unset → sqlx default (no behavior change when the knob is absent).
    assert_eq!(resolve_pool_max(None), DEFAULT_DB_POOL_MAX);
    assert_eq!(resolve_pool_max(Some("   ")), DEFAULT_DB_POOL_MAX);
    // Garbage falls back to the default (the repo's knob convention: never fatal) —
    // NOT an error, so a typo still boots. A negative parses as garbage for u32.
    assert_eq!(resolve_pool_max(Some("ten")), DEFAULT_DB_POOL_MAX);
    assert_eq!(resolve_pool_max(Some("-5")), DEFAULT_DB_POOL_MAX);
    // A valid value is honored verbatim, including one below the floor (so `run` can
    // tell an explicit misconfiguration apart from a typo).
    assert_eq!(resolve_pool_max(Some(" 32 ")), 32);
    assert_eq!(resolve_pool_max(Some("0")), 0);
    assert_eq!(resolve_pool_max(Some("1")), 1);
}

#[test]
fn db_pool_max_below_floor_fails_startup() {
    // The migrate self-deadlock: an explicit 0 or 1 is rejected loudly; the floor and
    // anything above it passes. Garbage (which resolves to the default) also passes.
    assert!(validate_pool_max(0).is_err());
    assert!(validate_pool_max(1).is_err());
    assert!(validate_pool_max(MIN_DB_POOL_MAX).is_ok());
    assert!(validate_pool_max(DEFAULT_DB_POOL_MAX).is_ok());
    assert!(validate_pool_max(resolve_pool_max(Some("ten"))).is_ok());
}

#[test]
fn pipe_knobs_resolve_defaults_on_unset_blank_and_garbage() {
    let defaults = resolve_pipe(|_| None);
    assert_eq!(defaults.clients, DEFAULT_PIPE_CLIENTS);
    assert_eq!(defaults.tx_connections, DEFAULT_PIPE_TX_CONNECTIONS);
    assert_eq!(defaults.lock_timeout, std::time::Duration::from_millis(250));
    assert_eq!(defaults.statement_timeout, std::time::Duration::from_secs(30));
    assert_eq!(defaults.connect_timeout, std::time::Duration::from_secs(5));
    assert_eq!(defaults.tx_wait_timeout, std::time::Duration::from_secs(30));
    let garbage = resolve_pipe(|key| match key {
        "PGPIPE_CLIENTS" => Some("  ".to_string()),
        _ => Some("ten".to_string()),
    });
    assert_eq!(garbage.clients, defaults.clients);
    assert_eq!(garbage.statement_timeout, defaults.statement_timeout);
    let set = resolve_pipe(|key| match key {
        "PGPIPE_CLIENTS" => Some(" 6 ".to_string()),
        "PGPIPE_TX_CONNECTIONS" => Some("0".to_string()),
        "PGPIPE_STATEMENT_TIMEOUT_MS" => Some("1500".to_string()),
        _ => None,
    });
    assert_eq!(set.clients, 6);
    assert_eq!(set.tx_connections, 0);
    assert_eq!(set.statement_timeout, std::time::Duration::from_millis(1500));
}
