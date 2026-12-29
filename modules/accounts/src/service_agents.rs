//! The agent accounts a user owns: created, listed, disabled, enabled, deleted and given sessions by their parent.

use accountsapi::grant_types::REFRESH_TOKEN;
use async_trait::async_trait;
use opsapi::{Error, Identity};
use sqlx::PgConnection;

use crate::store::{self, StoreError};
use crate::{account_suspended, client_id_within_cap, display_name_within_cap, internal, no_free_handle, Service};

/// The agent accounts of the calling user. Every op refuses an agent caller with `Forbidden`
/// before any write; `create_agent` checks the caller and its suspension under the caller's
/// user row lock, the lock [`Store::insert_agent_user_tx`] counts the cap under, and the ops
/// on one agent take the caller's row, then the agent's ([`Service::lock_own_agent_tx`]).
#[async_trait]
impl accountsapi::AgentAccounts for Service {
    async fn create_agent(&self, identity: Identity, display_name: String) -> Result<accountsapi::AgentSummary, Error> {
        let parent = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        if display_name.is_empty() {
            return Err(Error::invalid("display name is required"));
        }
        if !display_name_within_cap(&display_name) {
            return Err(Error::invalid("display name too long"));
        }
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        if !store::is_canonical_uuid(parent) || !self.store.lock_user_row_tx(&mut tx, parent).await.map_err(internal)? {
            return Err(Error::not_found("user not found"));
        }
        if self
            .store
            .parent_of_tx(&mut tx, parent)
            .await
            .map_err(internal)?
            .is_some()
        {
            return Err(Error::forbidden(AGENT_OWNS_NO_AGENTS));
        }
        if self.store.suspended_tx(&mut tx, parent).await.map_err(internal)? {
            return Err(account_suspended());
        }
        let id = match self.store.insert_agent_user_tx(&mut tx, parent, &display_name).await {
            Ok(store::AgentInsert::Created(user)) => user.id,
            Ok(store::AgentInsert::CapReached) => return Err(Error::conflict("agent limit reached")),
            Ok(store::AgentInsert::NoParent) => return Err(Error::not_found("user not found")),
            Ok(store::AgentInsert::ParentIsAgent) => return Err(Error::forbidden(AGENT_OWNS_NO_AGENTS)),
            Err(StoreError::HandleExhausted) => return Err(no_free_handle()),
            Err(e) => return Err(internal(e)),
        };
        let row = self
            .store
            .agents_of_tx(&mut tx, parent)
            .await
            .map_err(internal)?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| Error::internal("created agent not listed"))?;
        tx.commit().await.map_err(internal)?;
        Ok(agent_summary(row, false, None))
    }

    async fn list_agents(&self, identity: Identity) -> Result<Vec<accountsapi::AgentSummary>, Error> {
        let parent = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        if self
            .store
            .parent_of_tx(&mut conn, parent)
            .await
            .map_err(internal)?
            .is_some()
        {
            return Err(Error::forbidden(AGENT_OWNS_NO_AGENTS));
        }
        let rows = self.store.agents_of_tx(&mut conn, parent).await.map_err(internal)?;
        let mut agents = Vec::with_capacity(rows.len());
        for row in rows {
            let (suspended, own) = self.store.suspension_tx(&mut conn, &row.id).await.map_err(internal)?;
            agents.push(agent_summary(row, suspended, own.as_deref()));
        }
        Ok(agents)
    }

    async fn disable_agent(&self, identity: Identity, agent_id: String) -> Result<accountsapi::AgentSummary, Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let parent = self.lock_own_agent_tx(&mut tx, &identity, &agent_id).await?;
        self.suspend_locked_tx(&mut tx, &agent_id, store::SUSPENDED_BY_PARENT)
            .await?;
        let summary = self.agent_summary_tx(&mut tx, parent, &agent_id).await?;
        tx.commit().await.map_err(internal)?;
        Ok(summary)
    }

    async fn enable_agent(&self, identity: Identity, agent_id: String) -> Result<accountsapi::AgentSummary, Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let parent = self.lock_own_agent_tx(&mut tx, &identity, &agent_id).await?;
        self.allow_lasting_tx(&mut tx, parent).await?;
        let (_, own) = self.store.suspension_tx(&mut tx, &agent_id).await.map_err(internal)?;
        match own.as_deref().map(store::Suspender::of) {
            None => {}
            Some(store::Suspender::Operator(_)) => return Err(Error::forbidden("an operator suspended this agent")),
            Some(store::Suspender::Parent) => {
                self.store
                    .unsuspend_tx(&mut tx, &agent_id, Some(store::SUSPENDED_BY_PARENT))
                    .await
                    .map_err(internal)?;
            }
        }
        let summary = self.agent_summary_tx(&mut tx, parent, &agent_id).await?;
        tx.commit().await.map_err(internal)?;
        Ok(summary)
    }

    async fn issue_agent_session(
        &self,
        identity: Identity,
        agent_id: String,
        client_id: String,
    ) -> Result<accountsapi::Session, Error> {
        if !client_id_within_cap(&client_id) {
            return Err(Error::invalid(AGENT_SESSION_CLIENT));
        }
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        let parent = self.lock_own_agent_tx(&mut tx, &identity, &agent_id).await?;
        self.allow_lasting_tx(&mut tx, parent).await?;
        let Some(grants) = self
            .store
            .client_allows_tx(&mut tx, &client_id, Some(REFRESH_TOKEN))
            .await
            .map_err(internal)?
        else {
            return Err(Error::invalid(AGENT_SESSION_CLIENT));
        };
        let (session, _) = self
            .mint_session_tx(
                &mut tx,
                &agent_id,
                &client_id,
                grants,
                None,
                store::SessionMeta::kind("agent"),
            )
            .await?;
        tx.commit().await.map_err(internal)?;
        Ok(session)
    }

    async fn delete_agent(&self, identity: Identity, agent_id: String) -> Result<(), Error> {
        let mut tx = self.store.pool.begin().await.map_err(internal)?;
        self.lock_own_agent_tx(&mut tx, &identity, &agent_id).await?;
        self.delete_user_steps(&mut tx, &agent_id, &store::new_token()).await?;
        tx.commit().await.map_err(internal)?;
        Ok(())
    }
}

impl Service {
    /// `Forbidden` when `user_id` is an agent: an agent holds no credential and is deleted only
    /// by its parent. Being an agent never changes, so no lock is needed.
    pub(crate) async fn refuse_agent(&self, user_id: &str) -> Result<(), Error> {
        let mut conn = self.store.pool.acquire().await.map_err(internal)?;
        if self
            .store
            .parent_of_tx(&mut conn, user_id)
            .await
            .map_err(internal)?
            .is_some()
        {
            return Err(Error::forbidden(AGENT_HAS_NO_CREDENTIALS));
        }
        Ok(())
    }

    /// Takes the caller's user row, then the row of its agent `agent_id`, FOR UPDATE on
    /// `conn`, answering the caller's id: no caller identity is `Invalid`, an agent caller
    /// `Forbidden`, and an `agent_id` that is not the caller's agent `NotFound`.
    async fn lock_own_agent_tx<'a>(
        &self,
        conn: &mut PgConnection,
        identity: &'a Identity,
        agent_id: &str,
    ) -> Result<&'a str, Error> {
        let parent = identity
            .user_id()
            .ok_or_else(|| Error::invalid("missing user identity"))?;
        if !store::is_canonical_uuid(agent_id) {
            return Err(Error::not_found(AGENT_NOT_FOUND));
        }
        if !store::is_canonical_uuid(parent) || !self.store.lock_user_row_tx(conn, parent).await.map_err(internal)? {
            return Err(Error::not_found("user not found"));
        }
        if self.store.parent_of_tx(conn, parent).await.map_err(internal)?.is_some() {
            return Err(Error::forbidden(AGENT_OWNS_NO_AGENTS));
        }
        if self
            .store
            .parent_of_tx(conn, agent_id)
            .await
            .map_err(internal)?
            .as_deref()
            != Some(parent)
        {
            return Err(Error::not_found(AGENT_NOT_FOUND));
        }
        self.store.lock_user_row_tx(conn, agent_id).await.map_err(internal)?;
        Ok(parent)
    }

    /// The summary of `parent`'s agent `agent_id` read on `conn`.
    async fn agent_summary_tx(
        &self,
        conn: &mut PgConnection,
        parent: &str,
        agent_id: &str,
    ) -> Result<accountsapi::AgentSummary, Error> {
        let row = self
            .store
            .agents_of_tx(conn, parent)
            .await
            .map_err(internal)?
            .into_iter()
            .find(|a| a.id == agent_id)
            .ok_or_else(|| Error::not_found(AGENT_NOT_FOUND))?;
        let (suspended, own) = self.store.suspension_tx(conn, agent_id).await.map_err(internal)?;
        Ok(agent_summary(row, suspended, own.as_deref()))
    }
}

/// The `Forbidden` message of an agent caller linking a login or deleting itself.
pub(crate) const AGENT_HAS_NO_CREDENTIALS: &str = "an agent cannot link a login or delete itself";

/// The `NotFound` message of an agent id that is not one of the caller's agents.
pub(crate) const AGENT_NOT_FOUND: &str = "agent not found";

/// The `Invalid` message of an agent session asked under a client that is not a public client
/// listing `refresh_token`.
pub(crate) const AGENT_SESSION_CLIENT: &str = "invalid client";

/// The `Forbidden` message of an agent op called by an agent.
pub(crate) const AGENT_OWNS_NO_AGENTS: &str = "an agent cannot own agents";

/// The summary of an agent row, given whether it is suspended and the `suspended_by` of its
/// own suspension.
fn agent_summary(row: store::AgentRow, suspended: bool, own: Option<&str>) -> accountsapi::AgentSummary {
    let suspended_by = match own.map(store::Suspender::of) {
        None => accountsapi::SuspendedBy::None,
        Some(store::Suspender::Parent) => accountsapi::SuspendedBy::Parent,
        Some(store::Suspender::Operator(_)) => accountsapi::SuspendedBy::Operator,
    };
    accountsapi::AgentSummary {
        id: row.id,
        handle: row.handle,
        display_name: row.display_name,
        created_at: row.created_at,
        suspended,
        suspended_by,
    }
}
