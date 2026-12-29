//! The route the providers send their webhooks to.
//!
//! The signature is checked first, then what the webhook tells is read, and only that is kept (`facts`). The answer
//! never waits for the effect.

use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use opsapi::{Error, Status};

use crate::border::{ChargeQuery, PaymentProvider, ProviderAccount, ProviderError, WebhookFact};
use crate::facts::keep;
use crate::registry::{internal, Registry};

pub(crate) const WEBHOOK_ROUTE: &str = "/payments/webhooks/{provider}";

/// A webhook is one object of the provider, some kilobytes long.
pub(crate) const MAX_WEBHOOK_BYTES: usize = 256 * 1024;

/// For the one question asked while the provider waits for the answer to its webhook.
const ASK_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether a charge is held here under the provider `$1`, the account `$2` and the mode `$3`, by our id `$4` (null
/// when it is not known) or by the provider's reference `$5`. The id counts from before the provider is first asked,
/// so also while the reference is not known yet. A payment page, open or ended, is a charge that is not made yet.
pub(crate) const HELD_CHARGE_SQL: &str = "\
SELECT EXISTS ( \
  SELECT FROM payments.charges \
   WHERE provider = $1 AND account = $2 AND mode = $3 AND (id = $4 OR payment_ref = $5)) \
    OR EXISTS (SELECT FROM payments.pages WHERE id = $4 AND provider = $1 AND account = $2 AND mode = $3)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Received {
    Kept,
    /// The event was kept before.
    Again,
    /// It tells nothing of what this module holds.
    NotOurs,
}

pub(crate) struct Webhooks {
    pub(crate) registry: Arc<Registry>,
    /// [`HELD_CHARGE_SQL`].
    pub(crate) held_charge: &'static str,
}

impl Webhooks {
    pub(crate) async fn receive(
        &self,
        name: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<Received, Error> {
        if self.registry.kind(name).is_none() {
            return Err(Error::not_found(format!("no payment provider {name:?}")));
        }
        let Some(armed) = self.registry.armed(name).await? else {
            return Err(Error::unavailable(format!("the provider {name} is not available")));
        };
        let event = match armed.provider.read_webhook(headers, body) {
            Ok(Some(event)) => event,
            Ok(None) => return Ok(Received::NotOurs),
            Err(ProviderError::Refused(why)) => return Err(Error::invalid(why)),
            Err(ProviderError::NotSent(why) | ProviderError::Unclear(why) | ProviderError::Stuck(why)) => {
                return Err(Error::unavailable(why))
            }
        };
        let ours = self
            .is_ours(name, &armed.account, armed.provider.as_ref(), &event.fact)
            .await?;
        if !ours {
            return Ok(Received::NotOurs);
        }
        Ok(match keep(&self.registry.pool, name, &armed.account, &event).await? {
            true => Received::Kept,
            false => Received::Again,
        })
    }

    /// Whether the fact speaks of something of this module; `Unavailable` in doubt, so that the provider sends it
    /// again. A fact without a payment always does: whether its saving or method is known is told where it is taken.
    async fn is_ours(
        &self,
        name: &str,
        account: &ProviderAccount,
        provider: &dyn PaymentProvider,
        fact: &WebhookFact,
    ) -> Result<bool, Error> {
        let (payment_ref, told_mark) = match fact {
            WebhookFact::Saving { .. }
            | WebhookFact::MethodRemoved { .. }
            | WebhookFact::CustomerRemoved { .. }
            | WebhookFact::MethodUpdated { .. }
            | WebhookFact::Payout(_) => return Ok(true),
            WebhookFact::Charge(held) => (&held.payment_ref, held.charge_id.as_deref()),
            WebhookFact::Refund(held) => (&held.payment_ref, None),
            WebhookFact::Dispute(held) => (&held.payment_ref, None),
        };
        if self.holds(name, account, told_mark, payment_ref).await? {
            return Ok(true);
        }
        let mark = match fact {
            // The payment itself was told, so its mark is known.
            WebhookFact::Charge(held) => held.charge_id.clone(),
            _ => {
                let mark = mark_of(provider, payment_ref).await.map_err(|why| {
                    tracing::warn!(
                        provider = name,
                        payment_ref,
                        why,
                        "payments: whose payment it is stays unknown"
                    );
                    Error::unavailable(format!("{name}: whose payment {payment_ref:?} is stays unknown"))
                })?;
                if mark.is_some() && self.holds(name, account, mark.as_deref(), payment_ref).await? {
                    return Ok(true);
                }
                mark
            }
        };
        if let Some(charge_id) = mark {
            tracing::warn!(
                provider = name,
                payment_ref,
                charge_id,
                "payments: a webhook tells of a charge that is not held here; another installation may use the account"
            );
        }
        Ok(false)
    }

    async fn holds(
        &self,
        name: &str,
        account: &ProviderAccount,
        charge_id: Option<&str>,
        payment_ref: &str,
    ) -> Result<bool, Error> {
        sqlx::query_scalar(self.held_charge)
            .bind(name)
            .bind(&account.id)
            .bind(account.mode.word())
            .bind(charge_id)
            .bind(payment_ref)
            .fetch_one(&self.registry.pool)
            .await
            .map_err(internal)
    }
}

/// Our mark on the payment, by one question to the provider; `Err` while that is in doubt.
async fn mark_of(provider: &dyn PaymentProvider, payment_ref: &str) -> Result<Option<String>, String> {
    let query = ChargeQuery::Payment {
        payment_ref: payment_ref.to_owned(),
    };
    match tokio::time::timeout(ASK_TIMEOUT, provider.find_charge(&query)).await {
        Err(_) => Err("no answer in time".to_owned()),
        Ok(Err(e)) => Err(format!("{e:?}")),
        // The provider has just told of it, so the two answers contradict each other.
        Ok(Ok(None)) => Err("the provider holds no such payment".to_owned()),
        Ok(Ok(Some(held))) => Ok(held.charge_id),
    }
}

fn status_code(status: Status) -> StatusCode {
    StatusCode::from_u16(status.http()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

async fn answer(webhooks: Arc<Webhooks>, provider: String, headers: HeaderMap, body: Bytes) -> Response {
    let headers: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_owned(), v.to_owned())))
        .collect();
    match webhooks.receive(&provider, &headers, &body).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (status_code(e.status), e.msg).into_response(),
    }
}

pub(crate) fn router(webhooks: Arc<Webhooks>) -> Router {
    let route = post(move |Path(provider): Path<String>, headers: HeaderMap, body: Bytes| {
        answer(webhooks.clone(), provider, headers, body)
    });
    Router::new().route(WEBHOOK_ROUTE, route.layer(DefaultBodyLimit::max(MAX_WEBHOOK_BYTES)))
}

#[cfg(test)]
#[path = "webhooks_tests.rs"]
mod tests;
