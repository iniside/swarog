//! The resource servers a token exchange mints for: one row per declaring module in
//! `accounts.resource_servers`, declared through [`accountsapi::ResourceServers`].

use accountsapi::{
    resource_templates_overlap, ResourceServer, MAX_ACCESS_TOKEN_BYTES, MAX_RESOURCE_ID_BYTES,
    RESOURCE_ID_PLACEHOLDER,
};
use async_trait::async_trait;
use opsapi::Error;
use sqlx::PgConnection;

use crate::{internal, Service};

/// What a declaration answers when `init` found no authz query.
pub(crate) const NO_AUTHZ: &str = "accounts: no authz capability, so no resource server can be declared";

type Row = (String, String, String, String, String, String, Vec<String>);

fn server_of(row: Row) -> ResourceServer {
    let (owner, audience, resource_template, resource_id_template, kind, required_action, actions) = row;
    ResourceServer { owner, audience, resource_template, resource_id_template, kind, required_action, actions }
}

/// Every stored resource server, by owner, read on `conn`.
pub(crate) async fn all(conn: &mut PgConnection) -> Result<Vec<ResourceServer>, sqlx::Error> {
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT owner, audience, resource_template, resource_id_template, kind, required_action, actions \
           FROM accounts.resource_servers ORDER BY owner",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().map(server_of).collect())
}

/// The stored servers whose `resource_template` admits `resource`, each with the id in its
/// placeholder. Declarations refuse overlapping templates, so at most one matches.
#[cfg_attr(not(test), expect(dead_code, reason = "the token exchange grant reads it"))]
pub(crate) async fn matching(
    conn: &mut PgConnection,
    resource: &str,
) -> Result<Vec<(ResourceServer, String)>, sqlx::Error> {
    Ok(all(conn)
        .await?
        .into_iter()
        .filter_map(|server| {
            let id = resource_id(&server.resource_template, resource)?.to_string();
            Some((server, id))
        })
        .collect())
}

/// The id `resource` holds in `template`'s placeholder: 1 to [`MAX_RESOURCE_ID_BYTES`]
/// lowercase hex digits, else `None`.
#[cfg_attr(not(test), expect(dead_code, reason = "the token exchange grant reads it"))]
pub(crate) fn resource_id<'a>(template: &str, resource: &'a str) -> Option<&'a str> {
    let (prefix, suffix) = template.split_once(RESOURCE_ID_PLACEHOLDER)?;
    let id = resource.strip_prefix(prefix)?.strip_suffix(suffix)?;
    let hex = id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    (!id.is_empty() && id.len() <= MAX_RESOURCE_ID_BYTES && hex).then_some(id)
}

/// `template` with `id` in its placeholder.
pub(crate) fn render(template: &str, id: &str) -> String {
    template.replacen(RESOURCE_ID_PLACEHOLDER, id, 1)
}

/// Takes the transaction-scoped lock every declaration writes under.
pub(crate) async fn lock_tx(conn: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext('accounts.resource_servers'))")
        .execute(conn)
        .await?;
    Ok(())
}

#[async_trait]
impl accountsapi::ResourceServers for Service {
    async fn declare_resource_server(&self, server: ResourceServer) -> Result<(), Error> {
        server.validate()?;
        if self.authz.get().is_none() {
            return Err(Error::unavailable(NO_AUTHZ));
        }
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        let len = self.tokens.longest_exchange_token_bytes(&mut conn, &server).await.map_err(internal)?;
        if len > MAX_ACCESS_TOKEN_BYTES {
            return Err(Error::invalid(format!(
                "accounts: a token for resource server {} can be {len} bytes, over the \
                 {MAX_ACCESS_TOKEN_BYTES} a verifier accepts",
                server.owner
            )));
        }
        let mut tx = sqlx::Connection::begin(&mut *conn).await.map_err(internal)?;
        lock_tx(&mut tx).await.map_err(internal)?;
        for other in all(&mut tx).await.map_err(internal)? {
            if other.owner == server.owner {
                continue;
            }
            if other.audience == server.audience {
                return Err(Error::conflict(format!(
                    "accounts: resource server {} already declares audience {}",
                    other.owner, server.audience
                )));
            }
            if resource_templates_overlap(&other.resource_template, &server.resource_template)? {
                return Err(Error::conflict(format!(
                    "accounts: resource server {} declares {}, which shares resources with {}",
                    other.owner, other.resource_template, server.resource_template
                )));
            }
        }
        sqlx::query(
            "INSERT INTO accounts.resource_servers \
                    (owner, audience, resource_template, resource_id_template, kind, required_action, actions) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (owner) DO UPDATE SET \
                    audience = EXCLUDED.audience, resource_template = EXCLUDED.resource_template, \
                    resource_id_template = EXCLUDED.resource_id_template, kind = EXCLUDED.kind, \
                    required_action = EXCLUDED.required_action, actions = EXCLUDED.actions, updated_at = now()",
        )
        .bind(&server.owner)
        .bind(&server.audience)
        .bind(&server.resource_template)
        .bind(&server.resource_id_template)
        .bind(&server.kind)
        .bind(&server.required_action)
        .bind(&server.actions)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)
    }
}