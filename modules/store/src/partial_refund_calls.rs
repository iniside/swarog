//! The store's own answers to another module about partial refunds: asking for one and reading its state.

use opsapi::Error;
use storeapi::{PartialRefundAnswer, PartialRefundByKey, RefundPieces, RefundRefusal};

use crate::partial_refunds::{
    parse_refusal, parse_state, NotAsked, PartialRefundRequest, PartialRefundState, RefundLine,
};
use crate::service::{internal, Service};

macro_rules! find_sql {
    ($by:literal) => {
        concat!(
            "SELECT id, request_key, order_id, state, lines_amount, delivery_amount, currency \
               FROM store.partial_refunds WHERE ",
            $by,
            " = $1"
        )
    };
}

const BY_ID_SQL: &str = find_sql!("id");
const BY_KEY_SQL: &str = find_sql!("request_key");
const REFUSAL_BY_KEY_SQL: &str = "SELECT reason FROM store.partial_refund_refusals WHERE request_key = $1";

fn told(state: PartialRefundState) -> storeapi::PartialRefundState {
    match state {
        PartialRefundState::Pending | PartialRefundState::Sent => storeapi::PartialRefundState::Asked,
        PartialRefundState::Done => storeapi::PartialRefundState::Made,
        PartialRefundState::Failed => storeapi::PartialRefundState::Failed,
        PartialRefundState::Parked => storeapi::PartialRefundState::WaitingForOperator,
    }
}

impl Service {
    pub(crate) async fn ask_partial_refund(
        &self,
        order_id: String,
        key: String,
        lines: Vec<RefundPieces>,
        lines_amount: i64,
        delivery_amount: i64,
    ) -> Result<PartialRefundAnswer, Error> {
        let mut named = Vec::with_capacity(lines.len());
        for l in lines {
            let Ok(idx) = i32::try_from(l.index) else {
                return Ok(PartialRefundAnswer::Refused(RefundRefusal::NoSuchLine));
            };
            named.push(RefundLine {
                idx,
                quantity: l.quantity,
            });
        }
        let request = PartialRefundRequest {
            order_id,
            key,
            lines: named,
            lines_amount,
            delivery_amount,
            extras_amount: None,
        };
        match self.request_partial_refund(&request).await {
            Ok(refund) => Ok(PartialRefundAnswer::Accepted {
                refund_id: refund.id,
                state: told(refund.state),
            }),
            Err(NotAsked::Refused { reason, .. }) => Ok(PartialRefundAnswer::Refused(reason)),
            Err(NotAsked::UnknownOrder) => Ok(PartialRefundAnswer::UnknownOrder),
            Err(NotAsked::Unclear(e)) => Err(e),
        }
    }

    pub(crate) async fn find_partial_refund(&self, refund_id: &str) -> Result<Option<storeapi::PartialRefund>, Error> {
        self.read_partial_refund(BY_ID_SQL, refund_id).await
    }

    pub(crate) async fn find_partial_refund_by_key(&self, key: &str) -> Result<Option<PartialRefundByKey>, Error> {
        if let Some(refund) = self.read_partial_refund(BY_KEY_SQL, key).await? {
            return Ok(Some(PartialRefundByKey::Accepted(refund)));
        }
        let reason: Option<String> = sqlx::query_scalar(REFUSAL_BY_KEY_SQL)
            .bind(key)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        reason
            .map(|r| Ok(PartialRefundByKey::Refused(parse_refusal(&r)?.0)))
            .transpose()
    }

    async fn read_partial_refund(
        &self,
        sql: &'static str,
        value: &str,
    ) -> Result<Option<storeapi::PartialRefund>, Error> {
        let row: Option<(String, String, String, String, i64, i64, String)> = sqlx::query_as(sql)
            .bind(value)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
        row.map(|(id, key, order_id, state, lines_amount, delivery_amount, currency)| {
            Ok(storeapi::PartialRefund {
                id,
                key,
                order_id,
                state: told(parse_state(&state)?),
                lines_amount,
                delivery_amount,
                currency,
            })
        })
        .transpose()
    }
}
