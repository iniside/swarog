//! The sink and the inbound backplane face — how an in-process `ctx.push()` and another
//! process's encoded batch reach the connections this front owns.
//!
//! Moved here from `push_ws.rs` (module-oversized-file-split step B5); the parent re-binds
//! every name still used there.

use std::sync::Arc;

use push::{Message, Target};

use super::queue::STALE;
use super::PushHub;

/// This process's [`push::Sink`]: it answers a [`Target`] from the connections the front
/// door owns, which is what makes the monolith need no backplane at all.
///
/// Contributed to `push::SINK_SLOT` by `Gateway::init` and installed by `app::run` after
/// Build, so `ctx.push()` in a gateway-hosting process resolves locally while a process
/// without a front door answers `push::Error::NoSink` until a backplane sender is wired
/// into it.
pub(crate) struct LocalSink {
    hub: Arc<PushHub>,
}

impl LocalSink {
    pub(crate) fn new(hub: Arc<PushHub>) -> LocalSink {
        LocalSink { hub }
    }
}

impl push::Sink for LocalSink {
    /// Awaits nothing and performs no I/O (see [`PushHub::deliver`]). What the caller's
    /// thread does pay is one frame allocation plus, per addressed connection, a refcount
    /// bump and one uncontended-in-practice queue mutex; a payload over
    /// [`MAX_PAYLOAD_BYTES`](crate::push_ws::limits::MAX_PAYLOAD_BYTES) is refused before any
    /// of it.
    ///
    /// The count is connections the frame was ENQUEUED to. A socket that dies before its
    /// queue drains, or whose lane later evicts the frame under a newer one, is still
    /// counted — which is as much as any best-effort sink can honestly claim.
    fn send(&self, target: &Target, msg: &Message) -> Result<push::Delivered, push::Error> {
        Ok(push::Delivered::Local(self.hub.deliver(target, msg)))
    }
}

/// The wire method a backplane batch arrives as.
///
/// `core/remote`'s sender declares the SAME string in its own constant; nothing links the
/// two, so a rename on either side answers `edge::Error::UnknownMethod` on every batch —
/// a total push outage that looks exactly like every front being down and fails no boot.
pub(super) const DELIVER_METHOD: &str = "push.deliver";

/// The registration `Gateway::init` contributes to `edge::EDGE_SLOT`, unconditionally.
///
/// `app::run` applies it only where the process serves an internal edge, so the monolith —
/// whose producers reach these same sockets through [`LocalSink`] — never installs it, and
/// this module never learns which topology it is in.
pub(crate) fn deliver_registration(hub: Arc<PushHub>) -> edge::EdgeReg {
    edge::EdgeReg::new(move |server: &mut edge::Server| {
        let handler: edge::Handler = Arc::new(move |req: Vec<u8>| {
            let hub = hub.clone();
            Box::pin(async move { deliver_batch(&hub, &req) })
        });
        server.handle(DELIVER_METHOD, handler);
    })
}

/// Replays one encoded batch into the local hub in order, unless a newer batch from the
/// same producer has already been applied, in which case the whole batch is dropped.
///
/// A message addressed to nobody on this front is a normal `0`, not a failure: every front
/// receives every batch and filters locally, which is what keeps the design neutral to how
/// many fronts the fleet runs.
pub(crate) fn deliver_batch(hub: &PushHub, req: &[u8]) -> edge::HandlerResult {
    let batch = push::decode_batch(req)?;
    let origin = hub.origin(batch.producer);
    // Held across every enqueue: releasing it between the seq check and the enqueue would
    // let a newer batch enqueue in between, which is the inversion this gate exists to stop.
    let mut origin = origin.lock().unwrap_or_else(|e| e.into_inner());
    if batch.seq <= origin.hw {
        STALE.record("stale backplane batch (late after a newer one)");
        return Ok(Vec::new());
    }
    origin.hw = batch.seq;
    origin.last_seen = tokio::time::Instant::now();
    for envelope in &batch.envelopes {
        hub.deliver(&envelope.target, &envelope.msg);
    }
    Ok(Vec::new())
}
