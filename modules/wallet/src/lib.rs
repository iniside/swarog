//! `wallet` — owns virtual currency: the currency catalog, per-player balances and the
//! append-only ledger that is the authority for every movement.
//!
//! [`Service::apply_on`] is the single movement authority: it runs a whole movement on a
//! CALLER-OWNED connection and never touches transaction control, so a pool-owned
//! transaction and the event plane's handed delivery transaction share one implementation
//! instead of growing two ways to move money. The domain write and its durable
//! `wallet.changed` append commit together on that one connection — the event is durable
//! iff the ledger row is.

pub mod conformance;

mod admin;
mod projection;
mod service;
mod store;

#[allow(unused_imports)] // re-exported at crate root: `conformance` and `service` reach these via `crate::`
use service::*;
use store::*;

pub use service::Service;

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use configapi::Config;
use lifecycle::{Context, Ddl, Module};
use registry::key;
use walletapi::{Player, Wallet};

/// `balances_amount_check`'s lower bound makes "insufficient funds" a DB verdict rather
/// than a read-then-write race — the service never pre-checks a balance; its upper bound
/// (10^15, ~9000x below `i64::MAX` once a movement is capped at
/// `walletapi::MAX_MOVEMENT_AMOUNT`) keeps a `bigint` overflow — SQLSTATE 22003, which
/// nothing maps — unreachable, so a credit past the ceiling is the mapped 23514 instead.
///
/// The error mapping in `store.rs` is COUPLED TO THESE CONSTRAINT NAMES, and `CREATE
/// TABLE IF NOT EXISTS` never repairs a pre-existing table: a `wallet.balances` carrying
/// differently-named constraints turns every insufficient-funds into a 500. Renaming one
/// is a `DROP SCHEMA wallet CASCADE` + fresh boot, never an `ALTER`.
///
/// The three `currencies_*_len_check`s are `octet_length`, not `char_length`, because their
/// Rust twins are `str::len()` BYTE counts — a 20-character multibyte code is 40 octets.
/// Capping the CATALOG is what keeps a currency the catalog holds from failing the
/// contract's cap inside the movement authority; `display_name`/`kind`/`decimals` are
/// operator input, so the column CHECK is the class fail-safe.
///
/// The ledger orders by `seq`, not `at`: `now()` is `transaction_timestamp()`, fixed at
/// transaction start. The `bigserial` default is a placeholder — the real ordering value
/// is drawn in `Store::set_balance_after_tx`, under the balance row lock.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS wallet;

CREATE TABLE IF NOT EXISTS wallet.currencies (
	code         text CONSTRAINT currencies_pkey PRIMARY KEY
	             CONSTRAINT currencies_code_len_check
	             CHECK (octet_length(code) <= 32),
	display_name text        NOT NULL
	             CONSTRAINT currencies_display_name_len_check
	             CHECK (octet_length(display_name) <= 64),
	kind         text        NOT NULL DEFAULT 'soft'
	             CONSTRAINT currencies_kind_len_check
	             CHECK (octet_length(kind) <= 32),
	decimals     int         NOT NULL DEFAULT 0
	             CONSTRAINT currencies_decimals_range_check
	             CHECK (decimals >= 0 AND decimals <= 18),
	created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS wallet.balances (
	player_id  uuid NOT NULL,
	currency   text NOT NULL
	           CONSTRAINT balances_currency_fkey REFERENCES wallet.currencies(code),
	amount     bigint NOT NULL DEFAULT 0
	           CONSTRAINT balances_amount_check
	           CHECK (amount >= 0 AND amount <= 1000000000000000),
	updated_at timestamptz NOT NULL DEFAULT now(),
	PRIMARY KEY (player_id, currency)
);

CREATE TABLE IF NOT EXISTS wallet.ledger (
	seq             bigserial   NOT NULL,
	id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	idempotency_key text        NOT NULL,
	player_id       uuid        NOT NULL,
	currency        text        NOT NULL,
	delta           bigint      NOT NULL,
	balance_after   bigint      NOT NULL,
	reason          text        NOT NULL,
	at              timestamptz NOT NULL DEFAULT clock_timestamp(),
	UNIQUE (idempotency_key)
);

CREATE TABLE IF NOT EXISTS wallet.purged_players (
	player_id  uuid        PRIMARY KEY,
	handle     text        NOT NULL DEFAULT '',
	created_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);"#;

/// `(code, display_name, kind, decimals)`.
const DEV_SEED_CURRENCIES: &[(&str, &str, &str, i32)] = &[
    ("gold", "Gold", "soft", 0),
    ("gems", "Gems", "hard", 0),
];

pub(crate) fn internal<E: std::fmt::Display>(e: E) -> opsapi::Error {
    opsapi::Error::internal(e.to_string())
}

/// Unset is `false`: a seeded catalog is a dev artifact, so this is explicit-only and
/// fail-closed (the `APIKEYS_DEV_SEED` convention), never a default-ON convenience.
fn dev_seed_explicitly_on() -> bool {
    matches!(
        std::env::var("WALLET_DEV_SEED"),
        Ok(v) if v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("on")
    )
}

/// The currency the admin portal headlines (the player summary fact, the players-list
/// balance column and the dashboard spent tile) when the composition root names none:
/// the dev seed's hard currency.
pub const DEFAULT_HEADLINE_CURRENCY: &str = "gems";

pub struct WalletModule {
    svc: OnceLock<Arc<Service>>,
    /// The catalog code the admin portal headlines; see [`WalletModule::with_headline_currency`].
    headline_currency: String,
}

impl Default for WalletModule {
    fn default() -> Self {
        WalletModule::new()
    }
}

impl WalletModule {
    pub fn new() -> WalletModule {
        WalletModule {
            svc: OnceLock::new(),
            headline_currency: DEFAULT_HEADLINE_CURRENCY.to_string(),
        }
    }

    /// Names the catalog currency the admin portal headlines: the summary fact's
    /// "N <code>", the players-list column label and the spent tile's title. Config as code: a composition root sets it, every process hosting
    /// wallet must set the same value, and an empty or over-cap code fails `register`. The
    /// code need not be in the catalog: a missing row draws a 0 balance.
    pub fn with_headline_currency(mut self, code: impl Into<String>) -> WalletModule {
        self.headline_currency = code.into();
        self
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("wallet.register must run before init/migrate")
            .clone()
    }
}

#[async_trait]
impl Module for WalletModule {
    fn name(&self) -> &str {
        "wallet"
    }

    /// `config` (the starter grant's currency/amount knobs) and `accounts` (the directory a
    /// portal grant or revoke checks its player against) are wallet's domain dependencies;
    /// process infrastructure — the DB, the event plane, metrics, HTTP — is never declared.
    fn requires(&self) -> Vec<String> {
        vec!["config".into(), "accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let headline = &self.headline_currency;
        if headline.is_empty() || headline.len() > walletapi::MAX_CURRENCY_CODE_BYTES {
            anyhow::bail!(
                "wallet: the headline currency {headline:?} must be 1..={} bytes",
                walletapi::MAX_CURRENCY_CODE_BYTES
            );
        }
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("wallet requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(
            pool,
            ctx.bus().clone(),
            dev_seed_explicitly_on(),
        ));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("wallet.register ran twice"))?;

        ctx.registry()
            .provide::<dyn Wallet>(walletapi::wallet_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn Player>(walletapi::player_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("wallet requires a DB pool"))?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .index(
                "wallet.ledger_player_seq_idx",
                "CREATE INDEX ledger_player_seq_idx ON wallet.ledger(player_id, seq DESC)",
            )
            .index(
                "wallet.purged_players_pending_idx",
                "CREATE INDEX purged_players_pending_idx \
                 ON wallet.purged_players (player_id) WHERE swept_at IS NULL",
            )
            .run()
            .await?;

        let svc = self.svc();
        if svc.dev_seed {
            tracing::warn!(
                "WALLET_DEV_SEED is ON — seeding the dev currency catalog (`gold`, `gems`) if \
                 absent; an existing row keeps its operator-edited fields. This is an explicit \
                 local-dev opt-in; keep it OFF (the fail-closed default) in production, where \
                 the catalog is operator data."
            );
            let mut conn = pool.acquire().await?;
            for (code, display_name, kind, decimals) in DEV_SEED_CURRENCIES {
                svc.store
                    .write_currency_tx(
                        &mut conn,
                        code,
                        display_name,
                        kind,
                        *decimals,
                        OnConflict::Skip,
                    )
                    .await?;
            }
        }
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();

        // Resolved HERE and never in `start` or lazily: `requirecheck` observes `register`
        // + `init` only, so a later resolution makes `requires(["config"])` unverifiable.
        let cfg = ctx.registry().require::<dyn Config>(&key("config", "reader"));
        let _ = svc.config.set(cfg);

        // Same phase-2 rule: in the split a `remote::Stub` swaps an edge-backed client under
        // the SAME key, so this line is topology-blind.
        let directory = ctx
            .registry()
            .require::<dyn accountsapi::Directory>(accountsapi::directory_rpc::REGISTRY_KEY);
        let _ = svc.directory.set(directory);

        // The optional starter grant, on the HANDED delivery conn so the credit, its ledger
        // row, the `wallet.changed` append and the checkpoint commit as one unit in BOTH
        // topologies. `AfterRegistration`, not `Genesis`: `player.registered` retains 7 days,
        // so Genesis would promise a retroactive grant the log cannot deliver — and the id +
        // start position are an IMMUTABLE contract (`spec_hash`), so changing either later is
        // a new subscription id, never an edit.
        //
        // A guest is not granted at registration but at promotion, so BOTH topics feed
        // `grant_starter`. A player traversing both paths is safe by construction, not by
        // ordering: the key is `starter:{player_id}` either way, so the second delivery is an
        // `Outcome::Duplicate` no-op.
        let granter = svc.clone();
        ctx.bus().on_tx(
            bus::SubscriptionSpec {
                id: "wallet.player-registered.v1",
                start: bus::StartPosition::AfterRegistration,
            },
            &accountsevents::PLAYER_REGISTERED,
            move |mut delivery, e: accountsevents::PlayerRegistered| {
                let granter = granter.clone();
                Box::pin(async move {
                    if e.provider == accountsevents::providers::GUEST {
                        return Ok(());
                    }
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    granter.grant_starter(conn, &e.player_id).await
                })
            },
        );

        let promotion_granter = svc.clone();
        ctx.bus().on_tx(
            bus::SubscriptionSpec {
                id: "wallet.player-promoted.v1",
                start: bus::StartPosition::AfterRegistration,
            },
            &accountsevents::PLAYER_PROMOTED,
            move |mut delivery, e: accountsevents::PlayerPromoted| {
                let granter = promotion_granter.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    granter.grant_starter(conn, &e.player_id).await
                })
            },
        );

        // The purge tombstone, planted on the HANDED delivery conn so it commits with the
        // subscription checkpoint, and does no other work: a player's ledger is
        // append-only and unbounded, while `ASYNCEVENTS_HANDLER_TIMEOUT` bounds this
        // handler at 10s, so deleting it here could make no progress and burn failures
        // toward the plane's pause threshold. The deleting belongs to the scheduled sweep,
        // which resumes across fires; this row is that sweep's work item and, once swept,
        // the permanent record that this player is gone — redelivery is
        // `ON CONFLICT DO NOTHING`, never a reset of `swept_at`.
        //
        // `Genesis`, not the `AfterRegistration` the two grant subscriptions take: a lost
        // deletion is a permanent retention leak with no repair path, while a redelivery
        // into an already-tombstoned module is a no-op. The id and the start position are an
        // IMMUTABLE contract (`spec_hash`).
        let purger = svc.clone();
        ctx.bus().on_tx(
            bus::SubscriptionSpec {
                id: "wallet.player-deleted.v1",
                start: bus::StartPosition::Genesis,
            },
            &accountsevents::PLAYER_DELETED,
            move |mut delivery, e: accountsevents::PlayerDeleted| {
                let purger = purger.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    purger
                        .store
                        .plant_purged_player_tx(conn, &e.player_id, &e.handle)
                        .await
                        .map_err(bus::Error::transport)
                })
            },
        );

        // The drain of what that tombstone records, on its OWN subscription: a raw sink on
        // `scheduler.fired` guarding on the shared `player-purge` name.
        let sweeper: Arc<dyn bus::TxHandler> = Arc::new(projection::PurgeSweepHandler {
            svc: svc.clone(),
        });
        ctx.bus().on_tx_raw(
            projection::PURGE_SWEEP_SUB,
            schedulerevents::FIRED.topic(),
            sweeper,
        );

        for op in walletapi::player_rpc::operations(svc.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }

        // Contributed UNCONDITIONALLY — topology-blind: `app::run` applies it iff this
        // process serves an internal edge; in the monolith it is never applied.
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                walletrpc::wallet_rpc::register_server(server, svc.clone());
                walletrpc::player_rpc::register_server(server, svc);
            }),
        );

        // `wallet_rpc` is wire-only, so its `describe()` is empty; concatenated anyway so
        // a future `#[http]` op on either contract flows through with no edit here.
        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            opsapi::DescribeManifest::concat([
                walletrpc::player_rpc::describe(),
                walletrpc::wallet_rpc::describe(),
            ]),
        );

        // The control-plane provider (the player's Wallet tab, its tiles and the summary
        // fact), contributed unconditionally: whichever process hosts wallet serves it.
        let provider: Arc<dyn controlplane::Provider> =
            Arc::new(admin::WalletAdmin::new(self.svc(), self.headline_currency.clone()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
