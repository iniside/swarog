//! The customer's choice about an order with a problem. Shipping refuses only what it alone knows, a parcel that was
//! sent; `storeapi::OrderProblems` decides the rest under the order's lock.

use std::time::Duration;

use opsapi::{Error, Identity};
use shippingapi::{
    ProblemChoice, ShipmentStatus, PROBLEM_ALREADY_PAID, PROBLEM_ALREADY_SENT, PROBLEM_CHARGED_BACK, PROBLEM_FULFILLED,
    PROBLEM_NOT_PAID, PROBLEM_NOT_SHORT, PROBLEM_NO_MISMATCH, PROBLEM_REFUND_BEGUN, PROBLEM_REFUND_CHOSEN,
};
use storeapi::{ProblemAnswer, ProblemRefusal};

use crate::returns::no_such_order;
use crate::service::{caller, internal, is_uuid_text, parse_status, Service};

const STORE_TIMEOUT: Duration = Duration::from_secs(10);

// Another user's shipment reads as none, so store answers for it as for an unknown order.
const OWN_STATUS_SQL: &str = "SELECT status FROM shipping.shipments WHERE order_id = $1 AND user_id = $2";

fn asked_of_store(choice: ProblemChoice) -> storeapi::ProblemChoice {
    match choice {
        ProblemChoice::Wait => storeapi::ProblemChoice::Wait,
        ProblemChoice::Refund => storeapi::ProblemChoice::Refund,
        ProblemChoice::ReturnMismatched => storeapi::ProblemChoice::ReturnMismatched,
    }
}

fn refused(word: &str, text: &str) -> Error {
    Error::conflict(format!("{word}: {text}"))
}

fn refused_by_store(refusal: ProblemRefusal) -> Error {
    let (word, text) = match refusal {
        ProblemRefusal::NotPaid => (PROBLEM_NOT_PAID, "the order is not paid"),
        ProblemRefusal::Fulfilled => (PROBLEM_FULFILLED, "the order is done"),
        ProblemRefusal::ChargedBack => (PROBLEM_CHARGED_BACK, "the payment was charged back"),
        ProblemRefusal::NotShort => (PROBLEM_NOT_SHORT, "the order does not lack stock"),
        ProblemRefusal::RefundChosen => (PROBLEM_REFUND_CHOSEN, "the money back was already chosen"),
        ProblemRefusal::RefundBegun => (PROBLEM_REFUND_BEGUN, "a refund of the order has begun"),
        ProblemRefusal::NoMismatch => (PROBLEM_NO_MISMATCH, "the order holds no mismatched payment"),
        ProblemRefusal::AlreadyPaid => (PROBLEM_ALREADY_PAID, "the order was paid"),
    };
    refused(word, text)
}

impl Service {
    pub(crate) async fn choose_on_problem(
        &self,
        identity: Identity,
        order_id: String,
        choice: Option<ProblemChoice>,
    ) -> Result<(), Error> {
        let choice = choice.ok_or_else(|| Error::invalid("a choice must be named"))?;
        self.choose_within(identity, order_id, choice, STORE_TIMEOUT).await
    }

    pub(crate) async fn choose_within(
        &self,
        identity: Identity,
        order_id: String,
        choice: ProblemChoice,
        limit: Duration,
    ) -> Result<(), Error> {
        let user = caller(&identity, "choose about an order")?;
        if !is_uuid_text(&order_id) {
            return Err(no_such_order());
        }
        let status: Option<String> = sqlx::query_scalar(OWN_STATUS_SQL)
            .bind(&order_id)
            .bind(&user)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        match status.as_deref().map(parse_status).transpose()? {
            Some(ShipmentStatus::Shipped | ShipmentStatus::Delivered) => {
                return Err(refused(PROBLEM_ALREADY_SENT, "the parcel was sent"));
            }
            Some(ShipmentStatus::Awaiting | ShipmentStatus::Cancelled) | None => {}
        }
        match self.ask_about_problem(user, order_id, choice, limit).await? {
            ProblemAnswer::Accepted(_) => Ok(()),
            ProblemAnswer::Refused(refusal) => Err(refused_by_store(refusal)),
            ProblemAnswer::UnknownOrder => Err(no_such_order()),
        }
    }

    /// No `Err` of store is an answer: the choice may have been taken, or store is older than the call.
    async fn ask_about_problem(
        &self,
        user: String,
        order_id: String,
        choice: ProblemChoice,
        limit: Duration,
    ) -> Result<ProblemAnswer, Error> {
        let call = self
            .problems()?
            .choose_on_problem(user, order_id, asked_of_store(choice));
        let unclear = match tokio::time::timeout(limit, call).await {
            Ok(Ok(answer)) => return Ok(answer),
            Ok(Err(e)) => e.msg,
            Err(_) => "no answer in time".into(),
        };
        tracing::warn!(error = %unclear, "shipping: store did not answer a choice about an order");
        Err(Error::unavailable("the choice cannot be confirmed now, try again"))
    }
}

#[cfg(test)]
#[path = "problem_choice_tests.rs"]
pub(crate) mod tests;
