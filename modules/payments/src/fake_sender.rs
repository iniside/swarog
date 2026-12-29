//! What a real provider does by itself: sends the webhooks of the pretended one and forgets what is old there.

use std::sync::Arc;

use opsapi::Error;

use crate::fake::{Fake, FAKE};
use crate::registry::internal;
use crate::secrets::load_secrets;
use crate::webhooks::Webhooks;

/// A key is forgotten after a day and a page is over then. A saving stays while a webhook, a waiting fact
/// or a saving of the module without an end speaks of it: somebody still asks how it stands. A page to pay on stays while the module
/// has something to ask about it.
const FORGET_SQL: &str = "\
WITH keys AS ( \
  DELETE FROM payments.fake_keys WHERE made_at < now() - interval '1 day' \
), events AS ( \
  DELETE FROM payments.fake_events WHERE sent_at < now() - interval '90 days' \
), pages AS ( \
  DELETE FROM payments.fake_pages g WHERE g.expires_at < now() - interval '90 days' \
     AND NOT EXISTS (SELECT FROM payments.pages w \
                      WHERE w.id = g.page_id AND w.provider = $1 AND w.next_ask_at < 'infinity') \
) \
DELETE FROM payments.fake_savings s WHERE s.created_at < now() - interval '1 day' AND s.expires_at <= now() \
   AND NOT EXISTS (SELECT FROM payments.fake_events e \
                    WHERE e.sent_at IS NULL AND e.kind = 'saving' AND e.data ->> 'ref' = s.ref) \
   AND NOT EXISTS (SELECT FROM payments.webhook_facts f \
                    WHERE f.provider = $1 AND f.done_at IS NULL AND f.fact #>> '{saving,saving_ref}' = s.ref) \
   AND NOT EXISTS (SELECT FROM payments.savings w \
                    WHERE w.provider = $1 AND w.state IN ('open', 'not_known') AND w.saving_ref = s.ref)";

pub(crate) struct FakeSender {
    pub(crate) fake: Fake,
    pub(crate) webhooks: Arc<Webhooks>,
}

impl FakeSender {
    /// Hands the oldest webhooks, `max` at most, to the place the route reads them at. One that is not answered well
    /// comes again with the next call.
    pub(crate) async fn send(&self, max: i64) -> Result<(), Error> {
        let registry = &self.webhooks.registry;
        let Some(kek) = &registry.kek else { return Ok(()) };
        let stored = load_secrets(&registry.pool, kek, FAKE).await.map_err(internal)?;
        let set = stored.and_then(|stored| stored.set.ok());
        let Some(pretended) = set.and_then(|set| self.fake.speaking(&set)) else {
            return Ok(());
        };
        let mut taken = Vec::new();
        for hook in pretended.unsent(max).await.map_err(internal)? {
            match self.webhooks.receive(FAKE, &hook.headers, &hook.body).await {
                Ok(_) => taken.push(hook.event_id),
                Err(e) => {
                    let event_id = &hook.event_id;
                    tracing::warn!(event_id, error = %e.msg, "payments: a webhook of the pretended provider was not taken");
                }
            }
        }
        if taken.is_empty() {
            return Ok(());
        }
        pretended.taken(&taken).await.map_err(internal)
    }

    pub(crate) async fn forget_old(&self) -> Result<(), Error> {
        sqlx::query(FORGET_SQL)
            .bind(FAKE)
            .execute(&self.webhooks.registry.pool)
            .await
            .map_err(internal)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "fake_sender_tests.rs"]
mod tests;
