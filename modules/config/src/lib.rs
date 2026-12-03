//! `config` — a central, DB-backed configuration store with live reload (port of
//! Go's `modules/config`). Namespaced `key=value` settings live in schema `config`;
//! any module reads them via the provided [`configapi::Config`] capability
//! (`get_string`/`get_bool`/`get_int`/`get` with a code-default fallback), and edits
//! (a service write or raw `psql`) propagate to every reader through the
//! `config.settings` write trigger. Secrets stay in env; only non-secret operational
//! knobs go here.
//!
//! ## Two triggers, two planes, monotonic revision
//! Every INSERT/UPDATE on `config.settings` first fires a BEFORE ROW trigger that bumps
//! the monotonic `config.revision` singleton and stamps the new value into the row's own
//! `revision` column (and sets `updated_at = now()`), so each row records the global
//! revision of the write that last wrote it; writers never supply either column. Every
//! INSERT/UPDATE/DELETE then fires ONE AFTER ROW trigger that, in the writing
//! transaction and in this order: (a) takes the revision (the row's stamp; a DELETE
//! bumps `config.revision` itself), (b) `pg_notify`s the `config_changed` channel,
//! (c) appends a durable `config.changed` event via the plane-owned
//! `asyncevents.append_event` (config DDL NEVER touches the plane's tables — only that
//! function). A raw `psql` write and a service `set` therefore stamp, audit and
//! invalidate identically — the AFTER trigger is the single emission path, so there is
//! no producer-side double-emit to dedup.
//!
//! Cache freshness rides the BROADCAST invalidation plane, not the durable event:
//! the local [`Service`] (and, in a split, the remote `configrpc::CachedConfig`)
//! registers an authoritative-refresh callback on the `config_changed` channel. The
//! callback re-reads the whole snapshot and swaps it atomically, applying only a
//! revision strictly newer than the one held — so a stale or duplicate NOTIFY is a
//! no-op. The durable `config.changed` event now exists purely for audit and any
//! future durable projection.
//!
//! An impl crate: NO other module imports it. Consumers depend on `configapi` (the
//! reader trait, resolved via `registry::key("config", "reader")`) and
//! `configevents` (the `config.changed` event) — never on this crate.


use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};

use lifecycle::{Context, Ddl, Module};
use sqlx::{PgConnection, PgPool};

mod admin;
pub mod conformance;
mod store;

/// Fallback DSN — same default as the shared pool. Test-only now that the module owns
/// no listener connection (the lazy-pool unit tests never issue a query).
#[cfg(test)]
const DEFAULT_DSN: &str =
    "postgres://gamebackend:gamebackend@localhost:5432/gamebackend?sslmode=disable";

/// The broadcast-invalidation channel the `config.settings` write trigger `pg_notify`s
/// and every config cache LISTENs on for its authoritative refresh.
const NOTIFY_CHANNEL: &str = "config_changed";

/// This module's OWN schema, tables, revision seed and trigger functions, nothing else —
/// full logical isolation (#10). Idempotent; [`SETTINGS_STAMP_TRIGGER_DDL`] and
/// [`SETTINGS_NOTIFY_TRIGGER_DDL`] attach the functions to `config.settings`.
///
/// `config.revision` is a monotonic singleton (one row, `revision` bigint). It seeds at
/// 0; the first mutation yields revision 1 (real revisions are ≥ 1, so a cache
/// initialised to -1 always applies its first load).
///
/// `config.settings.revision` is the global revision of the write that last wrote the
/// row. The `BEFORE INSERT OR UPDATE` trigger (`config.stamp_revision`) locks and
/// increments `config.revision` once PER ROW and writes the result into
/// `NEW.revision`, and sets `NEW.updated_at = now()`; a writer never supplies either
/// (a value it does supply is overwritten). It must be a BEFORE trigger: an AFTER
/// trigger cannot change the row, and AFTER ROW triggers run at the end of the
/// statement, so a "bump once in AFTER" scheme would give every row of a multi-row
/// statement the same revision.
///
/// The `AFTER INSERT OR UPDATE OR DELETE` trigger (`config.notify_changed`) is the
/// single source of change propagation: for ANY writer — this service's `set`, another
/// service's, or a raw `psql` write — it branches on `TG_OP` (a DELETE reads `OLD`, not
/// `NEW`) and, in the writing transaction, IN ORDER (a) takes the revision —
/// `NEW.revision` for an INSERT/UPDATE, its own lock + increment of `config.revision`
/// for a DELETE (no BEFORE stamp runs on a DELETE), (b) `pg_notify`s `config_changed`
/// with the operation/namespace/key/revision payload, and (c) appends the durable
/// `config.changed` event via the plane-owned `asyncevents.append_event` — the ONLY
/// `asyncevents` object config's DDL references (it never touches the plane's tables).
/// `RETURN NULL` is correct for an AFTER trigger. `value` is `null` on a DELETE. Each
/// row mutation emits exactly once, with the revision the row carries.
///
/// The same trigger appends one `config.setting_history` row per mutation, with that revision,
/// the operation, the new value (`NULL` on a DELETE) and the writer: the `config.writer`
/// setting the module's writers set for their own statement ([`SET_WRITER`]), else the
/// session's database role. It then deletes the key's rows beyond the newest
/// [`store::MAX_REVISIONS`] (by `revision`), so a key's history is bounded.
///
/// Gaps in the global sequence are expected; readers rely only on strict increase. An
/// `INSERT … ON CONFLICT DO UPDATE` that hits the conflict fires BEFORE INSERT (one
/// bump, discarded) and then BEFORE UPDATE (the stamped bump) but only the AFTER UPDATE
/// trigger; an `INSERT … ON CONFLICT DO NOTHING` on an existing key bumps once and
/// writes and emits nothing.
///
/// Lock order: a single-row write takes the `config.settings` row lock BEFORE the
/// `config.revision` row lock. A plain UPDATE or DELETE locks the row before its triggers
/// run. An INSERT runs BEFORE INSERT ahead of the conflict check, so an `ON CONFLICT DO
/// UPDATE` would lock the conflicting row only after the bump; the stamp trigger
/// therefore locks an existing row with the same key (`FOR UPDATE`) before it bumps.
/// Without that, an upsert of an existing key and a concurrent UPDATE or DELETE of it
/// each hold the lock the other waits for. The revision lock is held to commit, so a
/// statement or transaction that already wrote one row takes the next row's lock AFTER
/// the revision lock: two concurrent multi-row statements, or multi-statement `set_tx`
/// batches, that write overlapping existing rows can still deadlock (Postgres aborts
/// one).
///
/// Rollout of a column change here is `DROP SCHEMA config CASCADE` and a fresh boot:
/// `CREATE TABLE IF NOT EXISTS` keeps an existing older table as it is (one without the
/// `revision` column then fails its first write in the stamp trigger). No migration
/// bridge.
const SCHEMA_TEMPLATE_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS config;
CREATE TABLE IF NOT EXISTS config.settings (
	namespace  text NOT NULL,
	key        text NOT NULL,
	value      text NOT NULL,
	revision   bigint NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now(),
	PRIMARY KEY (namespace, key)
);
CREATE TABLE IF NOT EXISTS config.revision (
	singleton bool   PRIMARY KEY DEFAULT true CHECK (singleton),
	revision  bigint NOT NULL DEFAULT 0
);
INSERT INTO config.revision (singleton, revision) VALUES (true, 0)
	ON CONFLICT (singleton) DO NOTHING;
CREATE TABLE IF NOT EXISTS config.setting_history (
	namespace text        NOT NULL,
	key       text        NOT NULL,
	revision  bigint      NOT NULL,
	value     text,
	operation text        NOT NULL CHECK (operation IN ('insert', 'update', 'delete')),
	by        text        NOT NULL,
	at        timestamptz NOT NULL DEFAULT now(),
	PRIMARY KEY (namespace, key, revision)
);
CREATE OR REPLACE FUNCTION config.stamp_revision() RETURNS trigger
	LANGUAGE plpgsql AS $$
DECLARE
	_rev bigint;
BEGIN
	-- Row lock before revision lock (the lock order above): an INSERT locks an existing
	-- row with its key first, since ON CONFLICT DO UPDATE locks it only after this bump.
	IF TG_OP = 'INSERT' THEN
		PERFORM 1 FROM config.settings
			WHERE namespace = NEW.namespace AND key = NEW.key
			FOR UPDATE;
	END IF;
	-- One lock + increment of the monotonic revision PER ROW (serialises writers).
	UPDATE config.revision SET revision = revision + 1 WHERE singleton
		RETURNING revision INTO _rev;
	NEW.revision := _rev;
	NEW.updated_at := now();
	RETURN NEW;
END;
$$;
CREATE OR REPLACE FUNCTION config.notify_changed() RETURNS trigger
	LANGUAGE plpgsql AS $$
DECLARE
	_ns      text;
	_key     text;
	_value   text;
	_op      text;
	_rev     bigint;
	_by      text;
	_payload jsonb;
BEGIN
	IF TG_OP = 'DELETE' THEN
		_ns := OLD.namespace; _key := OLD.key; _value := NULL; _op := 'delete';
		-- (a) a DELETE has no BEFORE stamp: lock + increment the revision here.
		UPDATE config.revision SET revision = revision + 1 WHERE singleton
			RETURNING revision INTO _rev;
	ELSIF TG_OP = 'UPDATE' THEN
		_ns := NEW.namespace; _key := NEW.key; _value := NEW.value; _op := 'update';
		_rev := NEW.revision; -- (a) the BEFORE trigger's stamp
	ELSE
		_ns := NEW.namespace; _key := NEW.key; _value := NEW.value; _op := 'insert';
		_rev := NEW.revision; -- (a) the BEFORE trigger's stamp
	END IF;

	-- The module's writers set config.writer for their statement; any other writer is its role.
	_by := coalesce(nullif(current_setting('config.writer', true), ''), session_user);
	INSERT INTO config.setting_history (namespace, key, revision, value, operation, by)
		VALUES (_ns, _key, _rev, _value, _op, _by);
	-- Keep only the newest @MAX_REVISIONS@ rows of this key (a delete entry counts like any
	-- other): the panel draws no more, and nothing else reads older ones.
	DELETE FROM config.setting_history
		WHERE namespace = _ns AND key = _key
		AND revision < (SELECT revision FROM config.setting_history
			WHERE namespace = _ns AND key = _key
			ORDER BY revision DESC OFFSET @MAX_REVISIONS@ - 1 LIMIT 1);

	_payload := jsonb_build_object(
		'namespace', _ns,
		'key',       _key,
		'value',     _value,   -- to_jsonb(NULL) => JSON null (a DELETE carries no value)
		'operation', _op,
		'revision',  _rev
	);

	-- (b) broadcast-invalidation NOTIFY (every config cache refreshes on this). Value-
	-- less by design: the invalidation callback is a zero-arg closure that re-reads the
	-- whole snapshot and never reads the NOTIFY payload, while pg_notify hard-caps its
	-- payload at 8000 bytes — including `value` here would abort the writing tx on any
	-- large config value for a payload nothing consumes.
	PERFORM pg_notify('config_changed', jsonb_build_object(
		'namespace', _ns, 'key', _key, 'operation', _op, 'revision', _rev)::text);

	-- (c) durable audit event via the plane-owned writer (the ONLY asyncevents object
	-- config touches — never the plane's tables directly).
	PERFORM asyncevents.append_event('config.changed', 1, _payload);

	RETURN NULL;
END;
$$;"#;

/// [`SCHEMA_TEMPLATE_DDL`] with the history bound filled in from [`store::MAX_REVISIONS`], the
/// one source of N, so the trigger's trim and the panel's read cannot drift. The trigger
/// function is `CREATE OR REPLACE`, so an existing database picks the trim up on boot.
static SCHEMA_DDL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    SCHEMA_TEMPLATE_DDL.replace("@MAX_REVISIONS@", &store::MAX_REVISIONS.to_string())
});

/// The writer [`Service::set`] and [`Service::set_tx`] record in `config.setting_history`.
pub(crate) const SYSTEM_WRITER: &str = "system";

/// A one-row FROM item that sets `config.writer` to `$4` for the statement's transaction,
/// before the statement writes its row and its triggers read the setting.
pub(crate) const SET_WRITER: &str = "(SELECT set_config('config.writer', $4::text, true)) AS writer";

static UPSERT_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "INSERT INTO config.settings (namespace, key, value) SELECT $1::text, $2::text, $3::text FROM {SET_WRITER} \
         ON CONFLICT (namespace, key) DO UPDATE SET value = excluded.value"
    )
});

/// The per-row revision stamp trigger [`SCHEMA_DDL`] describes.
const SETTINGS_STAMP_TRIGGER_DDL: &str = r#"
CREATE TRIGGER settings_stamp
	BEFORE INSERT OR UPDATE ON config.settings
	FOR EACH ROW EXECUTE FUNCTION config.stamp_revision();"#;

/// The emitting write trigger [`SCHEMA_DDL`] describes.
const SETTINGS_NOTIFY_TRIGGER_DDL: &str = r#"
CREATE TRIGGER settings_notify
	AFTER INSERT OR UPDATE OR DELETE ON config.settings
	FOR EACH ROW EXECUTE FUNCTION config.notify_changed();"#;

/// Seeds `config.changed`'s row in `asyncevents.history_contracts` — the retention
/// GC's per-`(topic, version)` policy source — by calling the plane-owned
/// `asyncevents.ensure_history_contract` function (never the plane's tables directly).
/// `config.changed` is emitted by the SQL trigger calling the plane-owned
/// `asyncevents.append_event` directly, bypassing both the native writer and the
/// typed-subscription reconcile paths that seed the row for every OTHER topic, so
/// nothing else ever seeds this row; without it retention's conservative "no row =
/// never GC" rule would keep this topic forever.
///
/// A plane-function call, NOT raw table access: archcheck (CLAUDE.md constraint 1)
/// forbids a module from taking a non-dev dependency on `asyncevents` — it is app-owned
/// infrastructure injected at `Context` construction, never a module capability — and
/// the plane owns its tables, exposing only this narrow function surface (the same
/// pattern the write trigger uses for `asyncevents.append_event`). The function's own
/// `ON CONFLICT ... DO NOTHING` + drift check RAISEs on a stored row with a DIFFERENT
/// policy (a topic's history promise is immutable), surfacing here as a query error.
async fn seed_history_contract(pool: &PgPool) -> anyhow::Result<()> {
    let contract = configevents::CHANGED.contract();
    let (policy, days): (&str, i32) = match contract.history {
        bus::HistoryPolicy::MinRetention { days } => {
            ("min_retention", i32::try_from(days).unwrap_or(i32::MAX))
        }
        bus::HistoryPolicy::KeepForever => ("keep_forever", 7),
    };
    let version = i32::try_from(contract.version)?;

    sqlx::query("SELECT asyncevents.ensure_history_contract($1, $2, $3, $4)")
        .bind(contract.topic)
        .bind(version)
        .bind(policy)
        .bind(days)
        .execute(pool)
        .await?;
    Ok(())
}

/// One persisted config row (`updated_at` is intentionally not carried — the getters
/// only need the value).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Setting {
    namespace: String,
    key: String,
    value: String,
}

/// The composite `(namespace, key)` map key backing the read cache.
type CacheKey = (String, String);

/// The atomically-swapped cache contents: the settings map plus the monotonic
/// `config.revision` they were read at. Held under ONE `RwLock` so a reader always sees
/// a coherent (revision, map) pair and the refresh's revision gate is race-free.
struct CacheState {
    /// The revision of the loaded snapshot; `-1` before the first load (real revisions
    /// are ≥ 0, and a mutation makes them ≥ 1, so the first refresh always applies).
    revision: i64,
    map: HashMap<CacheKey, String>,
}

impl CacheState {
    fn empty() -> CacheState {
        CacheState {
            revision: -1,
            map: HashMap::new(),
        }
    }
}

/// Validates a namespace/key: non-empty and `[a-z0-9_]` only. Restricting ids this
/// way makes the `:` separator unambiguous everywhere it appears — the `pg_notify`
/// payload (`namespace:key`). (Go's `identRe`.)
fn valid_ident(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Validates a `(namespace, key)` pair (both [`valid_ident`]), returning a descriptive
/// error naming the offending id. Shared by every write path — [`Service::set`] and
/// [`Service::set_tx`] — so they all reject the same ids identically.
fn validate_ident(ns: &str, key: &str) -> anyhow::Result<()> {
    if !valid_ident(ns) {
        anyhow::bail!("config: invalid namespace {ns:?} (must match ^[a-z0-9_]+$)");
    }
    if !valid_ident(key) {
        anyhow::bail!("config: invalid key {key:?} (must match ^[a-z0-9_]+$)");
    }
    Ok(())
}

// ============================================================================
// Service — the "config" capability: a read-mostly cache + a transactional Set.
// ============================================================================

/// The config service: a read-mostly in-memory cache of settings (kept fresh by the
/// listener) plus a validating [`Service::set`]. Readers get it as
/// `Arc<dyn configapi::Config>`; the concrete `set` is config-private, NOT on the reader
/// trait.
pub struct Service {
    pool: PgPool,
    cache: RwLock<CacheState>,
}

impl Service {
    fn new(pool: PgPool) -> Service {
        Service {
            pool,
            cache: RwLock::new(CacheState::empty()),
        }
    }

    /// Validates the ids, then upserts the row in a single autocommit statement. The
    /// `config.settings` triggers stamp the row's `revision` and `updated_at`, then
    /// `pg_notify` `config_changed`, append the durable event and the history row written
    /// by [`SYSTEM_WRITER`], in the statement's transaction. `set` does NOT
    /// touch the cache: the invalidation callback is the single refresh path, so a
    /// service write and an external `psql` edit are handled identically.
    pub async fn set(&self, ns: &str, key: &str, value: &str) -> anyhow::Result<()> {
        validate_ident(ns, key)?;
        sqlx::query(sqlx::AssertSqlSafe(UPSERT_SQL.as_str()))
            .bind(ns)
            .bind(key)
            .bind(value)
            .bind(SYSTEM_WRITER)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The transactional twin of [`Service::set`]: validates the ids (defense in depth)
    /// and runs the SAME upsert over a caller-supplied connection, so a caller can batch
    /// several settings into ONE transaction that commits (or rolls back) as a unit. The
    /// `config.settings` triggers are FOR EACH ROW, so each upsert still stamps its own
    /// revision + `pg_notify`s + appends its own durable `config.changed` event — all
    /// made visible atomically at commit.
    pub async fn set_tx(
        &self,
        conn: &mut PgConnection,
        ns: &str,
        key: &str,
        value: &str,
    ) -> anyhow::Result<()> {
        validate_ident(ns, key)?;
        sqlx::query(sqlx::AssertSqlSafe(UPSERT_SQL.as_str()))
            .bind(ns)
            .bind(key)
            .bind(value)
            .bind(SYSTEM_WRITER)
            .execute(&mut *conn)
            .await?;
        // `set_config(.., true)` lasts until the CALLER's transaction ends, so clear the label
        // here: a later plain write in the same transaction records its database role.
        sqlx::query("SELECT set_config('config.writer', '', true)")
            .execute(&mut *conn)
            .await?;
        Ok(())
    }

    /// Reads the whole store — the monotonic `config.revision` AND every setting — in
    /// ONE statement (a LEFT JOIN of the singleton revision row against settings), so
    /// the revision names exactly the setting set returned (never two READ COMMITTED
    /// reads that could straddle a concurrent write). With no settings the LEFT JOIN
    /// still yields one row carrying the revision and NULL setting columns.
    async fn load_snapshot(&self) -> anyhow::Result<(i64, Vec<Setting>)> {
        load_snapshot_from(&self.pool).await
    }

    /// Re-reads the authoritative store and applies it to the cache if newer — the
    /// invalidation callback's whole body. Building the map before taking the lock keeps
    /// the write critical section to the revision check + two moves.
    async fn refresh(&self) -> anyhow::Result<()> {
        let (revision, settings) = self.load_snapshot().await?;
        self.apply(revision, settings);
        Ok(())
    }

    /// Atomic revision-gated swap: replaces the cache only when `revision` is strictly
    /// newer than the one held, so a stale or duplicate NOTIFY (or a redundant boot
    /// refresh) is a no-op.
    fn apply(&self, revision: i64, settings: Vec<Setting>) {
        let mut map: HashMap<CacheKey, String> = HashMap::with_capacity(settings.len());
        for st in settings {
            map.insert((st.namespace, st.key), st.value);
        }
        let mut guard = self.cache.write().unwrap();
        if revision <= guard.revision {
            return;
        }
        guard.revision = revision;
        guard.map = map;
    }
}

/// Reads `(revision, settings)` from ONE statement over `pool`. A free function so the
/// `ConfigSnapshot` RPC (which reads the STORE, not a `Service` cache) shares it.
async fn load_snapshot_from(pool: &PgPool) -> anyhow::Result<(i64, Vec<Setting>)> {
    // (revision, namespace?, key?, value?) — the setting columns are NULL on the single
    // no-settings LEFT JOIN row.
    type SnapshotRow = (i64, Option<String>, Option<String>, Option<String>);
    let rows: Vec<SnapshotRow> = sqlx::query_as(
        "SELECT r.revision, s.namespace, s.key, s.value \
         FROM config.revision r LEFT JOIN config.settings s ON true",
    )
    .fetch_all(pool)
    .await?;
    // `config.revision` is a seeded singleton, so there is always ≥ 1 row; the revision
    // is identical on every row.
    let revision = rows.first().map(|r| r.0).unwrap_or(0);
    let settings = rows
        .into_iter()
        .filter_map(|(_, ns, key, value)| match (ns, key, value) {
            (Some(namespace), Some(key), Some(value)) => Some(Setting {
                namespace,
                key,
                value,
            }),
            _ => None, // the no-settings LEFT JOIN row (NULL setting columns)
        })
        .collect();
    Ok((revision, settings))
}

/// The read-side capability config exposes. All getters degrade to `default` on a
/// cache miss. `set` is deliberately absent (config-private).
impl configapi::Config for Service {
    fn get_string(&self, ns: &str, key: &str, default: &str) -> String {
        self.get(ns, key).unwrap_or_else(|| default.to_string())
    }

    fn get_bool(&self, ns: &str, key: &str, default: bool) -> bool {
        match self.get(ns, key) {
            Some(v) => v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on"),
            None => default,
        }
    }

    fn get_int(&self, ns: &str, key: &str, default: i64) -> i64 {
        match self.get(ns, key) {
            Some(v) => v.parse::<i64>().unwrap_or(default),
            None => default,
        }
    }

    fn get(&self, ns: &str, key: &str) -> Option<String> {
        self.cache
            .read()
            .unwrap()
            .map
            .get(&(ns.to_string(), key.to_string()))
            .cloned()
    }
}

/// The wire-only remoting capability (Step 5): a peer's `CachedConfig` calls this over
/// the internal edge to (re)build its cache. It reads the authoritative STORE (not the
/// in-memory cache) so a snapshot answered before the listener's first connect is
/// still correct.
#[async_trait::async_trait]
impl configapi::ConfigSnapshot for Service {
    /// Reads the authoritative STORE (revision + every setting) in one statement, so a
    /// peer's `CachedConfig` gets a consistent snapshot with the revision that names it —
    /// never a `Service` cache read (which may be empty before the first refresh).
    async fn snapshot(&self) -> Result<configapi::Snapshot, opsapi::Error> {
        let (revision, settings) = self
            .load_snapshot()
            .await
            .map_err(|e| opsapi::Error::internal(e.to_string()))?;
        Ok(configapi::Snapshot {
            revision,
            settings: settings
                .into_iter()
                .map(|s| configapi::Setting {
                    namespace: s.namespace,
                    key: s.key,
                    value: s.value,
                })
                .collect(),
        })
    }
}

// ============================================================================
// Module — the lifecycle wiring.
// ============================================================================

/// The config module. Holds the constructed service (shared between `register` and the
/// invalidation callback).
pub struct Config {
    svc: OnceLock<Arc<Service>>,
}

impl Default for Config {
    fn default() -> Self {
        Config::new()
    }
}

impl Config {
    pub fn new() -> Config {
        Config {
            svc: OnceLock::new(),
        }
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("config.register must run before init/start")
            .clone()
    }
}

#[async_trait::async_trait]
impl Module for Config {
    fn name(&self) -> &str {
        "config"
    }

    /// Phase 1, BEFORE any `init`: builds the service and offers it under the
    /// capability key `"config.reader"`, so a dependent's `require`/`try_require`
    /// resolves regardless of registration order. The cache is boot-loaded in `start`
    /// and kept fresh by the invalidation callback registered in `init`.
    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("config requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("config.register ran twice"))?;
        ctx.registry().provide::<dyn configapi::Config>(
            registry::key("config", "reader"),
            svc as Arc<dyn configapi::Config>,
        );
        Ok(())
    }

    /// Creates this module's own schema, THEN seeds `config.changed`'s row in
    /// `asyncevents.history_contracts` — the ONLY producer-side seed this topic gets:
    /// the write trigger emits via the plane-owned `asyncevents.append_event` SQL
    /// function directly (never the typed `enqueue_tx`/reconcile paths that seed the
    /// row for every OTHER topic), so without this call retention's conservative GC
    /// would never collect `config.changed` history. Runs after the plane's own
    /// migrate (structural in `app::run`, #8), so `asyncevents.history_contracts`
    /// already exists.
    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("config requires a DB pool"))?;
        Ddl::new(pool)
            .sql(&SCHEMA_DDL)
            .trigger("config.settings", "settings_stamp", SETTINGS_STAMP_TRIGGER_DDL)
            .trigger("config.settings", "settings_notify", SETTINGS_NOTIFY_TRIGGER_DDL)
            .run()
            .await?;
        seed_history_contract(pool).await?;
        Ok(())
    }

    /// Only wires up — no DB I/O (#8). Contributes the edge face and the admin provider, and
    /// registers the authoritative-refresh callback on the `config_changed` invalidation
    /// channel (REFRESH role only — the boot-fill stays in `start`).
    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        // Edge exposure, contributed UNCONDITIONALLY — topology-blind (Step 3 seam):
        // config's wire-only `ConfigSnapshot` face rides `edge::EDGE_SLOT`; `app::run`
        // installs it iff this process serves an internal edge (config-svc does; the
        // monolith never applies it). Own glue (rule 5): `configrpc` register_server.
        let snap = self.svc();
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                configrpc::config_snapshot_rpc::register_server(server, snap);
            }),
        );

        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::ConfigAdmin::new(self.svc().pool.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);

        // Broadcast-invalidation REFRESH: every committed `config_changed` NOTIFY (from
        // the trigger — a service write OR a raw psql edit) re-runs this authoritative
        // refresh, which re-reads the snapshot and swaps the cache if the revision is
        // newer. Wiring-only (no I/O now): the closure first runs when the invalidation
        // plane starts, after module `start`. This is the ONLY refresh path once booted;
        // the `start` boot-load is the initial fill.
        let refresh = self.svc();
        ctx.invalidation().register(NOTIFY_CHANNEL, "config", move || {
            let refresh = refresh.clone();
            async move { refresh.refresh().await }
        });
        Ok(())
    }

    /// Boot-fills the cache once, synchronously, so a co-hosted reader sees populated
    /// config as soon as config has started (the invalidation plane's first refresh runs
    /// only after every module start). A load failure fails startup loudly — config's
    /// boot guarantee. Ongoing freshness is the invalidation callback's job.
    ///
    /// No `stop` override: the cache is refreshed by the app-owned invalidation
    /// plane (which owns the LISTEN connection and its shutdown), so config
    /// spawns no task of its own to stop.
    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        self.svc().refresh().await?;
        Ok(())
    }
}

// ============================================================================
// Tests. Unit tests need no DB; integration tests target the local Postgres (the
// test DB) through `testdb`, which FAILS the run when it is unreachable. In-crate so
// they can drive the private `Service`/`load_snapshot`/`refresh` directly.
// ============================================================================
#[cfg(test)]
mod tests;
