//! The bounds `/push` runs under: the [`PushLimits`] knob struct, the environment
//! names [`PushLimits::from_values`] reads them under, and the fixed caps the protocol
//! enforces (group and hub counts, verb budget, invoke-method and payload sizes).
//!
//! The module never reads the environment itself: a composition root (`cmd/server`,
//! `cmd/gateway-svc`) resolves the names under [`PushLimits::from_values`] and hands the
//! struct to the module.

use std::time::Duration;

use ipnet::IpNet;

/// Grace [`crate::push_ws::PushHub::shutdown`] gives every live connection to write its typed close
/// before the remaining tasks are aborted.
///
/// INVARIANT (`Gateway::stop`'s whole budget, re-derived — see [`crate::DESCRIBE_STOP_GRACE`]):
///
/// ```text
///   PUSH_STOP_GRACE       500ms
/// + DESCRIBE_STOP_GRACE  2000ms
/// + POOL_STOP_BUDGET     2000ms
/// = 4500ms  <  5000ms = MODULE_STOP_GRACE_MS (default)   → 500ms headroom
/// ```
///
/// 500ms is sized for the write it covers, not for a stalled peer: each task only has to
/// put one small close frame on an already-open socket, and a peer that cannot absorb it
/// is exactly what the abort after this grace is for.
pub(crate) const PUSH_STOP_GRACE: Duration = Duration::from_millis(500);

/// The aggregate bounds and deadlines of the `/push` surface. Constructed by a
/// composition root (`cmd/server`, `cmd/gateway-svc`) from env and handed to the module
/// via `Gateway::with_push_limits`; the module itself never reads env. The [`Default`]
/// values apply to any process whose root wired none.
///
/// The fields are public, and only [`PushLimits::from_values`] checks that
/// `liveness_timeout` exceeds `reverify_interval`; limits built as a struct literal must
/// uphold it themselves, or every idle healthy connection closes on a tick.
#[derive(Clone, Debug)]
pub struct PushLimits {
    /// Sockets this process serves at once, authenticated or still handshaking.
    pub max_connections: usize,
    /// Sockets one resolved client IP may hold (see [`PushLimits::trusted_proxies`]).
    pub max_per_ip: usize,
    /// Sockets one player may hold across devices. The longest-bound one is closed when a
    /// new one would exceed this, so a player's newest device always connects.
    pub max_per_player: usize,
    /// Event frames one connection may have pending, TOTAL across its hub lanes, before
    /// the queue evicts the oldest frame of its longest lane. Replies (ack, results) are
    /// not counted and never evicted.
    pub queue_depth: usize,
    /// Inbound message and frame cap applied to the upgrade; over it a bound connection
    /// closes `frame_too_large` (during the handshake the socket is dropped untyped). It
    /// bounds the ESCAPED frame, so a JSON string field carrying quotes or backslashes
    /// needs up to 6x its unescaped size. axum's own defaults are 64 MiB/16 MiB.
    pub max_frame_bytes: usize,
    /// How long a socket may stay unauthenticated after the upgrade.
    pub handshake_grace: Duration,
    /// Bound on one outbound write, so a peer that stops reading cannot pin the task.
    pub write_deadline: Duration,
    /// How often a live connection's bind-time bearer is re-verified (and a ping is
    /// written).
    pub reverify_interval: Duration,
    /// How long a connection may keep running while re-verification is UNAVAILABLE.
    /// An accounts outage must not log every player out, so an unavailable verdict
    /// keeps the connection — but not forever.
    pub max_stale: Duration,
    /// How long a bound connection may go without any inbound frame before the re-verify
    /// tick closes it with `CloseCode::LivenessTimeout`.
    pub liveness_timeout: Duration,
    /// The trusted-proxy set the per-IP cap resolves a client address against. An
    /// `X-Forwarded-For` from an UNTRUSTED direct peer is ignored, so a forged header
    /// cannot mint a fresh bucket per connection.
    pub trusted_proxies: Vec<IpNet>,
    /// Whether a bind and a last-disconnect broadcast `push.presence` to every bound
    /// connection on this front. OFF by default: each transition is O(connections) here
    /// and the front has no friends graph to narrow the audience with, so the fan-out is
    /// quadratic in a population that does not care about most of it.
    pub presence: bool,
    /// Invokes one connection may have dispatched and not yet written a result for.
    pub invoke_max_in_flight: usize,
    /// Bound on one invoke's dispatch; on elapse the client gets an `Unavailable` result.
    pub invoke_timeout: Duration,
    /// Per-connection refill rate (frames/s) of the bucket every inbound frame is charged
    /// to before it is parsed.
    pub inbound_rps: u32,
    /// Capacity of that per-connection bucket.
    pub inbound_burst: u32,
    /// Per-client-IP refill rate (invokes/s) shared by every connection from that IP.
    pub invoke_ip_rps: u32,
    /// Capacity of that per-IP bucket.
    pub invoke_ip_burst: u32,
}

impl Default for PushLimits {
    fn default() -> PushLimits {
        PushLimits {
            max_connections: 100_000,
            max_per_ip: 64,
            max_per_player: 8,
            queue_depth: 64,
            max_frame_bytes: 128 * 1024,
            handshake_grace: Duration::from_secs(10),
            write_deadline: Duration::from_secs(10),
            reverify_interval: Duration::from_secs(60),
            max_stale: Duration::from_secs(900),
            liveness_timeout: Duration::from_secs(90),
            trusted_proxies: Vec::new(),
            presence: false,
            invoke_max_in_flight: 16,
            invoke_timeout: Duration::from_secs(30),
            inbound_rps: 10,
            inbound_burst: 20,
            invoke_ip_rps: 20,
            invoke_ip_burst: 40,
        }
    }
}

impl PushLimits {
    pub fn new() -> PushLimits {
        PushLimits::default()
    }

    /// Parses a `TRUSTED_PROXY_CIDRS`-shaped list into [`PushLimits::trusted_proxies`]
    /// through `httpmw`'s parser — the same authority `core/app`'s rate limiter uses, so
    /// the two cannot disagree about which peers may forward a client address.
    pub fn with_trusted_proxies(mut self, csv: &str) -> anyhow::Result<PushLimits> {
        self.trusted_proxies = httpmw::parse_cidrs(csv)
            .map_err(|e| anyhow::anyhow!("push: parse trusted proxy CIDRs: {e}"))?;
        Ok(self)
    }

    /// Builds the limits from configuration VALUES, `get` returning what the composition
    /// root found for each name. It takes a lookup rather than reading the environment so
    /// the module never touches env (a checker builds these with no wiring at all) and so
    /// the failure branches below are reachable without mutating process env — the
    /// `admission_budget_from_value` precedent, which each front main also drives from a
    /// raw value.
    ///
    /// A name that is ABSENT or blank keeps this build's default (for
    /// `PUSH_LIVENESS_TIMEOUT_MS`, 1.5x the effective re-verify interval). A name that is PRESENT
    /// but unusable — unparseable, or `0` for a cap or a deadline where zero cannot mean
    /// "disabled", or a liveness timeout not above the re-verify interval — FAILS STARTUP
    /// naming the offender. **This is deliberately stricter
    /// than the precedent it borrows its shape from**: `admission_budget_from_value` falls
    /// back to its default on garbage, whereas a bound an operator typed and got silently
    /// dropped is a cap they believe is in force and is not.
    pub fn from_values(get: impl Fn(&str) -> Option<String>) -> anyhow::Result<PushLimits> {
        fn value(raw: Option<String>) -> Option<String> {
            raw.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
        }
        fn count<T>(name: &str, raw: Option<String>, current: T) -> anyhow::Result<T>
        where
            T: std::str::FromStr + std::fmt::Display + Default + PartialEq,
        {
            match value(raw) {
                None => Ok(current),
                Some(v) => match v.parse::<T>() {
                    Ok(n) if n != T::default() => Ok(n),
                    _ => anyhow::bail!(
                        "{name}={v:?} is invalid: expected a positive integer (unset it \
                         for the default of {current})"
                    ),
                },
            }
        }
        fn ms(name: &str, raw: Option<String>, current: Duration) -> anyhow::Result<Duration> {
            match value(raw) {
                None => Ok(current),
                Some(v) => match v.parse::<u64>() {
                    Ok(0) | Err(_) => anyhow::bail!(
                        "{name}={v:?} is invalid: expected a positive number of \
                         milliseconds (unset it for the default of {}ms)",
                        current.as_millis()
                    ),
                    Ok(n) => Ok(Duration::from_millis(n)),
                },
            }
        }

        fn flag(name: &str, raw: Option<String>, current: bool) -> anyhow::Result<bool> {
            match value(raw) {
                None => Ok(current),
                Some(v) => match v.to_ascii_lowercase().as_str() {
                    "1" | "true" | "on" | "yes" => Ok(true),
                    "0" | "false" | "off" | "no" => Ok(false),
                    _ => anyhow::bail!(
                        "{name}={v:?} is invalid: expected 1/0, true/false, on/off or \
                         yes/no (unset it for the default of {current})"
                    ),
                },
            }
        }

        let d = PushLimits::default();
        let reverify_interval = ms(REVERIFY_MS, get(REVERIFY_MS), d.reverify_interval)?;
        let liveness_timeout = match value(get(LIVENESS_MS)) {
            None => reverify_interval.mul_f64(1.5),
            raw => {
                let v = ms(LIVENESS_MS, raw, reverify_interval.mul_f64(1.5))?;
                if v <= reverify_interval {
                    anyhow::bail!(
                        "{LIVENESS_MS}={}ms is invalid: it must exceed {REVERIFY_MS} \
                         ({}ms), or every idle connection closes on the first tick",
                        v.as_millis(),
                        reverify_interval.as_millis()
                    );
                }
                v
            }
        };
        let limits = PushLimits {
            max_connections: count(
                MAX_CONNECTIONS,
                get(MAX_CONNECTIONS),
                d.max_connections,
            )?,
            max_per_ip: count(MAX_PER_IP, get(MAX_PER_IP), d.max_per_ip)?,
            max_per_player: count(MAX_PER_PLAYER, get(MAX_PER_PLAYER), d.max_per_player)?,
            queue_depth: count(QUEUE_DEPTH, get(QUEUE_DEPTH), d.queue_depth)?,
            max_frame_bytes: count(MAX_FRAME_BYTES, get(MAX_FRAME_BYTES), d.max_frame_bytes)?,
            handshake_grace: ms(HANDSHAKE_MS, get(HANDSHAKE_MS), d.handshake_grace)?,
            write_deadline: ms(WRITE_MS, get(WRITE_MS), d.write_deadline)?,
            reverify_interval,
            max_stale: ms(MAX_STALE_MS, get(MAX_STALE_MS), d.max_stale)?,
            liveness_timeout,
            presence: flag(PRESENCE, get(PRESENCE), d.presence)?,
            invoke_max_in_flight: count(
                INVOKE_MAX_IN_FLIGHT,
                get(INVOKE_MAX_IN_FLIGHT),
                d.invoke_max_in_flight,
            )?,
            invoke_timeout: ms(INVOKE_TIMEOUT_MS, get(INVOKE_TIMEOUT_MS), d.invoke_timeout)?,
            inbound_rps: count(INBOUND_RPS, get(INBOUND_RPS), d.inbound_rps)?,
            inbound_burst: count(INBOUND_BURST, get(INBOUND_BURST), d.inbound_burst)?,
            invoke_ip_rps: count(INVOKE_IP_RPS, get(INVOKE_IP_RPS), d.invoke_ip_rps)?,
            invoke_ip_burst: count(INVOKE_IP_BURST, get(INVOKE_IP_BURST), d.invoke_ip_burst)?,
            ..d
        };
        // The SAME trusted-proxy set `core/app`'s rate limiter resolves a client IP
        // against: a per-IP cap that honoured an untrusted peer's `X-Forwarded-For` would
        // be defeated by a forged header.
        limits.with_trusted_proxies(&get(TRUSTED_PROXIES).unwrap_or_default())
    }
}

/// The names [`PushLimits::from_values`] looks up. Public so a composition root reads the
/// environment under exactly these names and cannot drift from the parser.
pub(crate) const MAX_CONNECTIONS: &str = "PUSH_MAX_CONNECTIONS";
pub(crate) const MAX_PER_IP: &str = "PUSH_MAX_CONNECTIONS_PER_IP";
pub(crate) const MAX_PER_PLAYER: &str = "PUSH_MAX_CONNECTIONS_PER_PLAYER";
pub(crate) const QUEUE_DEPTH: &str = "PUSH_QUEUE_DEPTH";
pub(crate) const MAX_FRAME_BYTES: &str = "PUSH_MAX_FRAME_BYTES";
pub(crate) const HANDSHAKE_MS: &str = "PUSH_HANDSHAKE_TIMEOUT_MS";
pub(crate) const WRITE_MS: &str = "PUSH_WRITE_TIMEOUT_MS";
pub(crate) const REVERIFY_MS: &str = "PUSH_REVERIFY_INTERVAL_MS";
pub(crate) const MAX_STALE_MS: &str = "PUSH_MAX_STALE_MS";
pub(crate) const LIVENESS_MS: &str = "PUSH_LIVENESS_TIMEOUT_MS";
pub(crate) const PRESENCE: &str = "PUSH_PRESENCE";
pub(crate) const INVOKE_MAX_IN_FLIGHT: &str = "PUSH_INVOKE_MAX_IN_FLIGHT";
pub(crate) const INVOKE_TIMEOUT_MS: &str = "PUSH_INVOKE_TIMEOUT_MS";
pub(crate) const INBOUND_RPS: &str = "PUSH_INBOUND_RPS";
pub(crate) const INBOUND_BURST: &str = "PUSH_INBOUND_BURST";
pub(crate) const INVOKE_IP_RPS: &str = "PUSH_INVOKE_IP_RPS";
pub(crate) const INVOKE_IP_BURST: &str = "PUSH_INVOKE_IP_BURST";
/// Shared with `core/app`'s rate limiter — the one trusted-proxy set per process.
pub(crate) const TRUSTED_PROXIES: &str = "TRUSTED_PROXY_CIDRS";

/// The longest group name a join is accepted for, and the most groups one connection may
/// hold. Fixed rather than [`PushLimits`] knobs: they bound what ONE socket can make this
/// process allocate, which the connection cap already bounds in aggregate, and a client
/// that hits either is misusing a seam whose whole membership it rebuilds on the next
/// reconnect anyway.
pub const MAX_GROUP_NAME_BYTES: usize = 128;
pub(crate) const MAX_GROUPS_PER_CONN: usize = 32;

/// The most event lanes one connection holds, INCLUDING the shared lane `""` at index 0;
/// a hub past the first 15 named ones shares that lane.
pub(crate) const MAX_HUBS_PER_CONN: usize = 16;

/// Non-invoke inbound frames (the group verbs) one connection may spend per
/// [`PushLimits::reverify_interval`], refilled on that tick; charged after the
/// per-connection inbound bucket, never for an `invoke`.
///
/// A group verb is the only client input that reaches the process-wide registry `Mutex` —
/// the same lock every `accept`, `bind`, release and `deliver` serializes on, and
/// `deliver` runs inside durable-event handlers holding a transaction. Without a budget an
/// authenticated client sets that lock's acquisition rate by spamming `leave` for a group
/// it never joined (the quota check, and every `leave`, are past the cheap name-length
/// rejection). A client's whole legitimate membership is a handful of joins per
/// reconnect, so 64 per interval is far above real use and bounded regardless of the
/// interval an operator picks.
pub(crate) const MAX_VERBS_PER_INTERVAL: u32 = 64;

/// The longest wire-method name an `invoke` frame is accepted with; longer closes
/// `bad_frame`.
pub const MAX_INVOKE_METHOD_BYTES: usize = 128;

/// The topic a presence transition is published under (see [`crate::push_ws::PushHub::announce`]).
pub(crate) const PRESENCE_TOPIC: &str = "push.presence";

/// The largest `push::Message` payload this front will broadcast, dropped-and-counted
/// above it.
///
/// NOT [`PushLimits::max_frame_bytes`], which bounds what a CLIENT may send into the
/// upgrade. This bounds what a PRODUCER can make the front hold: an addressed message is
/// enqueued on every connection the target resolves to, so its size is multiplied by the
/// fan-out, and `push::Sink::send` is called synchronously — a durable-event handler
/// holding its delivery transaction's connection pays that cost inline. A push message
/// says "refetch", so 32 KiB is far above any legitimate one.
pub(crate) const MAX_PAYLOAD_BYTES: usize = 32 * 1024;
