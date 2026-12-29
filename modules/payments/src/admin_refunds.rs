//! The refunds that have not ended, on the page of the charges, and what went back of a charge in words.

use super::charges_page::{money, or_dash, reason, table, text, unchanged, with};
use super::*;
use crate::charges::acts::ByHand;
use crate::charges::Back;
use controlplane::{CellKind, DataTable, Noun, Row as TableRow};
use paymentsapi::{DisputeState, RefundState};
use serde::Deserialize;

pub(crate) const REFUNDS: &str = "charges.refunds";
pub(crate) const END_REFUND: &str = "end-refund";

pub(super) const END_REFUND_WARNING: &str = "The provider is asked once more. If it does not hold the refund, or cannot be asked and a day \
     has passed, it ends as failed and the module that asked for it may ask again. Check at the provider first, or the person \
     can get the money twice.";

const REFUNDS_NOTE: &str =
    "Sent and looked up again until the provider tells the end. Nothing is sent while a dispute of the payment is \
     open. While one waits, the provider's account cannot be replaced by another one.";

const LIST_SQL: &str = "\
SELECT jsonb_build_object('id', r.id, 'caller', c.caller, 'charge_key', c.key, 'charge_id', c.id, 'key', r.key, \
       'amount', r.amount, 'currency', r.currency, 'refund_ref', r.refund_ref, 'attention', r.attention, \
       'last_error', r.last_error, 'account', concat_ws(' ', c.provider, c.account, c.mode), \
       'disputed', EXISTS (SELECT 1 FROM payments.disputes d WHERE d.charge_id = c.id AND d.state = 'opened'), \
       'made', to_char(r.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       'sent', to_char(r.last_sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'))::text, count(*) OVER () \
  FROM payments.refunds r JOIN payments.charges c ON c.id = r.charge_id \
 WHERE r.state = 'waiting' ORDER BY r.created_at, r.id LIMIT $1";

/// Its times as text in UTC.
#[derive(Deserialize)]
struct Open {
    id: String,
    caller: String,
    charge_key: String,
    charge_id: String,
    key: Option<String>,
    amount: i64,
    currency: String,
    refund_ref: Option<String>,
    attention: Option<String>,
    last_error: Option<String>,
    account: String,
    disputed: bool,
    made: String,
    sent: Option<String>,
}

impl Open {
    fn known(&self) -> String {
        let mut known = Vec::new();
        if self.attention.is_some() {
            known.push("It has been open for three days.".to_owned());
        }
        if self.disputed {
            known.push("A dispute of the payment is open: it waits for the bank's decision.".to_owned());
        }
        if self.refund_ref.is_some() {
            known.push("The provider has it and has not ended it.".to_owned());
        }
        if let Some(error) = &self.last_error {
            known.push(format!("Last: {error}"));
        }
        known.join(" ")
    }
}

fn row(refund: Open) -> TableRow {
    TableRow {
        entity: None,
        highlight: refund.attention.is_some(),
        actions: vec![END_REFUND.to_owned()],
        cells: vec![
            with(
                text(CellKind::Mono, format!("{} {}", refund.caller, refund.charge_key)),
                vec![text(CellKind::MonoMuted, refund.charge_id.clone())],
            ),
            with(
                text(
                    CellKind::Mono,
                    refund.key.clone().unwrap_or_else(|| "at the provider".into()),
                ),
                vec![text(CellKind::MonoMuted, refund.id.clone())],
            ),
            text(CellKind::Number, money(refund.amount, &refund.currency)),
            or_dash(CellKind::Text, Some(refund.known())),
            with(
                or_dash(CellKind::Mono, refund.refund_ref),
                vec![text(CellKind::MonoMuted, refund.account)],
            ),
            text(CellKind::Time, refund.made),
            or_dash(CellKind::Time, refund.sent),
        ],
        item: Some(refund.id),
    }
}

/// What went back of a charge, in sentences.
pub(super) fn known(back: &Back) -> Vec<String> {
    let refunds = back.refunds.iter().map(|r| {
        let state = match r.state {
            RefundState::Waiting => "waits",
            RefundState::Made => "was made",
            RefundState::Failed => "failed",
        };
        let by = r
            .key
            .as_ref()
            .map_or("at the provider".to_owned(), |key| format!("under {key}"));
        format!("A refund of {} {by} {state}.", money(r.amount, &r.currency))
    });
    let disputes = back.disputes.iter().map(|d| {
        let state = match d.state {
            DisputeState::Opened => "is open: answer it at the provider",
            DisputeState::Won => "was won",
            DisputeState::Lost => "was lost",
        };
        format!("A dispute of {} {state}.", money(d.amount, &d.currency))
    });
    refunds.chain(disputes).collect()
}

impl PaymentsAdmin {
    pub(super) async fn refunds_table(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(LIST_SQL)
            .bind(charges_page::LIST_CAP)
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |(_, total)| (*total).max(0) as u64);
        let rows: Result<Vec<Open>, _> = rows.iter().map(|(row, _)| serde_json::from_str(row)).collect();
        let columns = [
            ("charge", "Charge", CellKind::Mono),
            ("refund", "Refund", CellKind::Mono),
            ("amount", "Amount", CellKind::Number),
            ("known", "What is known", CellKind::Text),
            ("reference", "Reference", CellKind::Mono),
            ("made", "Asked for", CellKind::Time),
            ("sent", "Last sent", CellKind::Time),
        ];
        let rows = rows.map_err(internal)?.into_iter().map(row).collect();
        let table: DataTable = table(&columns, rows, Some(total), Noun::new("refund", "refunds"));
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.foot = Some(REFUNDS_NOTE.to_owned());
        Ok(body)
    }

    pub(super) async fn end_refund(&self, id: &str, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let ended = self.charging.end_refund_by_hand(id, &req.operator, reason(req)?);
        Ok(match ended.await? {
            ByHand::Done => done("The refund ended as failed".to_owned()),
            ByHand::Changed => unchanged("Nothing was done: the refund does not wait any more"),
            ByHand::NotNow(why) => unchanged(format!("Nothing was done. {why}")),
        })
    }
}
