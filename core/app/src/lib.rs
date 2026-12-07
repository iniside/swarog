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

// Reachable at the root only in test builds: `tests.rs` names it through `use super::*`.
#[cfg(test)]
use std::sync::Arc;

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
mod serve;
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
pub(crate) use tls::{resolve_https_tls, resolve_player_tls};
// Reachable at the root only in test builds: `tls_front_tests.rs` names `HttpsTls` through
// `crate::HttpsTls`.
#[cfg(test)]
pub(crate) use tls::HttpsTls;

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

pub(crate) use serve::{serve_http, serve_https, shutdown_signal};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod tls_front_tests;

#[cfg(test)]
mod pool_release_tests;
