//! `app` — the reusable boot sequence shared by every `*-svc` entrypoint (port of
//! Go's `internal/app/app.go`). Each binary builds its OWN static list of modules
//! (importing only that service's crates — Cargo/the linker then drops every module
//! a binary never names) and hands it to [`run`]. `run` owns the machinery: open the
//! DB, wire the lifecycle [`Context`](lifecycle::Context), two-phase Build, Migrate,
//! Start, an axum HTTP server, an optional QUIC edge listener, and graceful shutdown.
//! It knows NOTHING about which modules exist — the entrypoint decides the topology by
//! choosing what to pass in.
//!
//! This is the top wiring layer: it may depend on `edge`/`bus` (they never depend on
//! it), and it lives ABOVE `lifecycle` so [`validate_requires`] — a topology concern
//! — stays here rather than in the foundation.

use std::net::SocketAddr;
// Reachable at the root only in test builds: `tests.rs` names it through `use super::*`.
#[cfg(test)]
use std::sync::Arc;

use anyhow::Context as _;
#[cfg(test)]
use axum::http::StatusCode;
#[cfg(test)]
use axum::routing::get;
// `config.rs` links [`crate::App::with_stop_grace`] and `tests.rs` reads `App` through
// `use super::*`; no code at the root names it.
#[allow(unused_imports)]
use lifecycle::App;
#[cfg(test)]
use lifecycle::Module;
#[cfg(test)]
use sqlx::PgPool;

mod boot;
mod config;
mod http;
mod tls;

pub use config::{Config, DEFAULT_PIPE_CLIENTS, DEFAULT_PIPE_TX_CONNECTIONS};
pub(crate) use config::{
    env_rate_pair, normalize_mailto, pool_options, to_bind_addr, validate_pool_max,
    RateZeroPolicy,
};
// Reachable at the root only in test builds: these names are read only by the cfg(test)
// test modules.
#[cfg(test)]
pub(crate) use config::{
    normalize_addr, parse_rate, resolve_pipe, resolve_pool_max, resolve_rate, RateParseError,
    ResolvedRate, DEFAULT_DB_POOL_MAX, DEFAULT_DSN, DEFAULT_LISTEN_ADDR, MIN_DB_POOL_MAX,
};

pub use tls::{PemFiles, TlsFront, TlsFronts};
pub(crate) use tls::{HttpsTls, resolve_https_tls, resolve_player_tls};

pub(crate) use http::{
    apply_http_layers, readyz_response, request_timeout, snapshot_readiness_checks,
    retention_stall_message, DELIVERY_STALL_MAX, READY_CHECK_TIMEOUT,
};

pub use boot::run;
pub use boot::validate_requires;
// Reachable at the root only in test builds: `tests.rs` calls these bare through
// `use super::*`.
#[cfg(test)]
pub(crate) use boot::{
    apply_edge_registrations, ordered_teardown, register_process_describe, select_push_sink,
};

/// Serves `router` over plain HTTP on `bind` until `sig_rx` flips — the twin of
/// [`serve_https`], served through axum-server's [`Handle`](axum_server::Handle)
/// rather than [`fn@axum::serve`].
///
/// Why not `axum::serve`: axum 0.7 `tokio::spawn`s one DETACHED task per connection
/// and never stores the `JoinHandle`s, so dropping its serve future when the drain
/// grace expires ABANDONS the in-flight handlers — a hung handler keeps running (and
/// keeps touching modules/DB) while
/// [`ordered_teardown`](crate::boot::ordered_teardown) stops the durable plane and the
/// modules underneath it. axum-server instead gives each connection task
/// ownership of its hyper future and `select!`s it against the `Handle`'s shutdown, so
/// a grace-expiry abort DROPS that future in place — the async connection future (and
/// every async handler inside it) is guaranteed cancelled. Work a handler already
/// off-loaded via `spawn_blocking` (e.g. admin's Argon2 hashing) survives future
/// cancellation BY DESIGN — blocking-pool closures are not cancellable; those must
/// bound themselves (admin's do, via closure-owned permits). This is the exact
/// mechanism [`serve_https`] already relied on; the plain path now shares it.
///
/// Shutdown contract: once `sig_rx` flips, the drain task calls
/// `graceful_shutdown(None)` (stop accepting, let in-flight connections finish on
/// their own with NO internal deadline), waits `drain_grace`, samples the still-open
/// `connection_count` at that single instant (open connections at grace expiry —
/// idle keep-alives count too, so it is an open-count, not strictly a busy-handler
/// count), warns if any remain, then `shutdown()` force-drops them. Using `None` +
/// an explicit deadline here — rather than
/// `graceful_shutdown(Some(drain_grace))` as [`serve_https`] does — deliberately
/// trades the exact mirror for a race-free count: with `Some(grace)` axum-server's own
/// timer fires `shutdown()` at the same instant this task wakes and can zero the count
/// before we read it, turning the operator warn into a silent false-negative. The
/// drain OUTCOME (graceful for `drain_grace`, then hard abort) is identical, and the
/// serve future returns within `drain_grace` of the signal either way, so the ordered
/// teardown that follows in [`run`] starts on time.
///
/// Listener handoff: axum-server's `from_tcp` wraps the std listener via tokio's
/// `TcpListener::from_std`, which REQUIRES non-blocking mode already set; tokio's
/// `into_std` returns a listener with non-blocking mode left ON (verified against
/// tokio 1.52 `into_std` docs + axum-server 0.8 `from_tcp` source), so the handoff
/// needs no `set_nonblocking` call.
async fn serve_http(
    bind: &str,
    router: axum::Router,
    drain_grace: std::time::Duration,
    sig_rx: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .with_context(|| format!("bind http {bind}"))?;
    tracing::info!(addr = %bind, "listening");

    let handle = axum_server::Handle::new();
    let drain_handle = handle.clone();
    let mut rx = sig_rx;
    let drain_task = tokio::spawn(async move {
        // Level-triggered watch (see the `run` comment): a flip is observed even if it
        // raced ahead of this `wait_for`.
        let _ = rx.wait_for(|v| *v).await;
        drain_handle.graceful_shutdown(None);
        tokio::time::sleep(drain_grace).await;
        // Connections still OPEN at grace expiry — idle keep-alives count too, and
        // the sample precedes `shutdown()`, so it is not guaranteed to equal the
        // number force-dropped an instant later.
        let open_at_grace_expiry = drain_handle.connection_count();
        if open_at_grace_expiry > 0 {
            // Preserves the operator-visible signal the old select-timer emitted.
            tracing::warn!(
                open_at_grace_expiry,
                "http drain grace expired; forcing shutdown of open connections"
            );
        }
        drain_handle.shutdown();
    });

    // Serve WITH connection info so the gateway's passthrough can set `X-Forwarded-For`
    // (and the rate limiter can key per client IP) — identical `MakeService` to
    // `serve_https`. The await returns once the accept loop has stopped (graceful
    // signal) AND every connection task has ended (drained or aborted by the task
    // above).
    let served = axum_server::from_tcp(
        listener
            .into_std()
            .context("convert http listener to std")?,
    )
    .context("bind http listener")?
    .handle(handle)
    .serve(router.into_make_service_with_connect_info::<SocketAddr>())
    .await
    .context("http serve");
    // `serve` has fully returned (drained or aborted); reap the drain task so it can't
    // outlive this function parked in `wait_for`/`sleep` (e.g. a serve error before
    // the signal ever fires).
    drain_task.abort();
    served
}

/// Serves `router` over HTTPS on `bind` until `sig_rx` flips — the TLS twin of the
/// plain [`serve_http`] branch in [`run`] (admin hardening Step 4). Same shutdown
/// contract: once the watch signal fires, `axum_server::Handle::graceful_shutdown`
/// gets `drain_grace` to finish in-flight connections, then abandons stragglers — so
/// the drain is time-bounded exactly like [`serve_http`]'s drain task, and the
/// ordered teardown that follows in [`run`] starts on time either way.
///
/// Crypto-provider note: the HTTPS rustls configs are built through the process default
/// provider. The workspace compiles rustls with ONLY the `ring` provider feature
/// (single-provider auto-detection covers us), and every public front main
/// (`cmd/server`, `cmd/gateway-svc`) additionally pins it via
/// `rustls::crypto::ring::default_provider().install_default()` — never aws-lc-rs.
async fn serve_https(
    front: HttpsTls,
    bind: &str,
    router: axum::Router,
    drain_grace: std::time::Duration,
    sig_rx: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let addr: SocketAddr = bind
        .parse()
        .with_context(|| format!("parse https bind addr {bind:?}"))?;

    // The graceful-shutdown bridge: the same level-triggered watch signal the plain
    // branch uses (see the `run` comment on why a watch, not a Notify) triggers
    // axum-server's handle-based drain, bounded by `drain_grace`.
    let handle = axum_server::Handle::new();
    let drain_handle = handle.clone();
    let mut rx = sig_rx;
    tokio::spawn(async move {
        let _ = rx.wait_for(|v| *v).await;
        drain_handle.graceful_shutdown(Some(drain_grace));
    });

    let make = router.into_make_service_with_connect_info::<SocketAddr>();
    match front {
        HttpsTls::Files { config, cert } => {
            tracing::info!(addr = %bind, cert = ?cert, "listening (https, cert/key files)");
            axum_server::bind_rustls(addr, config)
                .handle(handle)
                .serve(make)
                .await
                .context("https serve")?;
        }
        HttpsTls::Acme {
            acceptor,
            mut state,
            domains,
            cache_dir,
        } => {
            // Spawned with the listener and aborted with it: TLS-ALPN-01 is answered by
            // this listener's acceptor (rustls-acme 0.15.3 src/acceptor.rs:72), so an
            // order placed before it serves would fail validation.
            let driver = tokio::spawn(async move {
                use futures::StreamExt as _;
                loop {
                    match state.next().await {
                        Some(Ok(event)) => tracing::info!(?event, "acme"),
                        Some(Err(err)) => tracing::warn!(%err, "acme"),
                        None => break,
                    }
                }
            });
            tracing::info!(
                addr = %bind, domains = ?domains, cache = ?cache_dir,
                "listening (https, ACME/Let's Encrypt via TLS-ALPN-01)"
            );
            let served = axum_server::bind(addr)
                .acceptor(acceptor)
                .handle(handle)
                .serve(make)
                .await
                .context("https serve");
            driver.abort();
            served?;
        }
    }
    Ok(())
}

/// Resolves once a shutdown signal is received, so the same graceful path (HTTP
/// drain, QUIC drain, plane halt, ordered module stop) runs for `kill`/systemd/
/// container stops as for an interactive Ctrl-C.
///
/// - unix: SIGINT (Ctrl-C) *or* SIGTERM (the default `kill`, `docker stop`,
///   `systemctl stop`).
/// - windows: Ctrl-C, Ctrl-Break, `CTRL_CLOSE_EVENT` (console window closed), or
///   `CTRL_SHUTDOWN_EVENT` (system shutdown).
///
/// A failure to install a handler is logged and treated as "shut down".
///
/// **Windows limitation:** `Stop-Process -Force` / `taskkill /F` map to
/// `TerminateProcess` — no console control event ever reaches the process, so no
/// graceful path can run for a forced kill. A graceful stop on Windows needs a
/// *non-forced* console event. The `splitproof` harness ([W2]) spawns the process in
/// its own group and sends `CTRL_BREAK_EVENT`; forced kill is only its cleanup fallback.
#[cfg(unix)]
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};

    let mut term = match signal(SignalKind::terminate()) {
        Ok(term) => term,
        Err(err) => {
            tracing::error!(%err, "failed to listen for SIGTERM; shutting down");
            return;
        }
    };

    tokio::select! {
        r = tokio::signal::ctrl_c() => {
            if let Err(err) = r {
                tracing::error!(%err, "failed to listen for ctrl-c; shutting down");
            }
        }
        _ = term.recv() => {}
    }
}

/// See the unix variant for the shared contract and the `taskkill /F` limitation.
#[cfg(windows)]
async fn shutdown_signal() {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};

    let mut break_signal = match ctrl_break() {
        Ok(break_signal) => break_signal,
        Err(err) => {
            tracing::error!(%err, "failed to listen for CTRL_BREAK_EVENT; shutting down");
            return;
        }
    };

    let mut close = match ctrl_close() {
        Ok(close) => close,
        Err(err) => {
            tracing::error!(%err, "failed to listen for CTRL_CLOSE_EVENT; shutting down");
            return;
        }
    };
    let mut shutdown = match ctrl_shutdown() {
        Ok(shutdown) => shutdown,
        Err(err) => {
            tracing::error!(%err, "failed to listen for CTRL_SHUTDOWN_EVENT; shutting down");
            return;
        }
    };

    tokio::select! {
        r = tokio::signal::ctrl_c() => {
            if let Err(err) = r {
                tracing::error!(%err, "failed to listen for ctrl-c; shutting down");
            }
        }
        _ = break_signal.recv() => {}
        _ = close.recv() => {}
        _ = shutdown.recv() => {}
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tls_front_tests;

#[cfg(test)]
mod pool_release_tests;
