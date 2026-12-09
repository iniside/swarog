//! `authz` — owns who may do what on whose resources. A consumer module declares its
//! resource kinds, their actions and the roles a kind lacks ([`authzapi::AuthzCatalog`]), writes
//! grants as its own resources come and go ([`authzapi::AuthzWrite`]), and asks what a principal
//! may do, which roles a kind has and which grants a principal holds on a kind
//! ([`authzapi::AuthzQuery`]); editing or deleting a role goes
//! through [`Service`]'s methods, which are not on the wire. A kind's owner may declare the
//! resource server that serves the kind's resources; a token issuer asks which server takes a
//! resource and what a token for it carries (`resource_servers`), or for every resource of one
//! server by its audience (`audience_access`). A principal is a player or a service client.
//! `migrate` refuses an `authz.resource_servers` without `root_domains`: `DROP SCHEMA authz
//! CASCADE` and reboot.
//!
//! Every op is wire-only: authz answers trusted peers over the internal edge, never a player.
//! A deleted player's or client's grants and global roles are purged on the `player-purge` schedule
//! (`projection`). The operator page is a `controlplane::Provider` (`admin`) calling
//! [`Service`] in-process, served over the `cp.*` face in both topologies. Operators see every
//! declared kind with its roles, global roles, grants and a player's effective access, and
//! create, edit and delete roles, set the creator role, and set, change or clear global roles
//! and grants; role and creator-role edits are compare-and-set on the shown revision.
//! `tools/authzctl grant-global` gives a client a global role from the command line through
//! [`Service::set_client_global_role_unchecked`].

pub mod conformance;

mod admin;
mod projection;
mod resource_servers;
mod service;
mod store;

pub use service::{OperatorGrantError, Service, ROLE_EXISTS, ROLE_IN_USE, STALE_REVISION};

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use authzapi::{AuthzCatalog, AuthzQuery, AuthzWrite};
use lifecycle::{Context, Ddl, Module};

/// `kinds` is created after `roles` so its creator-role foreign key can reference it. That
/// key is DEFERRABLE INITIALLY DEFERRED: the first declaration inserts a kind and its creator
/// role in one transaction, and the creator role can never be deleted. `roles` carries no key
/// back to `kinds` (a create-only schema cannot hold a cycle of immediate keys); every role
/// insert checks its kind first, and a kind is never deleted.
///
/// A `principal_id` of a user is the canonical uuid spelling, written by the service only.
/// `purged_clients.client_id` sorts bytewise, the order a resource drop locks grant rows in.
const SCHEMA_DDL: &str = r#"
CREATE SCHEMA IF NOT EXISTS authz;

CREATE TABLE IF NOT EXISTS authz.roles (
	kind         text    NOT NULL,
	name         text    NOT NULL,
	actions      text[]  NOT NULL DEFAULT '{}',
	full_catalog boolean NOT NULL DEFAULT false,
	revision     bigint  NOT NULL DEFAULT 1,
	CONSTRAINT roles_pkey PRIMARY KEY (kind, name)
);

CREATE TABLE IF NOT EXISTS authz.kinds (
	kind         text   CONSTRAINT kinds_pkey PRIMARY KEY,
	owner        text   NOT NULL,
	actions      text[] NOT NULL,
	creator_role text   NOT NULL,
	revision     bigint NOT NULL DEFAULT 1,
	CONSTRAINT kinds_creator_role_fkey FOREIGN KEY (kind, creator_role)
	    REFERENCES authz.roles (kind, name) DEFERRABLE INITIALLY DEFERRED
);

CREATE TABLE IF NOT EXISTS authz.global_roles (
	kind           text NOT NULL,
	principal_kind text NOT NULL,
	principal_id   text NOT NULL,
	role           text NOT NULL,
	CONSTRAINT global_roles_pkey PRIMARY KEY (kind, principal_kind, principal_id),
	CONSTRAINT global_roles_role_fkey FOREIGN KEY (kind, role) REFERENCES authz.roles (kind, name)
);

CREATE TABLE IF NOT EXISTS authz.grants (
	kind           text NOT NULL,
	resource       text NOT NULL,
	principal_kind text NOT NULL,
	principal_id   text NOT NULL,
	role           text NOT NULL,
	CONSTRAINT grants_pkey PRIMARY KEY (kind, resource, principal_kind, principal_id),
	CONSTRAINT grants_role_fkey FOREIGN KEY (kind, role) REFERENCES authz.roles (kind, name)
);

CREATE TABLE IF NOT EXISTS authz.dropped_resources (
	kind       text        NOT NULL,
	resource   text        NOT NULL,
	dropped_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT dropped_resources_pkey PRIMARY KEY (kind, resource)
);

CREATE TABLE IF NOT EXISTS authz.resource_servers (
	kind                 text        CONSTRAINT resource_servers_pkey PRIMARY KEY
	                                 CONSTRAINT resource_servers_kind_fkey REFERENCES authz.kinds (kind),
	audience             text        NOT NULL CONSTRAINT resource_servers_audience_key UNIQUE,
	resource_template    text        NOT NULL CONSTRAINT resource_servers_resource_template_key UNIQUE,
	resource_id_template text        NOT NULL,
	resource_wildcard    text        NOT NULL,
	required_action      text        NOT NULL,
	actions              text[]      NOT NULL,
	root_domains         text[]      NOT NULL,
	updated_at           timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS authz.purged_players (
	player_id  uuid        CONSTRAINT purged_players_pkey PRIMARY KEY,
	deleted_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);

CREATE TABLE IF NOT EXISTS authz.purged_clients (
	client_id  text        COLLATE "C" CONSTRAINT purged_clients_pkey PRIMARY KEY,
	deleted_at timestamptz NOT NULL DEFAULT now(),
	swept_at   timestamptz
);"#;

/// The authz module. Edge exposure is topology-blind: `init` contributes the generated RPC
/// faces to `edge::EDGE_SLOT` unconditionally, and `app::run` installs them iff this
/// process serves an internal QUIC edge.
pub struct Authz {
    svc: OnceLock<Arc<Service>>,
}

impl Default for Authz {
    fn default() -> Self {
        Authz::new()
    }
}

impl Authz {
    pub fn new() -> Authz {
        Authz { svc: OnceLock::new() }
    }

    fn svc(&self) -> Arc<Service> {
        self.svc
            .get()
            .expect("authz.register must run before init")
            .clone()
    }
}

#[async_trait]
impl Module for Authz {
    fn name(&self) -> &str {
        "authz"
    }

    /// `accounts`: a grant asks its `Directory` whether a player exists and its
    /// `ClientDirectory` whether a client does.
    fn requires(&self) -> Vec<String> {
        vec!["accounts".into()]
    }

    fn register(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("authz requires a DB pool"))?
            .clone();
        let svc = Arc::new(Service::new(pool));
        self.svc
            .set(svc.clone())
            .map_err(|_| anyhow::anyhow!("authz.register ran twice"))?;
        ctx.registry()
            .provide::<dyn AuthzCatalog>(authzapi::authz_catalog_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn AuthzWrite>(authzapi::authz_write_rpc::REGISTRY_KEY, svc.clone());
        ctx.registry()
            .provide::<dyn AuthzQuery>(authzapi::authz_query_rpc::REGISTRY_KEY, svc);
        Ok(())
    }

    async fn migrate(&self, ctx: &Context) -> anyhow::Result<()> {
        let pool = ctx
            .db()
            .ok_or_else(|| anyhow::anyhow!("authz requires a DB pool"))?;
        refuse_stale_resource_servers(pool, "authz").await?;
        Ddl::new(pool)
            .sql(SCHEMA_DDL)
            .index(
                "authz.grants_principal_idx",
                "CREATE INDEX grants_principal_idx \
                 ON authz.grants (principal_kind, principal_id, kind)",
            )
            // `delete_role`'s held check and the `grants_role_fkey` check behind it look grants
            // up by role; without this they scan the table.
            .index(
                "authz.grants_role_idx",
                "CREATE INDEX grants_role_idx ON authz.grants (kind, role)",
            )
            .index(
                "authz.global_roles_principal_idx",
                "CREATE INDEX global_roles_principal_idx \
                 ON authz.global_roles (principal_kind, principal_id)",
            )
            .index(
                "authz.purged_players_pending_idx",
                "CREATE INDEX purged_players_pending_idx \
                 ON authz.purged_players (player_id) WHERE swept_at IS NULL",
            )
            .index(
                "authz.purged_clients_pending_idx",
                "CREATE INDEX purged_clients_pending_idx \
                 ON authz.purged_clients (client_id) WHERE swept_at IS NULL",
            )
            .run()
            .await?;
        Ok(())
    }

    fn init(&self, ctx: &Context) -> anyhow::Result<()> {
        let svc = self.svc();

        // Resolved in `init`, never lazily: `requirecheck` observes `register` + `init` only.
        // In the split a `remote::Stub` swaps an edge-backed client under the same key.
        let directory = ctx
            .registry()
            .require::<dyn accountsapi::Directory>(accountsapi::directory_rpc::REGISTRY_KEY);
        let _ = svc.directory.set(directory);
        let clients = ctx
            .registry()
            .require::<dyn accountsapi::ClientDirectory>(accountsapi::client_directory_rpc::REGISTRY_KEY);
        let _ = svc.client_directory.set(clients);

        ctx.contribute(
            edge::EDGE_SLOT,
            edge::EdgeReg::new(move |server| {
                authzrpc::authz_catalog_rpc::register_server(server, svc.clone());
                authzrpc::authz_write_rpc::register_server(server, svc.clone());
                authzrpc::authz_query_rpc::register_server(server, svc);
            }),
        );

        // Every authz op is wire-only, so the manifest is empty.
        ctx.contribute(
            opsapi::DESCRIBE_SLOT,
            opsapi::DescribeManifest::concat([
                authzrpc::authz_catalog_rpc::describe(),
                authzrpc::authz_write_rpc::describe(),
                authzrpc::authz_query_rpc::describe(),
            ]),
        );

        // The tombstones are planted on the handed delivery connection, so they commit with the
        // checkpoint; the deleting is the sweep's, which resumes across fires.
        let planter = self.svc();
        ctx.bus().on_tx(
            projection::TOMBSTONE_SUB,
            &accountsevents::PLAYER_DELETED,
            move |mut delivery, e: accountsevents::PlayerDeleted| {
                let planter = planter.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    planter
                        .store
                        .plant_purged_player_tx(conn, &e.player_id)
                        .await
                        .map_err(bus::Error::transport)
                })
            },
        );
        let planter = self.svc();
        ctx.bus().on_tx(
            projection::CLIENT_TOMBSTONE_SUB,
            &accountsevents::CLIENT_DELETED,
            move |mut delivery, e: accountsevents::ClientDeleted| {
                let planter = planter.clone();
                Box::pin(async move {
                    let conn = delivery.tx.downcast::<sqlx::PgConnection>()?;
                    planter
                        .store
                        .plant_purged_client_tx(conn, &e.client_id)
                        .await
                        .map_err(bus::Error::transport)
                })
            },
        );

        let sweeper: Arc<dyn bus::TxHandler> = Arc::new(projection::PurgeSweepHandler { svc: self.svc() });
        ctx.bus().on_tx_raw(projection::PURGE_SWEEP_SUB, schedulerevents::FIRED.topic(), sweeper);

        // No topology condition: the `cp.*` face serves it wherever authz runs.
        let provider: Arc<dyn controlplane::Provider> = Arc::new(admin::AuthzAdmin::new(self.svc()));
        ctx.contribute(controlplane::PROVIDER_SLOT, provider);
        Ok(())
    }
}

/// Refuses an existing `{schema}.resource_servers` without `root_domains`: `CREATE TABLE IF
/// NOT EXISTS` keeps an older table. An absent table passes; the DDL creates it.
async fn refuse_stale_resource_servers(pool: &sqlx::PgPool, schema: &str) -> anyhow::Result<()> {
    let stale: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables \
                         WHERE table_schema = $1 AND table_name = 'resource_servers') \
            AND NOT EXISTS (SELECT 1 FROM information_schema.columns \
                             WHERE table_schema = $1 AND table_name = 'resource_servers' \
                               AND column_name = 'root_domains')",
    )
    .bind(schema)
    .fetch_one(pool)
    .await?;
    if stale {
        anyhow::bail!(
            "authz: {schema}.resource_servers has no root_domains column. \
             Remedy: DROP SCHEMA {schema} CASCADE; and reboot."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests;
