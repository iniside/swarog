//! A Checkout Session for one payment method, and the method a payment was really made with.

use std::time::Duration;

use reqwest::{Method as Verb, StatusCode};
use serde_json::Value;

use super::{answer, encode, error_text, malformed, session_made, str_at, StripeProvider, CREATE_PATH};
use crate::payment_methods::Method;
use crate::payments::{CheckoutOrder, PaymentProvider, ProviderError, ProviderSession};

/// The first version with `allowed_payment_method_types`; only the create call with a method names it.
pub(super) const METHOD_VERSION: &str = "2026-09-30.endive";

const ALLOWED: &str = "allowed_payment_method_types";

const METHOD_KEY: &str = "method";

/// Stripe waits for the webhook's answer meanwhile.
const METHOD_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether the session or payment was opened for one method.
pub(super) fn is_for_method(object: &Value) -> bool {
    object
        .get("metadata")
        .and_then(|m| str_at(m, METHOD_KEY))
        .is_some_and(|m| !m.is_empty())
}

/// How the intent's expanded latest charge was paid. A card saved in Link, Apple Pay or Google Pay is a `card` with
/// a wallet; a type the store has no word for is `None`.
fn charged_method(intent: &Value) -> Option<Method> {
    str_at(&intent["latest_charge"]["payment_method_details"], "type").and_then(Method::of_word)
}

/// The method of a paid intent that was opened for one.
pub(super) fn paid_method(intent: &Value) -> Option<Method> {
    is_for_method(intent).then(|| charged_method(intent)).flatten()
}

/// Whether Stripe refused the method itself. Its documentation gives no error for a method that is not enabled.
fn refuses_method(status: StatusCode, body: &[u8]) -> bool {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return false;
    };
    let e = &v["error"];
    status.is_client_error()
        && str_at(e, "type") == Some("invalid_request_error")
        && (str_at(e, "param").is_some_and(|p| p.starts_with(ALLOWED))
            || str_at(e, "code") == Some("payment_method_unactivated"))
}

/// Stripe leaves out a method it cannot offer without an error; the session then lists what is left.
fn leaves_out(session: &Value, method: Method) -> bool {
    session["payment_method_types"]
        .as_array()
        .is_some_and(|left| !left.iter().any(|m| m.as_str() == Some(method.word())))
}

impl StripeProvider {
    /// `params` and `idem` are those of the call without a method.
    pub(super) async fn create_for_method(
        &self,
        order: &CheckoutOrder,
        method: Method,
        mut params: Vec<(&str, String)>,
        idem: &str,
    ) -> Result<ProviderSession, ProviderError> {
        let word = method.word();
        params.extend([
            ("allowed_payment_method_types[0]", word.to_owned()),
            ("metadata[method]", word.to_owned()),
            ("payment_intent_data[metadata][method]", word.to_owned()),
        ]);
        let idem = format!("{idem}-{word}");
        let what = format!("stripe POST {CREATE_PATH}");
        let (status, body) = self
            .exchange(
                &what,
                Verb::POST,
                CREATE_PATH,
                &params,
                Some(&idem),
                Some(METHOD_VERSION),
            )
            .await?;
        let made = if refuses_method(status, &body) {
            Err(ProviderError::Rejected(format!(
                "stripe does not take the payment method {word}: HTTP {}{}",
                status.as_u16(),
                error_text(&body)
            )))
        } else {
            answer(&what, status, &body)
        };
        let session = match made {
            Ok(session) => session,
            Err(e) => {
                if let ProviderError::Rejected(reason) = &e {
                    tracing::warn!(order_id = %order.order_id, method = word, reason = %reason, "store: stripe refused a checkout for a payment method");
                }
                return Err(e);
            }
        };
        let made = session_made(&session)?;
        if leaves_out(&session, method) {
            tracing::warn!(order_id = %order.order_id, method = word, session_id = %made.session_id, "store: stripe opened a checkout without the payment method; is it enabled in the account?");
            if let Err(e) = self.expire_checkout(&made.session_id).await {
                tracing::warn!(session_id = %made.session_id, error = %e, "store: a checkout nobody was sent to stays open until its expiry");
            }
            return Err(ProviderError::Rejected(format!(
                "stripe does not take the payment method {word}: the session leaves it out"
            )));
        }
        Ok(made)
    }

    async fn read_method(&self, payment_ref: &str) -> Result<Option<Method>, ProviderError> {
        let path = format!("v1/payment_intents/{}", encode(payment_ref));
        let expand = [("expand[]", "latest_charge".to_owned())];
        let intent = self.call(Verb::GET, &path, &expand, None).await?;
        if str_at(&intent, "id") != Some(payment_ref) {
            return Err(malformed("payment intent: another id"));
        }
        Ok(charged_method(&intent))
    }

    pub(super) async fn method_of_payment(&self, payment_ref: &str) -> Option<Method> {
        let read = tokio::time::timeout(METHOD_TIMEOUT, self.read_method(payment_ref)).await;
        match read.unwrap_or_else(|_| Err(ProviderError::Unavailable("stripe: no answer in time".into()))) {
            Ok(method) => method,
            Err(e) => {
                tracing::warn!(payment_ref, error = %e, "store: how a payment was made stays unknown");
                None
            }
        }
    }
}
