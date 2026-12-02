//! The `loreapi::Revisions` capability over the bridge's loreserver client: `branch_head` reads
//! `BranchGet`; `merged_heads` answers Unavailable, no ancestry walk being wired. Without a
//! configured bridge both answer Unavailable.

use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use loreapi::{BranchHead, MergedHeads, Revisions, UNKNOWN_BRANCH};
use opsapi::Error;

use crate::admin::NO_LORESERVER;
use crate::bridge::Bridge;
use crate::client::LoreClient;
use crate::service::{from_hex, to_hex};

/// Provided at `register`; `init` hands it the bridge.
#[derive(Default)]
pub(crate) struct LoreRevisions {
    bridge: OnceLock<Option<Arc<Bridge>>>,
    /// Built on the first call; the channel connects lazily.
    client: OnceLock<LoreClient>,
}

impl LoreRevisions {
    /// Sets the configured bridge, `None` without one.
    pub(crate) fn wire(&self, bridge: Option<Arc<Bridge>>) -> anyhow::Result<()> {
        self.bridge
            .set(bridge)
            .map_err(|_| anyhow::anyhow!("lore.init ran twice"))
    }

    fn lore(&self) -> Result<&LoreClient, Error> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let bridge = self
            .bridge
            .get()
            .and_then(Option::as_ref)
            .ok_or_else(|| Error::unavailable(NO_LORESERVER))?;
        let client = LoreClient::new(&bridge.config, bridge.tokens.clone())
            .map_err(|e| Error::unavailable(format!("lore: no loreserver client: {e:#}")))?;
        // A concurrent first call may have set it; either client is equivalent.
        let _ = self.client.set(client);
        Ok(self.client.get().expect("set above"))
    }
}

#[async_trait]
impl Revisions for LoreRevisions {
    async fn branch_head(&self, repository: String, branch: String) -> Result<BranchHead, Error> {
        let repository =
            from_hex(&repository).ok_or_else(|| Error::invalid("lore: a repository id is 32 lowercase hex characters"))?;
        let branch = from_hex(&branch).ok_or_else(|| Error::invalid("lore: a branch id is 32 lowercase hex characters"))?;
        match self.lore()?.branch_get(&repository, &branch).await {
            Ok(Some(found)) => Ok(BranchHead { name: found.name, head: to_hex(&found.head) }),
            Ok(None) => Err(Error::not_found(UNKNOWN_BRANCH)),
            Err(e) => Err(Error::unavailable(format!("{e:#}"))),
        }
    }

    async fn merged_heads(
        &self,
        _repository: String,
        _head: String,
        _stop_at: String,
        _candidates: Vec<String>,
    ) -> Result<MergedHeads, Error> {
        self.lore()?;
        Err(Error::unavailable("lore: merged_heads has no ancestry walk"))
    }
}
