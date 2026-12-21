//! `webhooks` — outbound webhooks for resources of any authz kind. It knows no producer: a module
//! declares its sources on `webhooks.source_declared` and requests each send on
//! `webhooks.dispatch_requested`, the two command topics `webhooksevents` defines and only this
//! module consumes. A dispatch becomes one pending delivery per active subscription on its
//! resource holding its event type, written in the delivery transaction; the send happens later,
//! outside it. Managers of a resource subscribe to it through the `User` ops.

mod outbox;
mod projection;
mod send;
mod store;
mod user;
mod worker;

#[doc(hidden)]
pub mod conformance;

#[cfg(test)]
mod test_authz;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod user_tests;
#[cfg(test)]
mod worker_tests;

use std::ffi::OsString;
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use authzapi::AuthzQuery;
use lifecycle::{Context, Ddl, Module};
use outbound::{Allowlist, Guard};
use sealing::Kek;
use sqlx::PgPool;
use tokio::sync::watch;

/// The env variable holding the KEK the subscription secrets are sealed under. A malformed value
/// fails `init`; an unset one fails `migrate`, so the harnesses that only build the module list
/// (topiccheck, requirecheck, conformancecheck) need none, while every real boot does.
pub const SECRETS_KEK_ENV: &str = "WEBHOOKS_SECRETS_KEK";

/// The env variable holding the addresses and CIDR networks a subscription URL may resolve to
/// although they are loopback, private, link-local or shared; unset is none.
pub const OUTBOUND_ALLOWLIST_ENV: &str = "WEBHOOKS_OUTBOUND_ALLOWLIST";

/// The env variable naming a PEM file of root certificates every send trusts beside the built-in
/// roots; unset is none. Only the proof fleet sets it (`tools/processctl`), for the loopback HTTPS
/// receivers of `tools/splitproof`. A root decides only whom a TLS peer may prove to be: which
/// addresses a send may dial stays with the guard and [`OUTBOUND_ALLOWLIST_ENV`].
pub const OUTBOUND_EXTRA_ROOTS_ENV: &str = "WEBHOOKS_OUTBOUND_EXTRA_ROOTS";

/// The roots [`OUTBOUND_EXTRA_ROOTS_ENV`] names; a file that cannot be read, holds no
/// certificate or holds one a client cannot trust fails, so a typo never boots with no extra root.
fn extra_roots(raw: Option<OsString>) -> anyhow::Result<Vec<reqwest::Certificate>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let path = std::path::PathBuf::from(raw);
    let pem = std::fs::read(&path)
        .map_err(|e| anyhow::anyhow!("invalid {OUTBOUND_EXTRA_ROOTS_ENV}: read {}: {e}", path.display()))?;
    let roots = reqwest::Certificate::from_pem_bundle(&pem)
        .map_err(|e| anyhow::anyhow!("invalid {OUTBOUND_EXTRA_ROOTS_ENV}: {}: {e}", path.display()))?;
    if roots.is_empty() {
        anyhow::bail!(
            "invalid {OUTBOUND_EXTRA_ROOTS_ENV}: {} holds no PEM certificate",
            path.display()
        );
    }
    // The parse above reads only the PEM armour; building a client is what checks each
    // certificate, which every send would otherwise fail on.
    let mut client = reqwest::Client::builder();
    for root in &roots {
        client = client.add_root_certificate(root.clone());
    }
    client
        .build()
        .map_err(|e| anyhow::anyhow!("invalid {OUTBOUND_EXTRA_ROOTS_ENV}: {}: {e}", path.display()))?;
    Ok(roots)
}

fn allowlist(raw: Option<OsString>) -> anyhow::Result<Allowlist> {
    let Some(raw) = raw else {
        return Ok(Allowlist::default());
    };
    let raw = raw
        .into_string()
        .map_err(|_| anyhow::anyhow!("invalid {OUTBOUND_ALLOWLIST_ENV}: not UTF-8"))?;
    Allowlist::parse(&raw).map_err(|e| anyhow::anyhow!("invalid {OUTBOUND_ALLOWLIST_ENV}: {e}"))
}

/// Creates this module's own schema and nothing else.
///
/// A source's event types live in `event_types`, keyed by `(kind, name)`: the first source to
/// declare a name owns it, and a newer declaration of that source replaces all of its rows, so a
/// dropped type leaves the catalog while subscriptions keep holding its name.
///
/// `deliveries` is unique on `(event_id, subscription_id)`, the plane's stable delivery id, so a
/// redelivered dispatch inserts nothing. `body` is the envelope as sent, kept whole because every
/// retry and redelivery sends the same bytes under the same `webhook-id`. A delivery is pruned
/// once `updated_at` is past the retention.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS webhooks;

CREATE TABLE IF NOT EXISTS webhooks.sources (
	source           text        NOT NULL,
	kind             text        NOT NULL,
	declared_version bigint      NOT NULL,
	manage_actions   text[]      NOT NULL,
	updated_at       timestamptz NOT NULL DEFAULT now(),
	PRIMARY KEY (source, kind)
);

CREATE TABLE IF NOT EXISTS webhooks.event_types (
	kind        text   NOT NULL,
	name        text   NOT NULL,
	source      text   NOT NULL,
	version     bigint NOT NULL,
	description text   NOT NULL,
	read_action text   NOT NULL,
	PRIMARY KEY (kind, name),
	FOREIGN KEY (source, kind) REFERENCES webhooks.sources (source, kind) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS webhooks.subscriptions (
	id                   uuid        PRIMARY KEY,
	kind                 text        NOT NULL,
	resource             text        NOT NULL,
	url                  text        NOT NULL,
	description          text        NOT NULL DEFAULT '',
	event_types          text[]      NOT NULL,
	secret_nonce         bytea       NOT NULL,
	secret_sealed        bytea       NOT NULL,
	revision             bigint      NOT NULL DEFAULT 1,
	state                text        NOT NULL DEFAULT 'active',
	disabled_reason      text,
	consecutive_failures int         NOT NULL DEFAULT 0,
	creator_id           text,
	created_at           timestamptz NOT NULL DEFAULT now(),
	updated_at           timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT subscriptions_state_check CHECK (state IN ('active','disabled')),
	CONSTRAINT subscriptions_reason_check CHECK (
		(state = 'active') = (disabled_reason IS NULL)
		AND (disabled_reason IS NULL OR disabled_reason IN
			('manager','failing','gone','creator_lost_access','creator_deleted'))),
	CONSTRAINT subscriptions_creator_check CHECK (state = 'disabled' OR creator_id IS NOT NULL),
	CONSTRAINT subscriptions_url_len_check CHECK (octet_length(url) <= 2048),
	CONSTRAINT subscriptions_description_len_check CHECK (octet_length(description) <= 1024)
);

CREATE TABLE IF NOT EXISTS webhooks.deliveries (
	id              uuid        PRIMARY KEY DEFAULT gen_random_uuid(),
	subscription_id uuid        NOT NULL REFERENCES webhooks.subscriptions (id) ON DELETE CASCADE,
	event_id        text        NOT NULL,
	event_type      text        NOT NULL,
	event_version   bigint      NOT NULL,
	body            text        NOT NULL,
	state           text        NOT NULL DEFAULT 'pending',
	attempts        int         NOT NULL DEFAULT 0,
	generation      int         NOT NULL DEFAULT 0,
	next_attempt_at timestamptz NOT NULL DEFAULT now(),
	created_at      timestamptz NOT NULL DEFAULT now(),
	updated_at      timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT deliveries_event_unique UNIQUE (event_id, subscription_id),
	CONSTRAINT deliveries_state_check CHECK (state IN ('pending','delivered','parked'))
);

CREATE TABLE IF NOT EXISTS webhooks.attempts (
	id                 uuid        PRIMARY KEY DEFAULT gen_random_uuid(),
	delivery_id        uuid        NOT NULL REFERENCES webhooks.deliveries (id) ON DELETE CASCADE,
	number             int         NOT NULL,
	attempted_at       timestamptz NOT NULL DEFAULT now(),
	status             int,
	error              text,
	duration_ms        bigint      NOT NULL,
	response_body      text        NOT NULL DEFAULT '',
	response_truncated boolean     NOT NULL DEFAULT false,
	CONSTRAINT attempts_response_len_check CHECK (octet_length(response_body) <= 4096)
);"#;

/// What `start` hands the delivery worker, set in `init`.
struct Started {
    pool: PgPool,
    authz: Arc<dyn AuthzQuery>,
    outbound: Arc<send::Outbound>,
}

pub struct WebhooksModule {
    env: fn(&str) -> Option<OsString>,
    /// Filled by `init` when the KEK is set, else by `migrate`, which fails when it is unset.
    kek: Arc<OnceLock<Kek>>,
    started: OnceLock<Started>,
    liveness: worker::Liveness,
    stop_tx: Mutex<Option<watch::Sender<bool>>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl Default for WebhooksModule {
    fn default() -> Self {
        WebhooksModule::new()
    }
}

impl WebhooksModule {
    pub fn new() -> WebhooksModule {
        WebhooksModule::with_env(|name| std::env::var_os(name))
    }

    fn with_env(env: fn(&str) -> Option<OsString>) -> WebhooksModule {
        WebhooksModule {
            env,
            kek: Arc::new(OnceLock::new()),
            started: OnceLock::new(),
            liveness: worker::Liveness::default(),
            stop_tx: Mutex::new(None),
            task: Mutex::new(None),
        }
    }
}

#[async_trait]
impl Module for WebhooksModule {
    fn name(&self) -> &str {
        "webhooks"
    }

    /// authz answers whether a subscription's creator may receive an event type.
    fn requires(&self) -> Vec<String> {
        vec!["authz".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        ctx.db().ok_or_else(|| anyhow::anyhow!("webhooks requires a DB pool"))?;
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx.db().ok_or_else(|| anyhow::anyhow!("webhooks requires a DB pool"))?;
        if self.kek.get().is_none() {
            let _ = self
                .kek
                .set(Kek::required(SECRETS_KEK_ENV, (self.env)(SECRETS_KEK_ENV))?);
        }
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .index(
                "webhooks.event_types_source_idx",
                "CREATE INDEX event_types_source_idx ON webhooks.event_types (source, kind)",
            )
            .index(
                "webhooks.subscriptions_target_idx",
                "CREATE INDEX subscriptions_target_idx \
                 ON webhooks.subscriptions (kind, resource) WHERE state = 'active'",
            )
            .index(
                "webhooks.subscriptions_creator_idx",
                "CREATE INDEX subscriptions_creator_idx \
                 ON webhooks.subscriptions (creator_id) WHERE creator_id IS NOT NULL",
            )
            .index(
                "webhooks.deliveries_subscription_idx",
                "CREATE INDEX deliveries_subscription_idx \
                 ON webhooks.deliveries (subscription_id, created_at DESC, id DESC)",
            )
            .index(
                "webhooks.deliveries_due_idx",
                "CREATE INDEX deliveries_due_idx ON webhooks.deliveries (next_attempt_at) WHERE state = 'pending'",
            )
            .index(
                "webhooks.deliveries_prune_idx",
                "CREATE INDEX deliveries_prune_idx ON webhooks.deliveries (updated_at)",
            )
            .index(
                "webhooks.attempts_delivery_idx",
                "CREATE INDEX attempts_delivery_idx ON webhooks.attempts (delivery_id, number)",
            )
            .index(
                "webhooks.attempts_prune_idx",
                "CREATE INDEX attempts_prune_idx ON webhooks.attempts (attempted_at)",
            )
            .run()
            .await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("webhooks requires a DB pool"))?
            .clone();
        if let Some(kek) = Kek::from_env_value(SECRETS_KEK_ENV, (self.env)(SECRETS_KEK_ENV))? {
            let _ = self.kek.set(kek);
        }
        let outbound = Arc::new(send::Outbound::new(
            Guard::new(allowlist((self.env)(OUTBOUND_ALLOWLIST_ENV))?),
            extra_roots((self.env)(OUTBOUND_EXTRA_ROOTS_ENV))?,
        ));
        let authz = ctx
            .registry()
            .require::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY);
        let _ = self.started.set(Started {
            pool: pool.clone(),
            authz: authz.clone(),
            outbound: outbound.clone(),
        });
        let liveness = self.liveness.clone();
        ctx.contribute(
            httpmw::READINESS_SLOT,
            httpmw::ReadyCheck::new("webhooks-delivery", move || {
                let liveness = liveness.clone();
                async move { liveness.check() }
            }),
        );

        let user = Arc::new(user::WebhooksUser::new(pool, self.kek.clone(), authz, outbound));
        for op in webhooksapi::user_rpc::operations(user.clone()) {
            ctx.contribute(opsapi::SLOT, op.operation);
            ctx.contribute(opsapi::BINDING_SLOT, op.binding);
            ctx.contribute(opsapi::LOCAL_SLOT, op.local);
        }
        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| webhooksrpc::user_rpc::register_server(server, user.clone())),
        );
        ctx.contribute(opsapi::DESCRIBE_SLOT, webhooksrpc::user_rpc::describe());

        ctx.bus().on_tx(
            projection::SOURCE_DECLARED_SUB,
            &webhooksevents::SOURCE_DECLARED,
            projection::on_source_declared,
        );
        ctx.bus().on_tx(
            projection::DISPATCH_REQUESTED_SUB,
            &webhooksevents::DISPATCH_REQUESTED,
            projection::on_dispatch_requested,
        );
        ctx.bus().on_tx(
            projection::USER_DELETED_SUB,
            &accountsevents::USER_DELETED,
            projection::on_user_deleted,
        );
        Ok(())
    }

    /// Spawns the delivery worker on its own task, so the start deadline does not bound it.
    async fn start(&self, _ctx: &Context) -> anyhow::Result<()> {
        let s = self
            .started
            .get()
            .ok_or_else(|| anyhow::anyhow!("webhooks.init must run before start"))?;
        let w = worker::Worker {
            pool: s.pool.clone(),
            kek: self
                .kek
                .get()
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("webhooks.migrate must resolve {SECRETS_KEK_ENV} before start"))?,
            authz: s.authz.clone(),
            outbound: s.outbound.clone(),
            only: None,
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        *self.task.lock().unwrap() = Some(worker::spawn(w, self.liveness.clone(), stop_rx));
        *self.stop_tx.lock().unwrap() = Some(stop_tx);
        Ok(())
    }

    async fn stop(&self, _ctx: &Context) -> anyhow::Result<()> {
        // Before the signal, so the loop's exit reads as controlled.
        self.liveness.set_stopping();
        let stop_tx = self.stop_tx.lock().unwrap().take();
        let task = self.task.lock().unwrap().take();
        worker::stop(stop_tx, task).await;
        Ok(())
    }
}
