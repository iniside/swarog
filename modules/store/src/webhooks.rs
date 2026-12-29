use std::sync::{Arc, Weak};

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use opsapi::{Error, Status};

use crate::fake::{FakeAction, FakeProvider, HostedPage};
use crate::partial_refund_worker::{lock_order_on, record_standing_on};
use crate::payments::{provider_error, PaymentProvider, ProviderFact, SignedWebhook, WebhookSink};
use crate::service::{internal, Service};

pub(crate) const WEBHOOK_ROUTE: &str = "/store/webhooks/{provider}";

pub(crate) const FAKE_PAY_ROUTE: &str = "/store/pay/fake/{session}";

/// The order a payment belongs to: the order it paid, else the order it arrived for as a mismatch,
/// else the order of the refund queued for it (a refunded mismatch leaves only that job).
const ORDER_BY_PAYMENT_SQL: &str = "\
SELECT order_id FROM ( \
  SELECT id AS order_id, 0 AS pick FROM store.orders WHERE paid_provider = $1 AND payment_ref = $2 \
  UNION ALL \
  SELECT order_id, 1 FROM store.payment_mismatches WHERE provider = $1 AND payment_ref = $2 \
  UNION ALL \
  SELECT order_id, 2 FROM store.payment_jobs WHERE kind = 'refund' AND provider = $1 AND ref = $2 \
) p ORDER BY pick LIMIT 1";

const INBOX_SQL: &str = "\
INSERT INTO store.webhook_inbox (provider, event_id, order_id) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookOutcome {
    Applied,
    Duplicate,
    Ignored,
}

/// Asks the provider whose payment it is; without an answer it is not taken for one of the module `payments`.
async fn is_of_payments(provider: &dyn PaymentProvider, payment_ref: &str) -> bool {
    provider.is_of_payments(payment_ref).await.unwrap_or_else(|e| {
        tracing::warn!(payment_ref, error = %e, "store: whose payment was reversed stays unknown");
        false
    })
}

impl Service {
    /// Verifies one provider webhook, then records it in the inbox and applies its fact in one
    /// transaction. A refused signature is `Status::Invalid` and leaves no inbox row.
    pub async fn ingest_webhook(
        &self,
        provider: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<WebhookOutcome, Error> {
        let Some(verifier) = self.provider(provider) else {
            return Err(Error::not_found(format!("no payment provider {provider:?}")));
        };
        let Some(mut event) = verifier.verify_webhook(headers, body).map_err(provider_error)? else {
            return Ok(WebhookOutcome::Ignored);
        };
        if let ProviderFact::Reversed(r) = &mut event.fact {
            if r.order_id.is_empty() {
                let found: Option<String> = sqlx::query_scalar(ORDER_BY_PAYMENT_SQL)
                    .bind(provider)
                    .bind(&r.payment_ref)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(internal)?;
                let Some(order_id) = found else {
                    if event.of_payments || is_of_payments(verifier.as_ref(), &r.payment_ref).await {
                        return Ok(WebhookOutcome::Ignored);
                    }
                    // The paid event may still be on its way, so the provider is asked to redeliver rather than
                    // told the reversal was taken.
                    return Err(Error::unavailable(format!(
                        "{provider}: no order holds payment {:?} yet",
                        r.payment_ref
                    )));
                };
                r.order_id = order_id;
            }
        }
        if let (true, ProviderFact::Paid(p)) = (event.method_untold, &mut event.fact) {
            p.method = verifier.method_used(&p.payment_ref).await;
        }
        let order_id = match &event.fact {
            ProviderFact::Paid(p) => p.order_id.clone(),
            ProviderFact::Reversed(r) => r.order_id.clone(),
            ProviderFact::Refund(r) => match self.order_of_refund(provider, r).await? {
                Some(order_id) => order_id,
                None => return Ok(WebhookOutcome::Ignored),
            },
        };
        let mut tx = self.pool.begin().await.map_err(internal)?;
        if matches!(event.fact, ProviderFact::Refund(_)) {
            // Before the first write: a transaction number taken while it waits would log this event ahead of the
            // lock holder's.
            lock_order_on(&mut tx, &order_id).await?;
        }
        let fresh = sqlx::query(INBOX_SQL)
            .bind(provider)
            .bind(&event.event_id)
            .bind(&order_id)
            .execute(&mut *tx)
            .await
            .map_err(internal)?
            .rows_affected()
            == 1;
        if !fresh {
            return Ok(WebhookOutcome::Duplicate);
        }
        let applied = match &event.fact {
            ProviderFact::Paid(p) => self.mark_paid_on(&mut tx, p).await.map(|_| ()),
            ProviderFact::Reversed(r) => self.apply_reversal_on(&mut tx, r).await.map(|_| ()),
            ProviderFact::Refund(r) => {
                let refund_id = r.refund_id.as_deref().unwrap_or_default();
                record_standing_on(&self.bus, &mut tx, &order_id, refund_id, r).await
            }
        };
        let outcome = match applied {
            Ok(()) => WebhookOutcome::Applied,
            Err(e) if e.status == Status::NotFound => WebhookOutcome::Ignored,
            Err(e) => return Err(e),
        };
        tx.commit().await.map_err(internal)?;
        Ok(outcome)
    }
}

/// Hands the fake provider's webhooks to the ingress in the same process.
pub(crate) struct InProcessSink(pub(crate) Weak<Service>);

#[async_trait]
impl WebhookSink for InProcessSink {
    async fn deliver(&self, provider: &str, hook: &SignedWebhook) -> Result<(), Error> {
        let Some(svc) = self.0.upgrade() else {
            return Err(Error::unavailable("the store is stopped"));
        };
        svc.ingest_webhook(provider, &hook.headers, &hook.body)
            .await
            .map(|_| ())
    }
}

fn status_code(status: Status) -> StatusCode {
    StatusCode::from_u16(status.http()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn refused(e: Error) -> Response {
    (status_code(e.status), e.msg).into_response()
}

async fn webhook(svc: Arc<Service>, provider: String, headers: HeaderMap, body: Bytes) -> Response {
    let headers: Vec<(String, String)> = headers
        .iter()
        .filter_map(|(k, v)| v.to_str().ok().map(|v| (k.as_str().to_owned(), v.to_owned())))
        .collect();
    match svc.ingest_webhook(&provider, &headers, &body).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => refused(e),
    }
}

async fn hosted(fake: Arc<FakeProvider>, session: String, action: FakeAction) -> Response {
    match fake.hosted_page(&session, action).await {
        Ok(HostedPage::Page(page)) => Html(page).into_response(),
        Ok(HostedPage::Return(url)) => Redirect::to(&url).into_response(),
        Err(e) => refused(e),
    }
}

/// The public routes: provider webhooks, and the fake's hosted page when the fake is registered.
pub(crate) fn router(svc: Arc<Service>, fake: Option<Arc<FakeProvider>>) -> Router {
    let app = Router::new().route(
        WEBHOOK_ROUTE,
        post(move |Path(provider): Path<String>, headers: HeaderMap, body: Bytes| {
            webhook(svc.clone(), provider, headers, body)
        }),
    );
    let Some(fake) = fake else {
        return app;
    };
    let show = fake.clone();
    app.route(
        FAKE_PAY_ROUTE,
        get(move |Path(session): Path<String>| hosted(show.clone(), session, FakeAction::Show))
            .post(move |Path(session): Path<String>| hosted(fake.clone(), session, FakeAction::Pay)),
    )
}
