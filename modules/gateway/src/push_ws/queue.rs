//! The per-connection outbound queue — its lanes, its depth bound and the counters that
//! account for what it discards — plus the inbound token bucket that bounds what one
//! connection may send.
//!
//! Both regions moved here verbatim from `push_ws.rs` (module-oversized-file-split step
//! B3); the parent re-binds every name still used there.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, OwnedSemaphorePermit};

use super::frame::CloseCode;
use super::limits::MAX_HUBS_PER_CONN;

/// What the connection task pulls out of its queue.
///
/// The frame is a SHARED handle, not a `String`: one broadcast enqueues the same bytes to
/// every addressed connection, and [`crate::push_ws::PushHub::deliver`] runs synchronously on the
/// producer's thread — a per-connection copy there would let one message allocate its size
/// times the front's whole connection count before the producer's call returns.
pub(crate) enum Outbound {
    Text(Arc<str>),
    /// An invoke's result; its in-flight permit is released once the frame is written.
    Result(Arc<str>, OwnedSemaphorePermit),
    Close(CloseCode),
}

/// One reply-lane entry. Never evicted: every entry is bounded by the invoke admission in
/// [`crate::push_ws::Inbound::frame`] (results by the in-flight permit they carry, rejections by
/// [`ConnQueue::unwritten_rejections`]) or is the one ack.
pub(crate) enum Reply {
    Frame(Arc<str>),
    Result(Arc<str>, OwnedSemaphorePermit),
    Rejection(Arc<str>),
}

/// One connection's outbound queue: a reply lane (never evicted) and per-hub event lanes
/// that share one total bound, evicting the OLDEST frame of the longest lane when full.
///
/// A `tokio` mpsc cannot drop its head, and dropping the NEWEST is the wrong end: the
/// durable copy of anything that matters is in the producing module's tables and a push
/// message only says "refetch", so the freshest message is the one worth keeping. The
/// lanes are guarded by a `std::sync::Mutex` held for a push/pop and never across an
/// await; a capacity-1 mpsc carries the WAKEUP only, so a coalesced signal can never
/// lose a message (the reader always drains the lanes before it waits again).
pub(crate) struct ConnQueue {
    pub(crate) state: Mutex<QueueState>,
    wake: mpsc::Sender<()>,
    capacity: usize,
}

pub(crate) struct QueueState {
    pub(crate) reply: VecDeque<Reply>,
    pub(crate) events: Vec<(Box<str>, VecDeque<Arc<str>>)>,
    event_len: usize,
    pub(crate) next: usize,
    /// Set once; preempts any pending frame — a close is the one frame worth blocking
    /// the queue's backlog for.
    pub(crate) close: Option<CloseCode>,
}

impl ConnQueue {
    pub(crate) fn new(capacity: usize) -> (Arc<ConnQueue>, mpsc::Receiver<()>) {
        let (wake, rx) = mpsc::channel(1);
        let queue = ConnQueue {
            state: Mutex::new(QueueState {
                reply: VecDeque::new(),
                events: vec![(Box::from(""), VecDeque::new())],
                event_len: 0,
                next: 0,
                close: None,
            }),
            wake,
            capacity: capacity.max(1),
        };
        (Arc::new(queue), rx)
    }

    /// Offers one event frame to `hub`'s lane, evicting the OLDEST frame of the longest
    /// lane while the event lanes hold `capacity` frames. Synchronous and non-blocking by
    /// contract: a producer may be holding a database transaction's connection.
    ///
    /// `false` means the connection is already closing and the frame was not queued —
    /// what [`crate::push_ws::PushHub::deliver`] counts, so a `Delivered::Local(n)` counts connections
    /// the frame was enqueued to.
    pub(crate) fn push(&self, hub: &str, text: Arc<str>) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.close.is_some() {
                return false;
            }
            let lane = match state.events.iter().position(|(name, _)| &**name == hub) {
                Some(lane) => lane,
                None if state.events.len() < MAX_HUBS_PER_CONN => {
                    state.events.push((Box::from(hub), VecDeque::new()));
                    state.events.len() - 1
                }
                None => 0,
            };
            while state.event_len >= self.capacity {
                let mut longest = 0;
                for (index, (_, frames)) in state.events.iter().enumerate() {
                    if frames.len() > state.events[longest].1.len() {
                        longest = index;
                    }
                }
                state.events[longest].1.pop_front();
                state.event_len -= 1;
                DROPS.record("connection queue full, oldest evicted");
            }
            state.events[lane].1.push_back(text);
            state.event_len += 1;
        }
        let _ = self.wake.try_send(());
        true
    }

    /// Queues a reply frame, which is never evicted; `false` means the connection is
    /// already closing and the frame was not queued.
    pub(crate) fn push_reply(&self, reply: Reply) -> bool {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.close.is_some() {
                return false;
            }
            state.reply.push_back(reply);
        }
        let _ = self.wake.try_send(());
        true
    }

    /// Rejection entries queued and not yet taken by the writer.
    pub(crate) fn unwritten_rejections(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.reply.iter().filter(|reply| matches!(reply, Reply::Rejection(_))).count()
    }

    /// Ends the connection with `code`. Idempotent — the FIRST reason wins, so a
    /// shutdown landing on an already-closing connection cannot relabel it.
    pub(crate) fn close(&self, code: CloseCode) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.close.is_some() {
                return;
            }
            state.close = Some(code);
        }
        let _ = self.wake.try_send(());
    }

    /// The next outbound item, awaiting one if the queue is empty.
    ///
    /// Cancel-safe: everything before the `await` is synchronous, so a lost race in a
    /// `select!` cannot consume an item. A coalesced wakeup cannot strand a message
    /// either — the lanes are drained before each wait, so a wakeup only matters while it
    /// is empty.
    pub(crate) async fn recv(&self, wake: &mut mpsc::Receiver<()>) -> Option<Outbound> {
        loop {
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(code) = state.close {
                    return Some(Outbound::Close(code));
                }
                match state.reply.pop_front() {
                    Some(Reply::Frame(text) | Reply::Rejection(text)) => {
                        return Some(Outbound::Text(text))
                    }
                    Some(Reply::Result(text, permit)) => {
                        return Some(Outbound::Result(text, permit))
                    }
                    None => {}
                }
                if let Some(text) = state.pop_event() {
                    return Some(Outbound::Text(text));
                }
            }
            wake.recv().await?;
        }
    }
}

impl QueueState {
    /// The front frame of the first non-empty event lane at or after `next`, advancing
    /// `next` past it so non-empty lanes alternate.
    fn pop_event(&mut self) -> Option<Arc<str>> {
        let lanes = self.events.len();
        for offset in 0..lanes {
            let lane = (self.next + offset) % lanes;
            if let Some(text) = self.events[lane].1.pop_front() {
                self.event_len -= 1;
                self.next = (lane + 1) % lanes;
                return Some(text);
            }
        }
        None
    }
}

/// The process-wide drop counters, one per REASON a frame is discarded. A drop is
/// invisible by construction — nobody is waiting on the frame — so counting it at the one
/// place it happens is the only signal an operator gets, and separate counters keep a
/// stalled reader from hiding a producer that is over the payload cap.
pub(crate) static DROPS: Drops = Drops::new();
pub(crate) static OVERSIZE: Drops = Drops::new();
pub(crate) static STALE: Drops = Drops::new();

/// Counts dropped frames. The first drop warns, every later one logs at `debug!` with the
/// running total: a stalled client would otherwise emit one warning per produced message.
pub(crate) struct Drops {
    pub(crate) total: AtomicU64,
    warned: AtomicBool,
}

impl Drops {
    const fn new() -> Drops {
        Drops {
            total: AtomicU64::new(0),
            warned: AtomicBool::new(false),
        }
    }

    pub(crate) fn record(&self, why: &str) {
        let total = self.total.fetch_add(1, Ordering::Relaxed) + 1;
        if self.warned.swap(true, Ordering::Relaxed) {
            tracing::debug!(dropped_total = total, "push: dropped a frame ({why})");
        } else {
            tracing::warn!(
                dropped_total = total,
                "push: dropped a frame ({why}); further occurrences log at debug"
            );
        }
    }
}

/// A per-connection token bucket over the tokio clock. Owned by the one connection task,
/// so it takes no lock.
pub(crate) struct InboundBucket {
    rate: f64,
    burst: f64,
    tokens: f64,
    last: tokio::time::Instant,
}

impl InboundBucket {
    pub(crate) fn new(rate: u32, burst: u32) -> InboundBucket {
        InboundBucket {
            rate: f64::from(rate),
            burst: f64::from(burst),
            tokens: f64::from(burst),
            last: tokio::time::Instant::now(),
        }
    }

    pub(crate) fn allow(&mut self) -> bool {
        let now = tokio::time::Instant::now();
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.rate).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}
