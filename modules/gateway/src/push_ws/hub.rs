//! The fan-out registry — every connection this process owns under one lock, the
//! binding and index bookkeeping a delivery walks, and the per-producer ordering state
//! the inbound backplane face reads.
//!
//! Moved here from `push_ws.rs` (module-oversized-file-split step B4); the parent
//! re-binds every name still used there. Both `impl PushHub` blocks live here
//! deliberately: they are one registry, and the second is the backplane origin
//! accessor, not a second concern.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use push::{ConnId, Message, Target};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::frame::{CloseCode, Presence, ServerFrame, parse_invoke};
use super::limits::{
    MAX_GROUP_NAME_BYTES, MAX_GROUPS_PER_CONN, MAX_PAYLOAD_BYTES, PRESENCE_TOPIC, PUSH_STOP_GRACE,
    PushLimits,
};
use super::queue::{ConnQueue, OVERSIZE};

/// The hub a topic belongs to: its prefix before the first `.`, or `""` with no dot.
fn hub_of(topic: &str) -> &str {
    topic.split_once('.').map_or("", |(hub, _)| hub)
}

/// Every connection this process owns, under ONE lock.
///
/// One `Mutex` over one struct, not a lock per map: a fan-out walking the groups while a
/// disconnect edits the per-player index is a real inversion, and three independent locks
/// would make the order in which they are taken the thing that decides whether it
/// deadlocks. Nothing here is ever held across an `.await` — a caller clones what it
/// needs out, drops the guard, then awaits.
pub(crate) struct PushHub {
    limits: PushLimits,
    pub(super) state: Mutex<HubState>,
    /// Woken every time a connection releases its slot, so [`PushHub::shutdown`] waits
    /// on the drain instead of polling for it.
    drained: tokio::sync::Notify,
    /// The per-client-IP invoke budget, shared by every connection from one IP.
    pub(super) invoke_limiter: Arc<httpmw::IpLimiter>,
    /// Each backplane producer's high-water `seq`. The map lock is held only to fetch, insert or
    /// evict; it never blocks on an entry lock (eviction only `try_lock`s an unshared entry).
    pub(super) origins: Mutex<HashMap<u64, Arc<Mutex<Origin>>>>,
}

/// One backplane producer's ordering state, see [`deliver_batch`](crate::push_ws::deliver_batch).
pub(crate) struct Origin {
    pub(super) hw: u64,
    pub(super) last_seen: tokio::time::Instant,
}

/// How long a producer may stay silent before a NEW producer's arrival evicts its entry.
/// A late batch is dispatched within about `EDGE_STREAM_GRACE` (30s) of a newer one from
/// the same producer, so an evicted entry can no longer let a late batch through.
pub(crate) const ORIGIN_IDLE_EVICT: Duration = Duration::from_secs(300);

pub(super) struct HubState {
    /// Set by [`PushHub::shutdown`]. Tested and the insert performed under the SAME
    /// guard in [`PushHub::accept`] — testing it separately would let an upgrade that
    /// passed the test register into an already-drained map and never be closed.
    pub(super) closing: bool,
    conns: HashMap<ConnId, Conn>,
    /// Connections per player in BIND order — [`PushHub::bind`] is the only writer, and
    /// it runs after the handshake, so this is not accept order: a socket that spent its
    /// whole handshake grace binds behind one that upgraded later and bound immediately.
    /// The cap evicts the front, i.e. the connection that has been a live PLAYER
    /// connection longest, which is the one this ordering is meant to name; an unbound
    /// socket carries no player identity and is bounded by the handshake grace instead.
    by_player: HashMap<String, VecDeque<ConnId>>,
    /// Live connections per client, keyed by `httpmw::bucket_key` (an IPv4 address, or an
    /// IPv6 /64), the key the request limiters use.
    pub(super) per_ip: HashMap<IpAddr, usize>,
    /// Group membership, filled by the hub's join/leave verbs. Cleared per connection
    /// here because membership dies with the connection.
    pub(super) groups: HashMap<String, HashSet<ConnId>>,
}

impl HubState {
    /// Every queue `target` names, cloned out so the caller can drop the registry guard
    /// before it writes to any of them.
    ///
    /// `All` means every BOUND connection, not every socket: a connection that has not
    /// finished its handshake has no identity to address, must not learn who else is
    /// online, and its task treats a queued frame as a routing defect
    /// ([`handshake`](crate::push_ws::handshake)'s queue branch).
    fn resolve(&self, target: &Target) -> Vec<Arc<ConnQueue>> {
        match target {
            Target::Player(player) => self
                .by_player
                .get(player)
                .map(|ids| ids.iter().filter_map(|id| self.addressable(id)).collect())
                .unwrap_or_default(),
            Target::Group(name) => self
                .groups
                .get(name)
                .map(|ids| ids.iter().filter_map(|id| self.addressable(id)).collect())
                .unwrap_or_default(),
            Target::All => self
                .conns
                .values()
                .filter(|conn| conn.player.is_some())
                .map(|conn| conn.queue.clone())
                .collect(),
        }
    }

    fn addressable(&self, id: &ConnId) -> Option<Arc<ConnQueue>> {
        let conn = self.conns.get(id)?;
        conn.player.as_ref()?;
        Some(conn.queue.clone())
    }
}

struct Conn {
    /// `None` until the handshake binds an identity to the socket.
    player: Option<String>,
    queue: Arc<ConnQueue>,
    /// Set by the connection task before it does anything else, so a shutdown can force
    /// down a task that will not observe its queue.
    abort: Option<AbortHandle>,
    groups: HashSet<String>,
}

/// What [`PushHub::bind`] observed, for the caller to act on once the registry guard is
/// released.
pub(crate) struct Bound {
    /// This is the player's FIRST bound connection on this front — the offline→online
    /// transition a presence announcement reports.
    pub(super) first: bool,
    /// The connection the per-player cap evicted, to be closed by the caller.
    pub(super) evicted: Option<Arc<ConnQueue>>,
}

/// Why an upgrade was refused before it happened.
pub(crate) enum AcceptError {
    Closing,
    Full,
    IpFull,
}

impl PushHub {
    pub(crate) fn new(limits: PushLimits) -> PushHub {
        let invoke_limiter = httpmw::IpLimiter::new(
            "push_invoke",
            f64::from(limits.invoke_ip_rps),
            limits.invoke_ip_burst,
        );
        PushHub {
            invoke_limiter,
            limits,
            state: Mutex::new(HubState {
                closing: false,
                conns: HashMap::new(),
                by_player: HashMap::new(),
                per_ip: HashMap::new(),
                groups: HashMap::new(),
            }),
            drained: tokio::sync::Notify::new(),
            origins: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn limits(&self) -> &PushLimits {
        &self.limits
    }

    /// Starts reaping idle per-IP invoke buckets; without it the limiter refuses every new
    /// IP once its visitor table is full. The caller owns (and aborts) the task.
    pub(crate) fn spawn_invoke_limiter_eviction(&self) -> tokio::task::JoinHandle<()> {
        self.invoke_limiter.spawn_eviction_task()
    }

    /// Takes a connection slot for `ip` and mints its [`ConnId`]. The returned [`Slot`]
    /// owns the release path: dropping it — on a completed connection, a failed upgrade,
    /// or a panicking task — frees the aggregate counters and removes the connection
    /// from every index.
    pub(crate) fn accept(self: &Arc<Self>, ip: IpAddr) -> Result<(Slot, mpsc::Receiver<()>), AcceptError> {
        let (queue, wake) = ConnQueue::new(self.limits.queue_depth);
        let id = ConnId::mint();
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.closing {
                return Err(AcceptError::Closing);
            }
            if state.conns.len() >= self.limits.max_connections {
                return Err(AcceptError::Full);
            }
            let per_ip = state.per_ip.entry(httpmw::bucket_key(ip)).or_insert(0);
            if *per_ip >= self.limits.max_per_ip {
                return Err(AcceptError::IpFull);
            }
            *per_ip += 1;
            state.conns.insert(
                id,
                Conn {
                    player: None,
                    queue: queue.clone(),
                    abort: None,
                    groups: HashSet::new(),
                },
            );
        }
        Ok((
            Slot {
                hub: self.clone(),
                id,
                ip,
                queue,
            },
            wake,
        ))
    }

    pub(crate) fn attach_abort(&self, id: ConnId, abort: AbortHandle) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(conn) = state.conns.get_mut(&id) {
            conn.abort = Some(abort);
        }
    }

    /// Binds a verified player to an accepted connection, enforcing the per-player cap by
    /// evicting the longest-bound one (see [`HubState::by_player`] on why that is not the
    /// same as the earliest-accepted one). Everything the caller must act on happens AFTER
    /// the guard is dropped, so [`Bound`] carries it out rather than this doing it here.
    pub(crate) fn bind(&self, id: ConnId, player: &str) -> Option<Bound> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        {
            // A `None` here means the slot was released underneath us; the task is about
            // to end anyway, so there is nothing to bind and nothing to evict.
            let conn = state.conns.get_mut(&id)?;
            conn.player = Some(player.to_string());
        }
        let ids = state.by_player.entry(player.to_string()).or_default();
        ids.push_back(id);
        let first = ids.len() == 1;
        let over_cap = ids.len() > self.limits.max_per_player;
        let evicted_id = if over_cap { ids.pop_front() } else { None };
        let evicted =
            evicted_id.and_then(|id| state.conns.get(&id).map(|conn| conn.queue.clone()));
        Some(Bound { first, evicted })
    }

    /// Adds `id` to group `name`, refusing an over-long name and a connection already
    /// holding [`MAX_GROUPS_PER_CONN`] groups. Idempotent: re-joining a group the
    /// connection already holds succeeds and consumes no further quota.
    ///
    /// A join is deliberately NOT permission-checked — see [`ClientFrame::Join`](crate::push_ws::frame::ClientFrame::Join).
    pub(crate) fn join(&self, id: ConnId, name: &str) -> bool {
        if name.is_empty() || name.len() > MAX_GROUP_NAME_BYTES {
            return false;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = state.conns.get_mut(&id) else {
            return false;
        };
        if !conn.groups.contains(name) && conn.groups.len() >= MAX_GROUPS_PER_CONN {
            return false;
        }
        conn.groups.insert(name.to_string());
        state.groups.entry(name.to_string()).or_default().insert(id);
        true
    }

    /// Whether a group name of `len` bytes is refused by the real [`PushHub::join`], over a
    /// hub with one accepted connection — the executable body of the conformance gate's
    /// input-byte-cap case for [`MAX_GROUP_NAME_BYTES`].
    pub(crate) fn conformance_group_name_rejected(len: usize) -> bool {
        let hub = Arc::new(PushHub::new(PushLimits::default()));
        let (slot, _wake) = hub
            .accept(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .unwrap_or_else(|_| panic!("a fresh hub accepts its first connection"));
        !hub.join(slot.id, &"g".repeat(len))
    }

    /// Whether an `invoke` frame whose method is `len` bytes is refused by the real
    /// [`parse_invoke`] — the executable body of the conformance gate's input-byte-cap case
    /// for [`MAX_INVOKE_METHOD_BYTES`](crate::push_ws::MAX_INVOKE_METHOD_BYTES).
    pub(crate) fn conformance_invoke_method_rejected(len: usize) -> bool {
        let frame = serde_json::json!({
            "type": "invoke",
            "id": 1,
            "method": "m".repeat(len),
            "payload": {},
        });
        parse_invoke(frame.to_string().as_bytes()).is_err()
    }

    /// Removes `id` from group `name`. `false` when it was not a member — the client's
    /// view of its own membership is advisory, so this is not an error.
    pub(crate) fn leave(&self, id: ConnId, name: &str) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = state.conns.get_mut(&id) else {
            return false;
        };
        if !conn.groups.remove(name) {
            return false;
        }
        if let Some(members) = state.groups.get_mut(name) {
            members.remove(&id);
            if members.is_empty() {
                state.groups.remove(name);
            }
        }
        true
    }

    /// Resolves `target` against this process's connections and enqueues `msg` to each,
    /// answering how many accepted it.
    ///
    /// The registry guard covers the resolution ONLY: the addressed queues are cloned out
    /// and the guard dropped before anything is enqueued, so this never awaits and cannot
    /// deadlock against a connection task editing the registry. That is the whole reason
    /// `push::Sink::send` is synchronous — a caller may be a durable-event handler holding
    /// its delivery transaction's connection.
    ///
    /// What that caller pays is bounded in BOTH dimensions: one frame allocation per call
    /// regardless of fan-out (each queue holds a shared handle), and a payload over
    /// [`MAX_PAYLOAD_BYTES`] delivered to nobody and counted — the `0` it then answers is
    /// a drop, not an empty target set.
    pub(crate) fn deliver(&self, target: &Target, msg: &Message) -> usize {
        if msg.payload.len() > MAX_PAYLOAD_BYTES {
            OVERSIZE.record("payload over the outbound cap");
            return 0;
        }
        let hub = hub_of(&msg.topic);
        let frame: Arc<str> = Arc::from(
            serde_json::to_string(&ServerFrame::Message {
                hub,
                topic: &msg.topic,
                payload: base64::engine::general_purpose::STANDARD.encode(&msg.payload),
            })
            .expect("message frame serialization cannot fail"),
        );
        let queues = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.resolve(target)
        };
        // `frame.clone()` is a refcount bump: the bytes are allocated ONCE per call, not
        // once per addressed connection.
        queues.into_iter().filter(|queue| queue.push(hub, frame.clone())).count()
    }

    /// Broadcasts one presence transition to every bound connection.
    ///
    /// The ONE gate on [`PushLimits::presence`], so neither emission site can be enabled
    /// without the other. `Target::All` because this front has no friends graph to narrow
    /// the audience with: with one, presence would address a group.
    ///
    /// MUST be called with no registry guard held — it takes the same non-reentrant lock.
    /// A caller must also have DECIDED the transition under the guard that performed the
    /// mutation ([`PushHub::bind`] for online, [`Slot::drop`] for offline); re-reading the
    /// registry here to decide would let a reconnect land in between and latch a stale
    /// verdict.
    pub(crate) fn announce(&self, player: &str, online: bool) {
        if !self.limits.presence {
            return;
        }
        // A stopping front announces nothing: every queue already carries its close, so
        // each departing connection would walk every other one to deliver zero frames.
        if self.state.lock().unwrap_or_else(|e| e.into_inner()).closing {
            return;
        }
        let payload = serde_json::to_vec(&Presence { player_id: player, online })
            .expect("presence payload serialization cannot fail");
        self.deliver(&Target::All, &Message::new(PRESENCE_TOPIC, payload));
    }

    /// Signals every live connection to close, waits (bounded) for their tasks to write
    /// it, then aborts whatever is left.
    ///
    /// The wait is on the registry draining rather than on task handles: a connection
    /// removes itself through its [`Slot`] guard on EVERY exit path, so an empty registry
    /// is the honest "everyone is gone" signal, and a task that ignores its queue is
    /// covered by the abort.
    ///
    /// The abort handles are collected AFTER the grace, not before it. A connection
    /// accepted just before this runs attaches its handle from its own task, which may not
    /// have been scheduled yet when the flag is set — snapshotting the handles up front
    /// would leave exactly that connection in nobody's list, and a peer that stopped
    /// reading would then keep the task (and the socket) alive past module stop.
    pub(crate) async fn shutdown(&self) {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closing = true;
            for conn in state.conns.values() {
                conn.queue.close(CloseCode::Shutdown);
            }
        }
        let deadline = tokio::time::Instant::now() + PUSH_STOP_GRACE;
        loop {
            // `enable()` performs the registration a bare `notified()` only does on its
            // FIRST POLL: without it, a last `Slot::drop` landing between the check below
            // and the await would notify nobody and this would burn the whole grace.
            let drained = self.drained.notified();
            tokio::pin!(drained);
            drained.as_mut().enable();
            if self.live() == 0 {
                return;
            }
            if tokio::time::timeout_at(deadline, drained).await.is_err() {
                break;
            }
        }
        let aborts: Vec<AbortHandle> = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.conns.values().filter_map(|c| c.abort.clone()).collect()
        };
        for abort in aborts {
            abort.abort();
        }
    }

    pub(crate) fn live(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).conns.len()
    }
}

/// One connection's slot in the registry: the ONE release path for the aggregate
/// counters and every index entry. Held by the connection task (and by the upgrade
/// callback until it runs), so a task that panics, is aborted, or never upgrades at all
/// still frees what it took.
pub(crate) struct Slot {
    pub(super) hub: Arc<PushHub>,
    pub(super) id: ConnId,
    pub(super) ip: IpAddr,
    pub(super) queue: Arc<ConnQueue>,
}

impl Drop for Slot {
    fn drop(&mut self) {
        // The removal DECIDES the online→offline transition, under the same guard that
        // performs it: exactly one removal can empty a player's deque. Deciding afterwards
        // — by re-reading the registry — would let the player's reconnect bind in between,
        // announce itself online, and then be overwritten by this connection's stale
        // offline, latching "offline" on a player who is connected.
        let departed = {
            let mut state = self.hub.state.lock().unwrap_or_else(|e| e.into_inner());
            let key = httpmw::bucket_key(self.ip);
            if let Some(count) = state.per_ip.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    state.per_ip.remove(&key);
                }
            }
            let mut departed = None;
            if let Some(conn) = state.conns.remove(&self.id) {
                if let Some(player) = conn.player {
                    if let Some(ids) = state.by_player.get_mut(&player) {
                        ids.retain(|id| *id != self.id);
                        if ids.is_empty() {
                            state.by_player.remove(&player);
                            departed = Some(player);
                        }
                    }
                }
                for name in conn.groups {
                    if let Some(members) = state.groups.get_mut(&name) {
                        members.remove(&self.id);
                        if members.is_empty() {
                            state.groups.remove(&name);
                        }
                    }
                }
            }
            departed
        };
        // Unconditional: `shutdown` waits on this, so an exit path that skipped it would
        // make the stop grace elapse in full.
        self.hub.drained.notify_waiters();
        // Announced from the release path, not from the connection task, so a connection
        // that was aborted or panicked still reports its player's departure.
        if let Some(player) = departed {
            self.hub.announce(&player, false);
        }
    }
}

impl PushHub {
    /// The ordering entry for `producer`, inserted on first sight. Inserting is also when
    /// entries idle past [`ORIGIN_IDLE_EVICT`] are evicted, so the map is bounded by the
    /// producers seen in that window.
    pub(crate) fn origin(&self, producer: u64) -> Arc<Mutex<Origin>> {
        let mut origins = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(origin) = origins.get(&producer) {
            return origin.clone();
        }
        let now = tokio::time::Instant::now();
        let fresh = |seen: tokio::time::Instant| {
            now.saturating_duration_since(seen) <= ORIGIN_IDLE_EVICT
        };
        origins.retain(|_, origin| {
            // A clone exists only while a delivery holds it, and clones are made under this
            // map lock, so an entry with no clone is not mid-delivery and cannot become so
            // while it is being evicted — and its lock is free.
            if Arc::strong_count(origin) > 1 {
                return true;
            }
            match origin.try_lock() {
                Ok(o) => fresh(o.last_seen),
                Err(std::sync::TryLockError::Poisoned(e)) => fresh(e.into_inner().last_seen),
                Err(std::sync::TryLockError::WouldBlock) => true,
            }
        });
        let origin = Arc::new(Mutex::new(Origin {
            hw: 0,
            last_seen: now,
        }));
        origins.insert(producer, origin.clone());
        origin
    }
}
