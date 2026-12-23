//! A check of the way to loreserver over Lore's own crates (`loreclient`), made only when the log
//! target `lorehub::lore_link` is enabled at debug level: each time the bridge starts to run, one
//! branch of one repository is read with the bridge's service token and compared with the head
//! lorehub holds. It changes nothing and its failure reaches the log alone.

use std::sync::Arc;
use std::time::Duration;

use loreclient::{Credentials, Server};
use sqlx::PgPool;

use crate::bridge::{Bridge, BridgeConfig, CA_FILE_VAR};
use crate::service::to_hex;

const DEADLINE: Duration = Duration::from_secs(10);

/// Starts the check on a task of its own when the log asks for it.
pub(crate) fn check_if_logged(bridge: &Arc<Bridge>, pool: &PgPool) {
    if !tracing::enabled!(tracing::Level::DEBUG) {
        return;
    }
    let (bridge, pool) = (bridge.clone(), pool.clone());
    tokio::spawn(async move {
        match tokio::time::timeout(DEADLINE, check(&bridge, &pool)).await {
            Ok(Ok(Some(true))) => tracing::debug!("lorehub: Lore's crates read the branch head lorehub holds"),
            Ok(Ok(Some(false))) => {
                tracing::debug!("lorehub: Lore's crates read another branch head than lorehub holds")
            }
            Ok(Ok(None)) => tracing::debug!("lorehub: no branch to read through Lore's crates"),
            Ok(Err(e)) => {
                tracing::debug!(error = %format!("{e:#}"), "lorehub: Lore's crates did not read a branch head")
            }
            Err(_) => tracing::debug!(
                "lorehub: Lore's crates read no branch head within {}s",
                DEADLINE.as_secs()
            ),
        }
    });
}

/// Whether Lore answers the head lorehub holds of one branch; `None` when lorehub holds none.
async fn check(bridge: &Bridge, pool: &PgPool) -> anyhow::Result<Option<bool>> {
    let held: Option<(Vec<u8>, String, Vec<u8>)> =
        sqlx::query_as("SELECT repository, name, head FROM lorehub.branch_heads ORDER BY repository, branch LIMIT 1")
            .fetch_optional(pool)
            .await?;
    let Some((repository, branch, head)) = held else {
        return Ok(None);
    };
    let id: [u8; 16] = repository
        .as_slice()
        .try_into()
        .map_err(|_| anyhow::anyhow!("a repository id of {} bytes", repository.len()))?;
    let server = lore_server(&bridge.config)?;
    let token = bridge.tokens.bearer().await?;
    let credentials = Credentials::new(format!("{}@{}", bridge.config.client_id, to_hex(&id)), token.expose())?;
    let repository = server.open(id, credentials).await?;
    Ok(Some(repository.branch_head(&branch).await?.head[..] == head[..]))
}

/// loreserver's address for Lore's crates: QUIC and gRPC share the port of `LORE_GRPC_URL`. Refused
/// under `LORE_GRPC_CA_FILE`: those crates cannot be held to one CA (`loreclient`'s crate doc), and
/// the service token goes to no server the bridge itself would not trust.
fn lore_server(config: &BridgeConfig) -> anyhow::Result<Server> {
    let scheme = match &config.tls {
        Some(tls) if tls.own_ca => anyhow::bail!("{CA_FILE_VAR} is set, which Lore's crates cannot trust"),
        Some(_) => "lores",
        None => "lore",
    };
    let grpc = &config.url;
    let authority = grpc.authority().ok_or_else(|| anyhow::anyhow!("{grpc} has no host"))?;
    Ok(Server::new(&format!("{scheme}://{authority}"))?)
}

#[cfg(test)]
#[path = "lore_link_tests.rs"]
mod lore_link_tests;
