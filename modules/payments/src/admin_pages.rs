//! The payment pages that have not ended or need the operator, on the page of the charges. Nothing can be done to one here: the module
//! that opened it closes it.

use super::charges_page::{money, or_dash, table, text, with, LIST_CAP};
use super::*;
use controlplane::{Cell, CellKind, Noun, Row as TableRow};
use serde::Deserialize;

pub(crate) const PAGES: &str = "charges.pages";

const PAGES_NOTE: &str =
    "The provider is asked about each until it ends. A paid one becomes a charge under the same key. While one is open, the \
     provider's account cannot be replaced by another one.";

const LIST_SQL: &str = "\
SELECT (to_jsonb(p) - 'email' - 'url' - 'return_url' || jsonb_build_object( \
         'made', to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
         'until', to_char(p.expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')))::text, count(*) OVER () \
  FROM payments.pages p WHERE p.state IN ('opening', 'open') OR p.attention IS NOT NULL \
 ORDER BY p.attention IS NULL, p.created_at DESC, p.id LIMIT $1";

/// Its times as text in UTC.
#[derive(Deserialize)]
struct Shown {
    id: String,
    caller: String,
    key: String,
    user_id: String,
    title: String,
    amount: i64,
    currency: String,
    provider: String,
    account: String,
    mode: String,
    state: String,
    page_ref: Option<String>,
    close_asked_at: Option<String>,
    attention: Option<String>,
    last_error: Option<String>,
    made: String,
    until: String,
}

impl Shown {
    fn known(&self) -> String {
        let mut known = Vec::new();
        match self.attention.as_deref() {
            Some("too_long") => {
                known.push("Its time ended three days ago and the provider has not ended it.".to_owned())
            }
            Some("other_payment") => known
                .push("It was paid, but not with what it asked for: give the money back at the provider.".to_owned()),
            Some("key_taken") => known.push(
                "It was paid, but another charge has its key, so nobody was told: give the money back at the provider."
                    .to_owned(),
            ),
            Some(other) => known.push(format!("Needs attention: {other}.")),
            None => {}
        }
        if self.close_asked_at.is_some() {
            known.push("It is to be closed.".to_owned());
        }
        if let Some(error) = &self.last_error {
            known.push(format!("Last: {error}"));
        }
        known.join(" ")
    }
}

fn row(shown: Shown) -> TableRow {
    let known = shown.known();
    let state = Cell {
        tone: Some(if shown.attention.is_some() {
            Tone::Err
        } else {
            Tone::Info
        }),
        ..text(CellKind::Badge, shown.state.replace('_', " "))
    };
    TableRow {
        entity: None,
        highlight: shown.attention.is_some(),
        actions: Vec::new(),
        cells: vec![
            with(
                text(CellKind::Mono, format!("{} {}", shown.caller, shown.key)),
                vec![text(CellKind::MonoMuted, shown.id.clone())],
            ),
            state,
            or_dash(CellKind::Text, Some(known)),
            text(CellKind::Text, shown.title),
            text(CellKind::Number, money(shown.amount, &shown.currency)),
            text(CellKind::Mono, shown.user_id),
            with(
                or_dash(CellKind::Mono, shown.page_ref),
                vec![text(
                    CellKind::MonoMuted,
                    format!("{} {} {}", shown.provider, shown.account, shown.mode),
                )],
            ),
            text(CellKind::Time, shown.made),
            text(CellKind::Time, shown.until),
        ],
        item: Some(shown.id),
    }
}

impl PaymentsAdmin {
    pub(super) async fn pages_table(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(String, i64)> = sqlx::query_as(LIST_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |(_, total)| (*total).max(0) as u64);
        let rows: Result<Vec<Shown>, _> = rows.iter().map(|(row, _)| serde_json::from_str(row)).collect();
        let columns = [
            ("page", "Page", CellKind::Mono),
            ("state", "State", CellKind::Badge),
            ("known", "What is known", CellKind::Text),
            ("title", "For", CellKind::Text),
            ("amount", "Amount", CellKind::Number),
            ("person", "Person", CellKind::Mono),
            ("reference", "Reference", CellKind::Mono),
            ("made", "Opened", CellKind::Time),
            ("until", "Open until", CellKind::Time),
        ];
        let rows = rows.map_err(internal)?.into_iter().map(row).collect();
        let noun = Noun::new("payment page", "payment pages");
        let mut body = PanelBody::new(Primitive::DataTable(table(&columns, rows, Some(total), noun)));
        body.foot = Some(PAGES_NOTE.to_owned());
        Ok(body)
    }
}
