//! The reconnecting caller: a lazily dialed, self-healing [`Caller`] over the private
//! [`Dialer`]/[`Conn`] seam, and the real edge-backed [`EdgeDialer`] that dials through
//! a live [`PeerResolver`].

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use opsapi::{Caller, Error, RetryMode};
use tokio::sync::Mutex;

use crate::{constant_resolver, PeerResolver};

// ---------------------------------------------------------------------------
// The reconnecting caller (Go's edgeConn) — generic over a dial/conn seam so the
// redial-once logic is testable with a fake transport.
// ---------------------------------------------------------------------------

/// One live connection to a peer: makes a single RPC, or is closed. The real impl is
/// [`edge::Client`]; the tests use a fake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FailureProvenance {
    ConnectionFatal,
    StreamLocal,
    PeerAnswer,
}

#[derive(Debug)]
pub(crate) struct CallFailure {
    pub(crate) mapped: Error,
    pub(crate) provenance: FailureProvenance,
}

#[async_trait]
pub(crate) trait Conn: Send + Sync {
    async fn call(
        &self,
        method: &str,
        identity: Option<&str>,
        payload: &[u8],
    ) -> Result<Vec<u8>, CallFailure>;
    fn close(&self);
}

/// Dials a fresh [`Conn`] to the peer. Called lazily by [`Reconnecting`] on first use
/// and again after a reset.
#[async_trait]
pub(crate) trait Dialer: Send + Sync {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error>;
}

/// A lazily-dialed, self-healing [`Caller`] over a [`Dialer`]. Holds at most one live
/// connection; only a proven connection-fatal error drops that connection and follows
/// the call's fail-closed [`RetryMode`]. Generic over `D` purely so tests can inject a
/// fake dialer.
pub(crate) struct Reconnecting<D: Dialer> {
    dialer: D,
    /// The cached live connection, or `None` before the first dial / after a reset.
    cur: Mutex<Option<Arc<dyn Conn>>>,
}

impl<D: Dialer> Reconnecting<D> {
    pub(crate) fn new(dialer: D) -> Self {
        Reconnecting {
            dialer,
            cur: Mutex::new(None),
        }
    }

    /// Returns a live connection, dialing if none is cached.
    async fn get(&self) -> Result<Arc<dyn Conn>, Error> {
        let mut g = self.cur.lock().await;
        if let Some(c) = g.as_ref() {
            return Ok(c.clone());
        }
        let c = self.dialer.dial().await?;
        *g = Some(c.clone());
        Ok(c)
    }

    /// Drops the cached connection IF it is the one that just failed, so the next
    /// [`get`](Reconnecting::get) re-dials. Guarding on identity avoids closing a
    /// connection a concurrent caller already replaced (Go's `reset`).
    async fn reset(&self, failed: &Arc<dyn Conn>) {
        let mut g = self.cur.lock().await;
        if let Some(c) = g.as_ref() {
            if Arc::ptr_eq(c, failed) {
                c.close();
                *g = None;
            }
        }
    }

    /// Closes the cached connection (if any) — called from the stub's `stop`.
    pub(crate) async fn close(&self) {
        let mut g = self.cur.lock().await;
        if let Some(c) = g.take() {
            c.close();
        }
    }
}

#[async_trait]
impl<D: Dialer> Caller for Reconnecting<D> {
    /// One RPC. Only [`FailureProvenance::ConnectionFatal`] invalidates the cached
    /// connection. Stream-local failures and peer answers return as-is without reset,
    /// redial, or replay regardless of `retry_mode`. After a proven fatal failure,
    /// [`RetryMode::Never`] returns without replaying, while
    /// [`RetryMode::OnceAfterReconnect`] redials and replays at most once. A fatal
    /// replay failure resets the fresh connection too; a stream-local or peer-answer
    /// replay failure leaves it cached.
    async fn call(
        &self,
        method: &str,
        identity: Option<&str>,
        payload: &[u8],
        retry_mode: RetryMode,
    ) -> Result<Vec<u8>, Error> {
        let c = self.get().await?;
        match c.call(method, identity, payload).await {
            Ok(v) => Ok(v),
            Err(first) if first.provenance != FailureProvenance::ConnectionFatal => {
                Err(first.mapped)
            }
            Err(first) => {
                self.reset(&c).await;
                if retry_mode == RetryMode::Never {
                    return Err(first.mapped);
                }
                let c2 = self.get().await?;
                match c2.call(method, identity, payload).await {
                    Ok(v) => Ok(v),
                    Err(second) if second.provenance != FailureProvenance::ConnectionFatal => {
                        Err(second.mapped)
                    }
                    Err(second) => {
                        // The replayed connection failed fatally too — invalidate it
                        // so the NEXT request redials instead of reusing a dead c2.
                        self.reset(&c2).await;
                        Err(second.mapped)
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The real edge-backed dial/conn seam.
// ---------------------------------------------------------------------------

/// Dials the peer's QUIC edge with the shared dev CA, producing an [`edge::Client`].
/// The address is RESOLVED and parsed lazily (at dial time) via [`EdgeDialer::resolve`],
/// so an address change is picked up on the next dial and a bad address surfaces as an
/// `Unavailable` error the consumer maps to 503, not a construction-time panic. Because
/// [`Reconnecting::get`] re-dials after a connection-fatal reset, the re-resolution
/// happens for free on every reconnect.
pub(crate) struct EdgeDialer {
    pub(crate) resolve: PeerResolver,
}

#[async_trait]
impl Dialer for EdgeDialer {
    async fn dial(&self) -> Result<Arc<dyn Conn>, Error> {
        // Re-resolve at dial time — the whole point of the resolver seam. A frozen
        // string could not target a moved peer without restarting the consumer.
        let peer = (self.resolve)().await.map_err(|e| {
            Error::unavailable(format!("remote: cannot resolve peer edge addr: {e}"))
        })?;
        let addr: SocketAddr = peer.parse().map_err(|e| {
            Error::unavailable(format!("remote: bad peer edge addr {peer:?}: {e}"))
        })?;
        // Mutual TLS: present this process's CA-signed client leaf and verify the peer
        // against the shared CA (no InsecureSkipVerify). `shared_dev_ca` resolves the
        // same process-wide anchor the peer's edge server trusts.
        let ca = edge::shared_dev_ca().map_err(Error::from)?;
        let client = edge::Client::dial(addr, &ca).await.map_err(Error::from)?;
        Ok(Arc::new(client))
    }
}

pub(crate) fn map_edge_call_failure(failure: edge::Error) -> CallFailure {
    let provenance = match &failure {
        edge::Error::Connection(_) => FailureProvenance::ConnectionFatal,
        // A peer ANSWER by construction: the peer received the whole envelope, ran
        // its dispatch, and replied `ok:false` — `UnknownMethod` and `InvalidRequest`
        // are simply its two typed reply codes. Listing them explicitly (rather than
        // letting them fall into the `StreamLocal` catch-all) keeps this function's
        // job — classify while the concrete edge cause is available — honest.
        edge::Error::Remote(_)
        | edge::Error::UnknownMethod(_)
        | edge::Error::InvalidRequest(_) => FailureProvenance::PeerAnswer,
        _ => FailureProvenance::StreamLocal,
    };
    CallFailure {
        mapped: Error::from(failure),
        provenance,
    }
}

#[async_trait]
impl Conn for edge::Client {
    async fn call(
        &self,
        method: &str,
        identity: Option<&str>,
        payload: &[u8],
    ) -> Result<Vec<u8>, CallFailure> {
        // Classify while the concrete edge cause is still available. Mapping to
        // opsapi erases this distinction (`Remote` and stream failures both become
        // Unavailable), so mapped status must never drive reset/replay decisions.
        self.call_raw_id(method, identity, payload)
            .await
            .map_err(map_edge_call_failure)
    }

    fn close(&self) {
        edge::Client::close(self);
    }
}

/// TEST-ONLY seam (B1 Step 1 abrupt-kill repro, `tests/abrupt_kill_redial.rs`): builds
/// the crate-private `Reconnecting<EdgeDialer>` — the EXACT caller a production
/// [`crate::Stub`] shares with every generated client — and returns it as `Arc<dyn Caller>`.
/// The abrupt-kill repro must run in its OWN process (an integration test): the peer
/// is a killed-and-respawned CHILD process, so both sides must resolve the same
/// on-disk CA via `EDGE_CA_CERT`/`EDGE_CA_KEY`, and `edge::shared_dev_ca()` memoizes
/// on first use — inside the unit-test binary other tests already resolve a GENERATED
/// anchor first. Never call this from production code; it exists only so that
/// integration test can reach the private connection cache under test.
#[doc(hidden)]
pub fn test_only_reconnecting_edge_caller(peer: &str) -> Arc<dyn Caller> {
    Arc::new(Reconnecting::new(EdgeDialer {
        resolve: constant_resolver(peer.to_string()),
    }))
}
