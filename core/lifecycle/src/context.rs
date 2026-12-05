use std::any::Any;
use std::sync::{Arc, Mutex};

use axum::Router;
use bus::Bus;
use contrib::{Slot, Slots};
use invalidation::Invalidation;
use pgpipe::Pipe;
use push::Push;
use registry::Registry;
use sqlx::PgPool;

/// The slice of the core handed to each module. It exposes only primitives: the
/// event bus, the service registry, the contribution slots, an HTTP route handle,
/// the shared DB pool and (via `tracing`) logging.
///
/// Everything is behind `Arc`/`Mutex` so the SAME `&Context` can be shared across
/// every module's `register`/`init` (which take `&self`), matching Go's shared
/// `*Context` pointer. A module clones the `Arc<Bus>`/`Arc<Registry>` handles it
/// needs onto itself during wiring for later use in `start`.
pub struct Context {
    bus: Arc<Bus>,
    registry: Arc<Registry>,
    slots: Arc<Slots>,
    /// The accumulating axum router. **Choice:** a `Mutex<Router>` that modules
    /// merge into (over a route-contribution `contrib` slot) because axum's own
    /// `Router::merge` already IS the compose-many-into-one primitive — mounting a
    /// module's sub-router is one `merge`, and the app runner (Step 3) takes the
    /// finished `Router` to serve. A slot of boxed route closures would re-invent
    /// merge with less type safety.
    router: Mutex<Router>,
    /// The shared Postgres pool. OFFERED, not mandated: a module may use it (owning
    /// its own schema) or ignore it. `None` in unit tests — the lifecycle core
    /// never requires a live DB.
    db: Option<PgPool>,
    /// The pipelined Postgres handle, beside `db` in every DB-backed process.
    pipe: Option<Pipe>,
    /// The broadcast cache-invalidation registration handle. Always present (like the
    /// bus): a module registers a refresh callback during `init` topology-blind, and a
    /// DB-less process's handle simply has no plane draining it (and hosts no caches).
    /// `app::run` swaps in the plane-backed handle via [`Context::with_invalidation`]
    /// for a DB-backed process; the default is a standalone one nothing drains.
    invalidation: Arc<Invalidation>,
    /// The server→client push handle. Always present, like the bus and the
    /// invalidation handle, so a producer is topology-blind: it addresses a
    /// `push::Target` and never learns whether the sockets live in this process. The
    /// sink behind it is installed once by `app::run` after the module build (a
    /// module contributes it to `push::SINK_SLOT` during `init`, so it cannot exist
    /// earlier); a process that installs none answers `push::Error::NoSink`.
    push: Arc<Push>,
}

impl Context {
    /// A DB-less context (unit tests, or a process with no persistence).
    pub fn new() -> Self {
        Context {
            bus: Arc::new(Bus::new()),
            registry: Arc::new(Registry::new()),
            slots: Arc::new(Slots::new()),
            router: Mutex::new(Router::new()),
            db: None,
            pipe: None,
            invalidation: Arc::new(Invalidation::new()),
            push: Arc::new(Push::new()),
        }
    }

    /// A context backed by a live pool.
    pub fn with_db(db: PgPool) -> Self {
        Context {
            db: Some(db),
            ..Context::new()
        }
    }

    /// A context backed by a live pool AND a durable-events transport, injected
    /// at construction so every module's `on_tx`/`emit_tx` finds the plane live
    /// (there is no later installer). This is the shape `app::run` builds for
    /// every DB-backed process (DB ⇒ plane); [`Context::new`]/[`Context::with_db`]
    /// stay plane-less for unit tests and DB-less processes.
    pub fn with_db_and_transport(db: PgPool, transport: Arc<dyn bus::Transport>) -> Self {
        Context {
            bus: Arc::new(Bus::with_transport(transport)),
            db: Some(db),
            ..Context::new()
        }
    }

    /// Replaces the invalidation handle with a plane-backed one (app-owned, for a
    /// DB-backed process). Consuming builder used by `app::run` right after
    /// [`Context::with_db_and_transport`]; a module's wiring-time `register` then records
    /// onto the plane.
    pub fn with_invalidation(mut self, invalidation: Arc<Invalidation>) -> Self {
        self.invalidation = invalidation;
        self
    }

    /// Adds the pipelined Postgres handle (app-owned, for a DB-backed process).
    pub fn with_pipe(mut self, pipe: Pipe) -> Self {
        self.pipe = Some(pipe);
        self
    }

    pub fn bus(&self) -> &Arc<Bus> {
        &self.bus
    }

    /// The broadcast cache-invalidation handle: a cache consumer registers its
    /// authoritative refresh callback here during `init` (see `core/invalidation`).
    pub fn invalidation(&self) -> &Arc<Invalidation> {
        &self.invalidation
    }

    /// The server→client push handle: a producer calls `send` here; whether that
    /// resolves against local sockets or a backplane is the installed sink's business.
    pub fn push(&self) -> &Arc<Push> {
        &self.push
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    pub fn slots(&self) -> &Arc<Slots> {
        &self.slots
    }

    /// The shared pool, or `None` if this process has no persistence.
    pub fn db(&self) -> Option<&PgPool> {
        self.db.as_ref()
    }

    /// The pipelined Postgres handle, or `None` if this process has no persistence.
    pub fn pipe(&self) -> Option<&Pipe> {
        self.pipe.as_ref()
    }

    /// Forwards to the slot registry: adds a value to a typed slot. Unlike a
    /// service (one per name), a slot collects MANY contributors.
    pub fn contribute<T: Any + Send + Sync>(&self, slot: Slot<T>, v: T) {
        self.slots.contribute(slot, v);
    }

    /// Forwards to the slot registry: everything contributed to a typed slot, in
    /// registration order. Read lazily, after all modules have wired up.
    pub fn contributions<T: Clone + Send + Sync + 'static>(&self, slot: Slot<T>) -> Vec<T> {
        self.slots.contributions(slot)
    }

    /// Merges a module's routes into the shared router. `Router::merge` consumes
    /// both sides, so we take-and-replace under the lock.
    pub fn mount(&self, routes: Router) {
        let mut guard = self.router.lock().unwrap();
        let current = std::mem::take(&mut *guard);
        *guard = current.merge(routes);
    }

    /// Takes the accumulated router for serving (leaves an empty one behind). The
    /// app runner (Step 3) calls this once, after `build`.
    pub fn take_router(&self) -> Router {
        std::mem::take(&mut *self.router.lock().unwrap())
    }
}

impl Default for Context {
    fn default() -> Self {
        Context::new()
    }
}
