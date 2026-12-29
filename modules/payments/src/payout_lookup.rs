//! What another module is told of a payout when it asks. The lines are given out only when `closed_at` is set, as
//! `payouts_schema` wants it.

use std::sync::Arc;

use async_trait::async_trait;
use opsapi::Error;
use paymentsapi::{Handed, Payout, PayoutLine, PayoutLinePage, PayoutLinesAnswer, Payouts, MAX_PAYOUT_LINES};
use serde::Deserialize;

use crate::fake_payouts;
use crate::methods::is_uuid;
use crate::registry::{internal, Registry};

macro_rules! utc {
    ($column:literal) => {
        concat!(
            "to_char(",
            $column,
            " AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"')"
        )
    };
}

const PAYOUT_SQL: &str = concat!(
    "\
SELECT jsonb_build_object( \
         'id', id, 'provider', provider, 'reference', payout_ref, 'currency', currency, 'net', net, \
         'arrives_on', arrives_on, 'state', state, 'reason', reason, 'detail', detail, 'closed_at', ",
    utc!("closed_at"),
    ", 'failed_at', ",
    utc!("failed_at"),
    ")::text \
  FROM payments.payouts WHERE id = $1"
);

/// Whether the lines of the payout `$1` are given out, and then at most `$3` of them after `$2`.
const LINES_SQL: &str = concat!(
    "\
SELECT p.closed_at IS NOT NULL, coalesce(given.lines, '[]')::text \
  FROM payments.payouts p \
  LEFT JOIN LATERAL ( \
       SELECT jsonb_agg(jsonb_build_object( \
                'seq', l.seq, 'reference', l.line_ref, 'kind', l.kind, 'provider_kind', l.provider_kind, \
                'amount', l.amount, 'fee', l.fee, 'net', l.net, 'own_amount', l.own_amount, \
                'own_currency', l.own_currency, 'payment_ref', l.payment_ref, 'refund_ref', l.refund_ref, \
                'charge', CASE WHEN l.charge_id IS NOT NULL THEN \
                  jsonb_build_object('id', l.charge_id, 'caller', l.charge_caller, 'key', l.charge_key) END, \
                'made_at', ",
    utc!("l.made_at"),
    ") ORDER BY l.seq) AS lines \
         FROM (SELECT * FROM payments.payout_lines \
                WHERE payout_id = p.id AND seq > $2 ORDER BY seq LIMIT $3) l \
       ) given ON p.closed_at IS NOT NULL \
 WHERE p.id = $1"
);

#[derive(Deserialize)]
struct Row {
    seq: i64,
    #[serde(flatten)]
    line: PayoutLine,
}

pub(crate) struct PayoutLookup {
    pub(crate) registry: Arc<Registry>,
}

#[async_trait]
impl Payouts for PayoutLookup {
    async fn payout(&self, payout_id: String) -> Result<Option<Payout>, Error> {
        if !is_uuid(&payout_id) {
            return Ok(None);
        }
        let row: Option<String> = sqlx::query_scalar(PAYOUT_SQL)
            .bind(payout_id)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        row.map(|row| serde_json::from_str(&row)).transpose().map_err(internal)
    }

    async fn payout_lines(
        &self,
        payout_id: String,
        after: Option<i64>,
        limit: u32,
    ) -> Result<PayoutLinesAnswer, Error> {
        if !is_uuid(&payout_id) {
            return Ok(PayoutLinesAnswer::NoSuchPayout);
        }
        let limit = limit.clamp(1, MAX_PAYOUT_LINES) as usize;
        // One more, to know whether there are more.
        let row: Option<(bool, String)> = sqlx::query_as(LINES_SQL)
            .bind(payout_id)
            .bind(after.unwrap_or(0))
            .bind(limit as i64 + 1)
            .fetch_optional(&self.registry.pool)
            .await
            .map_err(internal)?;
        let lines = match row {
            None => return Ok(PayoutLinesAnswer::NoSuchPayout),
            Some((false, _)) => return Ok(PayoutLinesAnswer::NotClosed),
            Some((true, lines)) => lines,
        };
        let mut rows: Vec<Row> = serde_json::from_str(&lines).map_err(internal)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        Ok(PayoutLinesAnswer::Lines(PayoutLinePage {
            next: rows.last().filter(|_| more).map(|row| row.seq),
            lines: rows.into_iter().map(|row| row.line).collect(),
        }))
    }

    async fn pretend(&self, handed: Vec<Handed>, stray: bool) -> Result<Vec<String>, Error> {
        fake_payouts::pretend(&self.registry, &handed, stray).await
    }
}

#[cfg(test)]
#[path = "payout_lookup_tests.rs"]
mod tests;
