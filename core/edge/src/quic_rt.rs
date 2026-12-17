//! The process-wide QUIC runtime: quinn's endpoint and connection drivers, their timers
//! and their UDP socket I/O run on one dedicated `current_thread` runtime on the
//! `swarog-quic` thread, so packet processing never queues behind handler tasks on the
//! main runtime. Handler code (accept loops, admission, stream serving) stays on the
//! caller's runtime. A failed runtime start is cached for the process lifetime: every
//! later bind returns the same error, and restarting the process is the remedy.

use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use quinn::udp::UdpSocketState;
use quinn::{AsyncTimer, AsyncUdpSocket, Runtime, TokioRuntime};
use tokio::runtime::Handle;

pub(crate) const QUIC_THREAD_NAME: &str = "swarog-quic";

/// Requested UDP receive and send buffer size; Linux caps it at `rmem_max`/`wmem_max`.
pub(crate) const UDP_BUFFER_BYTES: usize = 32 * 1024 * 1024;

static QUIC_RT: OnceLock<Result<Handle, String>> = OnceLock::new();

fn quic_handle() -> io::Result<Handle> {
    QUIC_RT
        .get_or_init(start_quic_runtime)
        .clone()
        .map_err(io::Error::other)
}

// The runtime lives inside a `block_on` that never returns, so it is never dropped:
// dropping it would drop every `EndpointDriver` and kill all connections
// (quinn-0.11.11 src/endpoint.rs:401-410).
fn start_quic_runtime() -> Result<Handle, String> {
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name(QUIC_THREAD_NAME.into())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("edge: build quic runtime: {e}")));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(runtime.handle().clone()));
            runtime.block_on(std::future::pending::<()>());
        })
        .map_err(|e| format!("edge: spawn quic runtime thread: {e}"))?;
    ready_rx
        .recv()
        .map_err(|_| "edge: quic runtime thread exited before ready".to_string())?
}

/// A [`quinn::Runtime`] that places every quinn task, timer and socket on the
/// process-wide QUIC runtime, whichever runtime the caller runs on.
#[derive(Debug)]
pub(crate) struct PinnedRuntime {
    handle: Handle,
    spawns: AtomicU64,
}

impl PinnedRuntime {
    pub(crate) fn new() -> io::Result<Self> {
        Ok(PinnedRuntime {
            handle: quic_handle()?,
            spawns: AtomicU64::new(0),
        })
    }

    #[cfg(test)]
    pub(crate) fn spawns(&self) -> u64 {
        self.spawns.load(Ordering::Relaxed)
    }
}

impl Runtime for PinnedRuntime {
    // `sleep_until` binds to the entered runtime's time driver (tokio-1.53.3 src/time/sleep.rs:254).
    fn new_timer(&self, i: Instant) -> Pin<Box<dyn AsyncTimer>> {
        let _rt = self.handle.enter();
        Box::pin(tokio::time::sleep_until(i.into()))
    }

    fn spawn(&self, future: Pin<Box<dyn Future<Output = ()> + Send>>) {
        self.spawns.fetch_add(1, Ordering::Relaxed);
        self.handle.spawn(future);
    }

    // `from_std` registers with the entered runtime's reactor (tokio-1.53.3 src/io/poll_evented.rs:111).
    fn wrap_udp_socket(&self, sock: std::net::UdpSocket) -> io::Result<Arc<dyn AsyncUdpSocket>> {
        let _rt = self.handle.enter();
        TokioRuntime.wrap_udp_socket(sock)
    }

    // Reads the QUIC runtime's clock, which its timers use, not the caller's (tokio-1.53.3 src/time/clock.rs:289).
    fn now(&self) -> Instant {
        let _rt = self.handle.enter();
        tokio::time::Instant::now().into_std()
    }
}

/// Requests [`UDP_BUFFER_BYTES`] for the socket's receive and send buffers and returns
/// the effective `(recv, send)` sizes the socket reports back. A refused size leaves
/// the kernel default in place.
pub(crate) fn apply_udp_buffers(sock: &std::net::UdpSocket) -> io::Result<(usize, usize)> {
    let state = UdpSocketState::new(sock.into())?;
    if let Err(e) = state.set_recv_buffer_size(sock.into(), UDP_BUFFER_BYTES) {
        tracing::warn!(error = %e, requested = UDP_BUFFER_BYTES, "edge: udp receive buffer size refused");
    }
    if let Err(e) = state.set_send_buffer_size(sock.into(), UDP_BUFFER_BYTES) {
        tracing::warn!(error = %e, requested = UDP_BUFFER_BYTES, "edge: udp send buffer size refused");
    }
    Ok((
        state.recv_buffer_size(sock.into())?,
        state.send_buffer_size(sock.into())?,
    ))
}

// A client socket on an IPv6 address is made dual-stack, as quinn's `Endpoint::client`
// does (quinn-0.11.11 src/endpoint.rs:77-80); a server socket binds as `Endpoint::server`.
fn bind_udp(addr: SocketAddr, client: bool) -> io::Result<std::net::UdpSocket> {
    if !(client && addr.is_ipv6()) {
        return std::net::UdpSocket::bind(addr);
    }
    let socket = socket2::Socket::new(
        socket2::Domain::IPV6,
        socket2::Type::DGRAM,
        Some(socket2::Protocol::UDP),
    )?;
    if let Err(e) = socket.set_only_v6(false) {
        tracing::debug!(error = %e, "edge: unable to make the client socket dual-stack");
    }
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

/// Binds `addr` and builds a quinn endpoint on the QUIC runtime: a server endpoint
/// when `server_cfg` is set, a client-only one otherwise. The effective UDP buffer
/// sizes feed `role`'s buffer gauges.
pub(crate) fn bind_endpoint(
    addr: SocketAddr,
    server_cfg: Option<quinn::ServerConfig>,
    plane: &'static str,
    role: crate::quic_metrics::Role,
) -> io::Result<(quinn::Endpoint, Arc<PinnedRuntime>)> {
    let socket = bind_udp(addr, server_cfg.is_none())?;
    let (recv, send) = apply_udp_buffers(&socket)?;
    crate::quic_metrics::record_udp_buffers(role, recv, send);
    if server_cfg.is_some() {
        tracing::info!(
            plane,
            recv,
            send,
            requested = UDP_BUFFER_BYTES,
            "edge: quic udp buffers"
        );
    } else {
        tracing::debug!(
            plane,
            recv,
            send,
            requested = UDP_BUFFER_BYTES,
            "edge: quic udp buffers"
        );
    }
    let runtime = Arc::new(PinnedRuntime::new()?);
    let endpoint = quinn::Endpoint::new(quinn::EndpointConfig::default(), server_cfg, socket, runtime.clone())?;
    Ok((endpoint, runtime))
}

#[cfg(test)]
#[path = "quic_rt_tests.rs"]
mod tests;
