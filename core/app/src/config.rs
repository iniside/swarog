//! Process configuration: the env knobs and defaults a boot reads (`Config`), the
//! rate-limit resolution that applies each surface's fallback and zero policy, and the
//! pool, pgpipe and address helpers derived from them.

use sqlx::postgres::PgPoolOptions;

use crate::TlsFronts;

pub(crate) const DEFAULT_DSN: &str =
    "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";
pub(crate) const DEFAULT_LISTEN_ADDR: &str = ":8080";
const DEFAULT_EDGE_ADDR: &str = ":9000";
const DEFAULT_CLIENT_EDGE_ADDR: &str = ":9100";
const DEFAULT_EDGE_DRAIN_GRACE_MS: u64 = 5000;
const DEFAULT_HTTP_DRAIN_GRACE_MS: u64 = 5000;
const DEFAULT_MODULE_STOP_GRACE_MS: u64 = 5000;
/// Whole-request inbound HTTP timeout (`HTTP_REQUEST_TIMEOUT_MS`, round 4 finding 3):
/// bounds request-received → response-started for every process. Default ON at 30s
/// (aligned with the proxy's `PROXY_READ_TIMEOUT`); explicit `0` disables the layer.
/// On elapse a gRPC request gets a trailers-only UNAVAILABLE, anything else a 408
/// ([`crate::request_timeout`]).
/// A process/topology knob read HERE in `core/app`, never by a module.
const DEFAULT_HTTP_REQUEST_TIMEOUT_MS: u64 = 30000;

/// Shared pgpipe clients per database process (`PGPIPE_CLIENTS`); `tools/processctl` and
/// `tools/loadgen` mirror it in their Postgres session budgets.
pub const DEFAULT_PIPE_CLIENTS: usize = 4;
/// pgpipe transaction connections per database process (`PGPIPE_TX_CONNECTIONS`), mirrored
/// like [`DEFAULT_PIPE_CLIENTS`].
pub const DEFAULT_PIPE_TX_CONNECTIONS: usize = 4;
const DEFAULT_PIPE_CONNECT_TIMEOUT_MS: u64 = 5000;
const DEFAULT_PIPE_TX_WAIT_TIMEOUT_MS: u64 = 30000;
const DEFAULT_PIPE_LOCK_TIMEOUT_MS: u64 = 250;
const DEFAULT_PIPE_STATEMENT_TIMEOUT_MS: u64 = 30000;

/// Default `PgPool` max_connections when `DATABASE_POOL_MAX_CONNECTIONS` is unset —
/// sqlx's own default, so an unconfigured process behaves exactly as before this knob
/// existed. The split fleet lowers it per-process (13 DB-backed processes must share
/// one local Postgres) via `tools/processctl`, which also holds the fleet-wide
/// session-budget invariant. A process/topology knob read HERE in `core/app`.
pub(crate) const DEFAULT_DB_POOL_MAX: u32 = 10;
/// The migrate floor: the two-phase migrate holds ONE connection as the schema-lock
/// holder while each module's `migrate` checks out its OWN connection from the same
/// pool; a `max_connections` of 1 self-deadlocks (the module can never acquire the
/// second). Anything below this fails startup loudly rather than hanging.
pub(crate) const MIN_DB_POOL_MAX: u32 = 2;

/// Whether an explicit zero rate disables a limiter or is invalid for an always-on
/// surface. Kept at the process configuration boundary so the limiter implementations
/// receive only finite, non-negative values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RateZeroPolicy {
    Allow,
    Reject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RateParseError {
    Malformed,
    NonFinite,
    Negative,
    ZeroRejected,
}

impl std::fmt::Display for RateParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self {
            RateParseError::Malformed => "not a number",
            RateParseError::NonFinite => "not finite",
            RateParseError::Negative => "negative",
            RateParseError::ZeroRejected => "zero is not allowed",
        };
        f.write_str(reason)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ResolvedRate {
    pub(crate) value: f64,
    pub(crate) invalid: Option<RateParseError>,
}

/// The process-level configuration [`crate::run`] needs. Deliberately tiny: everything
/// module-specific (event subscribers, peer edge addrs, admin URLs, …) is read by
/// the module that owns it, not here.
#[derive(Debug, Clone, PartialEq)]
pub struct Config {
    /// Postgres DSN (`DATABASE_URL`), or `None` for a persistence-free process (e.g.
    /// the pure-transport `gateway-svc`, which hosts no schema). [`Config::from_env`]
    /// always yields `Some`; [`Config::without_db`] is the explicit opt-out.
    pub database_url: Option<String>,
    /// HTTP listen address, e.g. `:8080` or `127.0.0.1:8080` (`PORT`).
    pub listen_addr: String,
    /// QUIC edge listen address, e.g. `:9000` (`EDGE_ADDR`) — only used when an edge
    /// server is passed to [`crate::run`].
    pub edge_addr: String,
    /// Client-facing QUIC listen address, e.g. `:9100` (`CLIENT_EDGE_ADDR`) — only
    /// used when a client-plane server is passed to [`crate::run`].
    pub client_edge_addr: String,
    /// The DEFAULT per-IP rate limit `(rps, burst)` applied when `RATE_LIMIT_RPS` is
    /// unset. `None` (the [`Config::from_env`] default) means **opt-in/off** — a
    /// module-hosting `*-svc` runs behind the gateway, so limiting there would
    /// double-count and collapse every client into the gateway's single bucket; it stays
    /// off unless `RATE_LIMIT_RPS` is explicitly set. The public fronts (`cmd/gateway-svc`
    /// and the monolith `cmd/server`) set `Some((20.0, 40))` via
    /// [`Config::with_rate_limit_default`] so it is ALWAYS on. Either way `RATE_LIMIT_RPS`
    /// and `RATE_LIMIT_BURST` env override the effective values.
    pub rate_limit_default: Option<(f64, u32)>,
    /// How long teardown waits for in-flight QUIC work (both planes) to drain before
    /// aborting it (`EDGE_DRAIN_GRACE_MS`, default 5000ms). A process/topology knob
    /// read HERE, never by a module.
    pub edge_drain_grace: std::time::Duration,
    /// How long, once the shutdown signal fires, the HTTP graceful drain gets to
    /// finish before `run` abandons in-flight connections and proceeds to ordered
    /// teardown (`HTTP_DRAIN_GRACE_MS`, default 5000ms). A process/topology knob read
    /// HERE, never by a module.
    pub http_drain_grace: std::time::Duration,
    /// Deadline for any SINGLE module's `stop` during ordered teardown (and the
    /// start-unwind path) before it is abandoned and teardown continues to the next
    /// module (`MODULE_STOP_GRACE_MS`, default 5000ms). A process/topology knob read
    /// HERE, never by a module — applied via [`crate::App::with_stop_grace`].
    pub module_stop_grace: std::time::Duration,
    /// Whole-request inbound HTTP timeout applied to the served router (round 4,
    /// finding 3). `Some(d)` wraps the surface in the [`crate::request_timeout`] middleware,
    /// which answers once `d` elapses before the response starts: **408**, or a
    /// trailers-only gRPC UNAVAILABLE for a gRPC request; `None` disables the layer. Default `Some(30s)` for every process (`HTTP_REQUEST_TIMEOUT_MS`,
    /// `0` → `None`), overridable by [`Config::with_request_timeout_default`]. A
    /// process/topology knob read HERE, never by a module.
    pub http_request_timeout: Option<std::time::Duration>,
    /// Certificates of the public fronts. `https: None` (the [`Config::from_env`]
    /// default) serves plain HTTP; `Some` switches the serve path to axum-server over
    /// rustls ([`crate::TlsFront::Files`]) or rustls-acme ([`crate::TlsFront::Acme`]). The client
    /// QUIC front's certificate is resolved from the same value in [`crate::run`]. Set ONLY
    /// via [`Config::with_tls`] by a public front main that parsed its env with
    /// [`TlsFronts::from_values`] — never read from env here.
    pub tls: TlsFronts,
    /// Global cap on concurrent client-QUIC connections (`CLIENT_MAX_CONNS`, default
    /// [`edge::DEFAULT_CLIENT_MAX_CONNS`]) — threaded to the client edge before it listens.
    /// `0` disables the cap (opt-out). Only used when a client-plane server is passed to
    /// [`crate::run`]. A process/topology knob read HERE, never by a module.
    pub client_max_conns: usize,
    /// Per-source-IP cap on concurrent client-QUIC connections (`CLIENT_MAX_CONNS_PER_IP`,
    /// default [`edge::DEFAULT_CLIENT_MAX_CONNS_PER_IP`]). `0` disables it. Only used when a
    /// client-plane server is passed to [`crate::run`]. A process/topology knob read HERE, never by a
    /// module.
    pub client_max_conns_per_ip: usize,
    pub client_rate_limit_rps: f64,
    pub client_rate_limit_burst: u32,
    pub client_conn_rate_limit_rps: f64,
    pub client_conn_rate_limit_burst: u32,
    /// `PgPool` max_connections for this process (`DATABASE_POOL_MAX_CONNECTIONS`,
    /// default [`DEFAULT_DB_POOL_MAX`]). Unset/blank/unparseable → the default (knob
    /// convention: garbage never fails, it falls back). A validly-parsed value BELOW
    /// [`MIN_DB_POOL_MAX`] is kept verbatim here and rejected loudly in [`crate::run`] (the
    /// migrate self-deadlock) — the distinction between "garbage" and "an explicit 0/1"
    /// is preserved so the fail-closed check only bites a real misconfiguration. Ignored
    /// by a DB-less process (no pool is opened). A process/topology knob read HERE.
    pub db_pool_max: u32,
    /// The pgpipe handle of a DB-backed process (`PGPIPE_*` env, see [`resolve_pipe`]).
    /// Out-of-range values are kept and rejected by `pgpipe::Pipe::new` in [`crate::run`].
    pub pipe: pgpipe::Config,
}

impl Config {
    /// Reads the standard process env (`DATABASE_URL`, `PORT`, `EDGE_ADDR`,
    /// `CLIENT_EDGE_ADDR`) into a [`Config`], applying the same defaults the Go
    /// monolith used. `PORT` accepts `8080`, `:8080` (all IPv4 interfaces) or `IP:port`
    /// (e.g. `127.0.0.1:8080`, `[::1]:8080`); a hostname works only for plain HTTP,
    /// since the TLS bind parses a `SocketAddr`. The DSN
    /// is always `Some` here — a process that wants no DB calls [`Config::without_db`].
    pub fn from_env() -> Config {
        let mut cfg = Config::from_values(
            std::env::var("DATABASE_URL").ok(),
            std::env::var("PORT").ok(),
            std::env::var("EDGE_ADDR").ok(),
            std::env::var("CLIENT_EDGE_ADDR").ok(),
            std::env::var("EDGE_DRAIN_GRACE_MS").ok(),
            std::env::var("HTTP_DRAIN_GRACE_MS").ok(),
            std::env::var("MODULE_STOP_GRACE_MS").ok(),
            std::env::var("HTTP_REQUEST_TIMEOUT_MS").ok(),
            std::env::var("CLIENT_MAX_CONNS").ok(),
            std::env::var("CLIENT_MAX_CONNS_PER_IP").ok(),
        );
        // Set separately from the positional `from_values` (the same shape as the
        // client-rate knobs below) so this addition doesn't ripple through every
        // `from_values` test call site. Garbage falls back; an explicit sub-floor
        // value is kept for `run` to reject loudly (see [`resolve_pool_max`]).
        cfg.db_pool_max =
            resolve_pool_max(std::env::var("DATABASE_POOL_MAX_CONNECTIONS").ok().as_deref());
        cfg.pipe = resolve_pipe(|key| std::env::var(key).ok());
        // `Allow` policy makes `env_rate_pair` infallible by construction (it only ever
        // bails under `Reject`), so unwrapping here is safe and keeps `from_env`
        // infallible — zero signature ripple through every `cmd/*` main that calls it.
        (cfg.client_rate_limit_rps, cfg.client_rate_limit_burst) = env_rate_pair(
            "CLIENT_RATE_LIMIT_RPS",
            "CLIENT_RATE_LIMIT_BURST",
            edge::DEFAULT_CLIENT_RATE_LIMIT_RPS,
            edge::DEFAULT_CLIENT_RATE_LIMIT_BURST,
            RateZeroPolicy::Allow,
        )
        .expect("Allow-policy is infallible by construction");
        (cfg.client_conn_rate_limit_rps, cfg.client_conn_rate_limit_burst) = env_rate_pair(
            "CLIENT_CONN_RATE_LIMIT_RPS",
            "CLIENT_CONN_RATE_LIMIT_BURST",
            edge::DEFAULT_CLIENT_CONN_RATE_LIMIT_RPS,
            edge::DEFAULT_CLIENT_CONN_RATE_LIMIT_BURST,
            RateZeroPolicy::Allow,
        )
        .expect("Allow-policy is infallible by construction");
        cfg
    }

    /// Drops the DB requirement, leaving everything else intact — the pure-transport
    /// `gateway-svc` uses this so [`crate::run`] opens no pool and `/readyz` skips the DB ping.
    pub fn without_db(self) -> Config {
        Config {
            database_url: None,
            ..self
        }
    }

    /// Turns per-IP rate limiting ALWAYS on with the given `(rps, burst)` default — the
    /// public fronts (`cmd/gateway-svc`, the monolith `cmd/server`) use `20.0, 40`.
    /// Module-hosting `*-svc` processes leave this unset (opt-in via `RATE_LIMIT_RPS`); `RATE_LIMIT_RPS` /
    /// `RATE_LIMIT_BURST` env still override the effective values.
    pub fn with_rate_limit_default(self, rps: f64, burst: u32) -> Config {
        Config {
            rate_limit_default: Some((rps, burst)),
            ..self
        }
    }

    /// Overrides the whole-request inbound HTTP timeout default (round 4, finding 3).
    /// [`Config::from_env`] already defaults it ON at 30s for every process and lets
    /// `HTTP_REQUEST_TIMEOUT_MS` tune/disable it; this builder lets a composition root
    /// pick a different baseline (mirrors [`Config::with_rate_limit_default`]). Pass a
    /// zero `Duration` to disable the layer.
    pub fn with_request_timeout_default(self, timeout: std::time::Duration) -> Config {
        Config {
            http_request_timeout: (!timeout.is_zero()).then_some(timeout),
            ..self
        }
    }

    /// Sets the certificates of the public fronts — the default leaves the plain-HTTP
    /// path untouched and the client front on the dev CA. Called by every public front
    /// main with the result of [`TlsFronts::from_values`]; `core/app` itself never
    /// reads TLS env vars.
    pub fn with_tls(self, tls: TlsFronts) -> Config {
        Config { tls, ..self }
    }

    /// The pure core of [`Config::from_env`] — env values in, config out. Split out so
    /// the default/override logic is unit-testable without mutating process-global env.
    /// One positional param per env var (all `Option<String>`, same shape) — a mirror of
    /// `from_env`, not a public builder, so the long arg list is deliberate.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_values(
        dsn: Option<String>,
        port: Option<String>,
        edge: Option<String>,
        client_edge: Option<String>,
        drain_grace_ms: Option<String>,
        http_drain_grace_ms: Option<String>,
        module_stop_grace_ms: Option<String>,
        http_request_timeout_ms: Option<String>,
        client_max_conns: Option<String>,
        client_max_conns_per_ip: Option<String>,
    ) -> Config {
        let database_url = match dsn {
            Some(v) if !v.trim().is_empty() => v,
            _ => DEFAULT_DSN.to_string(),
        };
        let edge_addr = match edge {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => DEFAULT_EDGE_ADDR.to_string(),
        };
        let client_edge_addr = match client_edge {
            Some(v) if !v.trim().is_empty() => v.trim().to_string(),
            _ => DEFAULT_CLIENT_EDGE_ADDR.to_string(),
        };
        // Unset/blank/unparseable falls back to the default (the env_* helpers' shape).
        let edge_drain_grace_ms = drain_grace_ms
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_EDGE_DRAIN_GRACE_MS);
        let http_drain_grace_ms = http_drain_grace_ms
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_HTTP_DRAIN_GRACE_MS);
        let module_stop_grace_ms = module_stop_grace_ms
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_MODULE_STOP_GRACE_MS);
        // Same parse shape as the graces above (unset/blank/unparseable → default);
        // the ONE difference is the disable semantics: an explicit `0` yields `None`
        // (layer off), any positive value yields `Some(Duration)`. Default 30s.
        let http_request_timeout_ms = http_request_timeout_ms
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(DEFAULT_HTTP_REQUEST_TIMEOUT_MS);
        let http_request_timeout =
            (http_request_timeout_ms > 0).then(|| std::time::Duration::from_millis(http_request_timeout_ms));
        let client_max_conns = client_max_conns
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(edge::DEFAULT_CLIENT_MAX_CONNS);
        let client_max_conns_per_ip = client_max_conns_per_ip
            .as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(edge::DEFAULT_CLIENT_MAX_CONNS_PER_IP);
        Config {
            database_url: Some(database_url),
            listen_addr: normalize_addr(port.as_deref().unwrap_or_default()),
            edge_addr,
            client_edge_addr,
            rate_limit_default: None,
            edge_drain_grace: std::time::Duration::from_millis(edge_drain_grace_ms),
            http_drain_grace: std::time::Duration::from_millis(http_drain_grace_ms),
            module_stop_grace: std::time::Duration::from_millis(module_stop_grace_ms),
            http_request_timeout,
            tls: TlsFronts::default(),
            client_max_conns,
            client_max_conns_per_ip,
            client_rate_limit_rps: edge::DEFAULT_CLIENT_RATE_LIMIT_RPS,
            client_rate_limit_burst: edge::DEFAULT_CLIENT_RATE_LIMIT_BURST,
            client_conn_rate_limit_rps: edge::DEFAULT_CLIENT_CONN_RATE_LIMIT_RPS,
            client_conn_rate_limit_burst: edge::DEFAULT_CLIENT_CONN_RATE_LIMIT_BURST,
            // `from_values` is the env-independent core; the DB pool cap has no
            // positional slot here (set in `from_env`), so it defaults. A caller
            // wanting a specific cap sets the field or uses `from_env`.
            db_pool_max: DEFAULT_DB_POOL_MAX,
            pipe: resolve_pipe(|_| None),
        }
    }
}

/// Reads the `PGPIPE_*` knobs: unset, blank or unparseable falls back to the default.
pub(crate) fn resolve_pipe(var: impl Fn(&str) -> Option<String>) -> pgpipe::Config {
    fn knob<T: std::str::FromStr>(raw: Option<String>, default: T) -> T {
        raw.as_deref()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    }
    let millis = |key: &str, default: u64| {
        std::time::Duration::from_millis(knob(var(key), default))
    };
    pgpipe::Config {
        clients: knob(var("PGPIPE_CLIENTS"), DEFAULT_PIPE_CLIENTS),
        tx_connections: knob(var("PGPIPE_TX_CONNECTIONS"), DEFAULT_PIPE_TX_CONNECTIONS),
        connect_timeout: millis("PGPIPE_CONNECT_TIMEOUT_MS", DEFAULT_PIPE_CONNECT_TIMEOUT_MS),
        tx_wait_timeout: millis("PGPIPE_TX_WAIT_TIMEOUT_MS", DEFAULT_PIPE_TX_WAIT_TIMEOUT_MS),
        lock_timeout: millis("PGPIPE_LOCK_TIMEOUT_MS", DEFAULT_PIPE_LOCK_TIMEOUT_MS),
        statement_timeout: millis("PGPIPE_STATEMENT_TIMEOUT_MS", DEFAULT_PIPE_STATEMENT_TIMEOUT_MS),
    }
}

/// Resolves `DATABASE_POOL_MAX_CONNECTIONS` into a pool max. Unset/blank → the default;
/// an unparseable value ALSO falls back to the default (the repo's knob convention:
/// garbage is tolerated, never fatal). A validly-parsed integer is kept VERBATIM — even
/// when it is below [`MIN_DB_POOL_MAX`] — so [`crate::run`] can reject an explicit `0`/`1` loudly
/// while a typo (`"ten"`) still boots on the default. This is the ONLY place the raw env
/// string is interpreted.
pub(crate) fn resolve_pool_max(raw: Option<&str>) -> u32 {
    raw.map(str::trim)
        .filter(|v| !v.is_empty())
        .map(|v| v.parse::<u32>().unwrap_or(DEFAULT_DB_POOL_MAX))
        .unwrap_or(DEFAULT_DB_POOL_MAX)
}

pub(crate) fn pool_options(cfg: &Config) -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(cfg.db_pool_max)
        .test_before_acquire(false)
}

/// Fails loudly when a DB-backed process is configured below the migrate floor. Named
/// separately from parsing so both `run` and the unit tests exercise the SAME decision
/// authority (the two-phase migrate holds the lock connection while modules migrate on
/// their own pool connections — a pool of 1 self-deadlocks).
pub(crate) fn validate_pool_max(db_pool_max: u32) -> anyhow::Result<()> {
    if db_pool_max < MIN_DB_POOL_MAX {
        anyhow::bail!(
            "DATABASE_POOL_MAX_CONNECTIONS={db_pool_max} is below the migrate floor of \
             {MIN_DB_POOL_MAX}: the two-phase migrate holds one connection as the schema-lock \
             holder while each module's migrate checks out its own connection from the same \
             pool, so a pool this small self-deadlocks"
        );
    }
    Ok(())
}

/// Parses one optional rate without applying a surface-specific fallback. Unset and
/// blank values are absent; malformed, non-finite, negative, and policy-rejected zero
/// values are invalid.
pub(crate) fn parse_rate(
    value: Option<&str>,
    zero_policy: RateZeroPolicy,
) -> Result<Option<f64>, RateParseError> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let rate = value
        .parse::<f64>()
        .map_err(|_| RateParseError::Malformed)?;
    if !rate.is_finite() {
        return Err(RateParseError::NonFinite);
    }
    if rate < 0.0 {
        return Err(RateParseError::Negative);
    }
    if rate == 0.0 && zero_policy == RateZeroPolicy::Reject {
        return Err(RateParseError::ZeroRejected);
    }
    Ok(Some(rate))
}

/// Resolves one parsed rate against the owning surface's fallback while preserving the
/// invalid reason for a value-less warning at the env boundary.
pub(crate) fn resolve_rate(value: Option<&str>, default: f64, zero_policy: RateZeroPolicy) -> ResolvedRate {
    match parse_rate(value, zero_policy) {
        Ok(Some(value)) => ResolvedRate {
            value,
            invalid: None,
        },
        Ok(None) => ResolvedRate {
            value: default,
            invalid: None,
        },
        Err(error) => ResolvedRate {
            value: default,
            invalid: Some(error),
        },
    }
}

/// Reads and resolves one rate env knob. Warnings deliberately include the variable,
/// fallback, and reason but never the operator-provided raw value.
fn env_rate(name: &str, default: f64, zero_policy: RateZeroPolicy) -> f64 {
    let raw = std::env::var(name).ok();
    let resolved = resolve_rate(raw.as_deref(), default, zero_policy);
    if let Some(reason) = resolved.invalid {
        tracing::warn!(
            variable = name,
            fallback_rps = default,
            %reason,
            "invalid rate-limit configuration; using fallback"
        );
    }
    resolved.value
}

/// The single decision authority for a `(rps, burst)` rate-limit pair — the one place
/// that resolves BOTH knobs together, closing the gap where `rps` alone carried
/// [`RateZeroPolicy`] while `burst` was parsed independently and could silently mount
/// a capacity-0 bucket under `Reject` (a lone `RATE_LIMIT_BURST=0` beside a real `rps`
/// blocked 100% of traffic on the always-on gateway front door, while the same
/// `burst==0` on the client plane means "disabled" — two opposite semantics for the
/// same value). `rps` keeps today's per-value policy unchanged: a LONE
/// `rps_var=0` under `Reject` still warns and falls back to `default_rps` (existing
/// [`env_rate`]/[`RateZeroPolicy::Reject`] behavior, pinned by
/// `env_rate_pair_reject_lone_rps_zero_warns_and_defaults_unchanged`). The hard failure this function
/// adds is narrower and pair-specific: under `Reject`, an EFFECTIVE (post-fallback)
/// `rps > 0.0` combined with an explicit `burst == 0` is rejected outright, because
/// that combination — not a lone zero — is what silently mounts the capacity-0
/// bucket. Under `Allow` (the client plane), `burst == 0` always passes through
/// unchanged: it is that plane's own "disable this layer" signal and must not be
/// touched here.
pub(crate) fn env_rate_pair(
    rps_var: &str,
    burst_var: &str,
    default_rps: f64,
    default_burst: u32,
    policy: RateZeroPolicy,
) -> anyhow::Result<(f64, u32)> {
    let rps = env_rate(rps_var, default_rps, policy);
    let burst = env_u32(burst_var).unwrap_or(default_burst);
    if policy == RateZeroPolicy::Reject && rps > 0.0 && burst == 0 {
        anyhow::bail!(
            "{rps_var}/{burst_var}: a positive rate paired with a zero burst mounts a \
             capacity-0 token bucket that blocks all traffic; this always-on front's \
             limiter cannot be disabled via env ({rps_var}=0 only warns and falls back \
             to the surface default), so set {burst_var} to a positive burst"
        );
    }
    Ok((rps, burst))
}

/// Normalizes `PORT` into a listen spec: a value containing `:` (`IP:port`,
/// `[::1]:port`, `:port`) is returned trimmed and unchanged, a bare port `8080`
/// becomes `:8080`, blank → [`DEFAULT_LISTEN_ADDR`].
pub(crate) fn normalize_addr(port: &str) -> String {
    let port = port.trim();
    if port.is_empty() {
        return DEFAULT_LISTEN_ADDR.to_string();
    }
    if port.contains(':') {
        return port.to_string();
    }
    format!(":{port}")
}

/// Turns a Go-style `:PORT` bind spec into one Rust's socket APIs accept
/// (`0.0.0.0:PORT`); a fully-qualified `host:port` passes through unchanged.
pub(crate) fn to_bind_addr(addr: &str) -> String {
    let addr = addr.trim();
    match addr.strip_prefix(':') {
        Some(port) => format!("0.0.0.0:{port}"),
        None => addr.to_string(),
    }
}

/// Normalizes an `ACME_CONTACT` entry into the `mailto:` URI ACME expects, tolerating
/// an operator who already included the `mailto:` prefix (the documented contract is
/// a bare email — see `docs/reference/hetzner-deploy-checklist.md`) so we never emit
/// a double-prefixed `mailto:mailto:...`.
pub(crate) fn normalize_mailto(c: &str) -> String {
    let email = c.strip_prefix("mailto:").unwrap_or(c);
    format!("mailto:{email}")
}

/// Reads `key` as a `u32`, or `None` when unset/blank/unparseable (Go's `envInt`).
fn env_u32(key: &str) -> Option<u32> {
    let v = std::env::var(key).ok()?;
    let v = v.trim();
    if v.is_empty() {
        return None;
    }
    v.parse().ok()
}
