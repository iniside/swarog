//! The page of one card: its state with what an operator can do to it, where it comes from, its ledger with what only
//! operators are told, and why it was blocked.

use controlplane::{DataTable, EntityHeader, EntityKindDecl, Row, PAGE_PARAM_SEARCH};

use super::*;
use crate::reading::decode_cursor;

pub(crate) const KIND: &str = "gift_card";
pub(crate) const HEADER: &str = "card.header";
pub(crate) const STATE: &str = "card.state";
pub(crate) const FACTS: &str = "card.facts";
pub(crate) const LEDGER: &str = "card.ledger";
pub(crate) const CHANGES: &str = "card.changes";

pub(crate) const BLOCK: &str = "block-gift-card";
pub(crate) const UNBLOCK: &str = "unblock-gift-card";
pub(crate) const CORRECT: &str = "correct-gift-card";

pub(crate) const FIELD_DIRECTION: &str = "direction";
pub(crate) const ADD: &str = "add to the card";
pub(crate) const TAKE: &str = "take off the card";

const CLOSED: &str = "giftcards: this card is closed for good and cannot be changed";
const BLOCK_NOTE: &str =
    "No order can take money from the card, and nobody can add it by its code. An order that holds money \
    of it can still be paid, and refunds still go back to it.";
const UNBLOCK_NOTE: &str = "The card can be used again as before.";
const CORRECT_NOTE: &str =
    "The owner sees the correction in the history, without the reason. It cannot be changed: a wrong \
    one is put right by another one.";

const LEDGER_SQL: &str = "\
SELECT id, to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS at, kind, amount, order_id, reason, made_by \
  FROM giftcards.movements WHERE card_id = $1 AND id < $2 ORDER BY id DESC LIMIT $3";

#[derive(sqlx::FromRow)]
struct LedgerRow {
    id: i64,
    at: String,
    kind: String,
    amount: i64,
    order_id: Option<String>,
    reason: Option<String>,
    made_by: Option<String>,
}

const CHANGES_SQL: &str = "\
SELECT to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), operator, change, reason \
  FROM giftcards.operator_changes WHERE card_id = $1 ORDER BY id DESC LIMIT $2";

pub(super) fn kind() -> EntityKindDecl {
    EntityKindDecl {
        kind: KIND.to_owned(),
        label: "Gift card".to_owned(),
        icon: "coins".to_owned(),
    }
}

pub(super) fn contributions() -> [ContributionDecl; 6] {
    let tab = |id: &str, order: i32, title: &str| {
        let point = Point::EntityTab {
            kind: KIND.to_owned(),
            tab: "overview".to_owned(),
            tab_label: "Overview".to_owned(),
            columns: 1,
            params: Vec::new(),
        };
        contribution(id, point, order, title)
    };
    [
        contribution(HEADER, Point::EntityHeader(KIND.to_owned()), 0, "Gift card"),
        tab(STATE, 0, "State"),
        tab(FACTS, 10, "About the card"),
        tab(sale::SALE, 15, "The sale"),
        tab(LEDGER, 20, "What came and went"),
        tab(CHANGES, 30, "Blocked and unblocked"),
    ]
}

fn block_form(block: bool, seen: i64) -> FormSpec {
    let (verb, note, hint) = match block {
        true => ("Block", BLOCK_NOTE, "The code was sent to a wrong address"),
        false => ("Unblock", UNBLOCK_NOTE, "The owner was found"),
    };
    let form = FormSpec {
        title: Some(format!("{verb} the card")),
        revision: Some(seen.max(0) as u64),
        ..form(Vec::new(), verb, note)
    };
    with_reason(form, hint)
}

fn correction_form(currency: &str, balance: i64, seen: i64) -> FormSpec {
    let left = money(balance.into(), currency, false);
    let fields = vec![
        field(
            FIELD_DIRECTION,
            "What to do",
            FieldKind::Enum(vec![ADD.to_owned(), TAKE.to_owned()]),
            &format!("There is {left} on the card, and no more can be taken off."),
        ),
        field(FIELD_VALUE, "Amount", FieldKind::Money(vec![currency.to_owned()]), ""),
        request_id_field(),
    ];
    let form = FormSpec {
        title: Some("Correct what is on the card".to_owned()),
        revision: Some(seen.max(0) as u64),
        ..form(fields, "Correct", CORRECT_NOTE)
    };
    with_reason(form, "Paid in cash for an order")
}

pub(super) fn actions() -> [ActionDecl; 3] {
    let row = || ActionPoint::TableRow(STATE.to_owned());
    [
        ActionDecl {
            danger: true,
            ..form_action(BLOCK, row(), "Block…", "ban", block_form(true, 0))
        },
        form_action(UNBLOCK, row(), "Unblock…", "check", block_form(false, 0)),
        ActionDecl {
            order: 10,
            ..form_action(CORRECT, row(), "Correct…", "edit", correction_form(CURRENCY, 0, 0))
        },
    ]
}

pub(super) fn plain_row(cells: Vec<Cell>) -> Row {
    Row {
        entity: None,
        cells,
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

pub(super) fn table(columns: Vec<Column>, rows: Vec<Row>, page: PageInfo, noun: Noun) -> PanelBody {
    PanelBody::new(Primitive::DataTable(DataTable {
        columns,
        rows,
        page,
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }))
}

pub(super) fn wide(key: &str, label: &str) -> Column {
    Column {
        wrap: true,
        ..column(key, label, CellKind::Text)
    }
}

pub(super) fn or_dash(kind: CellKind, value: Option<String>) -> Cell {
    value.map_or_else(|| text(CellKind::Muted, "—"), |v| text(kind, v))
}

fn movement_words(kind: &str) -> &str {
    match kind {
        "loaded" => "made with",
        "paid" => "taken by an order",
        "released" => "not used by the order",
        "returned" => "refunded",
        "correction" => "correction",
        "removed" => "removed, the card is closed or taken back",
        other => other,
    }
}

fn ledger_row(m: LedgerRow, currency: &str) -> Row {
    let order = Cell {
        link: m.order_id.clone().map(|id| Link::Page {
            module: "store".to_owned(),
            page: "orders".to_owned(),
            params: BTreeMap::from([(PAGE_PARAM_SEARCH.to_owned(), id)]),
        }),
        ..or_dash(CellKind::Mono, m.order_id)
    };
    plain_row(vec![
        text(CellKind::Time, m.at),
        text(CellKind::Label, movement_words(&m.kind)),
        sum(m.amount, currency),
        order,
        or_dash(CellKind::Text, m.reason),
        or_dash(CellKind::Text, m.made_by),
    ])
}

fn card_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|id| !id.is_empty())
        .ok_or_else(|| Error::invalid("giftcards: this action needs a card"))
}

impl GiftcardsAdmin {
    async fn shown(&self, req: &PanelQuery) -> Result<CardRow, Error> {
        match &req.entity {
            Some(e) if e.kind == KIND => self.one(&e.id).await,
            _ => Err(Error::invalid("giftcards: this panel needs a card")),
        }
    }

    pub(super) async fn card_panel(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            HEADER => self.header(req).await,
            STATE => self.state(req).await,
            FACTS => self.facts(req).await,
            sale::SALE => self.sale(&self.shown(req).await?.id).await,
            LEDGER => self.ledger(req).await,
            CHANGES => self.changes(req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn header(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let c = self.shown(req).await?;
        Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
            title: format!("Gift card {}", c.number),
            crumb: Some(c.number.clone()),
            subtitle: format!("{} · made {} UTC", c.origin_words(), c.created),
            status: Some(c.state_cell()),
            badges: Vec::new(),
            avatar_seed: c.id,
        })))
    }

    async fn state(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let c = self.shown(req).await?;
        let actions: &[&str] = match c.state.as_str() {
            "closed" => &[],
            "blocked" => &[UNBLOCK, CORRECT],
            _ => &[BLOCK, CORRECT],
        };
        let since = c.closed.as_ref().or(c.blocked.as_ref()).or(c.owned.as_ref());
        let since = since.unwrap_or(&c.created).clone();
        let row = Row {
            item: Some(c.id.clone()),
            actions: actions.iter().map(|a| (*a).to_owned()).collect(),
            ..plain_row(vec![
                c.state_cell(),
                text(CellKind::Time, since),
                sum(c.balance, &c.currency),
                sum(c.held, &c.currency),
            ])
        };
        let columns = vec![
            column("state", "State", CellKind::Badge),
            column("since", "Since (UTC)", CellKind::Time),
            column("left", "On the card", CellKind::Mono),
            column("held", "Held by orders", CellKind::Mono),
        ];
        let page = PageInfo {
            next_cursor: None,
            size: 1,
            total: Some(1),
        };
        let mut body = table(columns, vec![row], page, Noun::new("card", "cards"));
        body.note = (c.state == "closed").then(|| "The card is closed for good; nothing can be changed.".to_owned());
        Ok(body)
    }

    async fn facts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let c = self.shown(req).await?;
        Ok(properties(vec![
            ("Number", text(CellKind::Mono, c.number.clone())),
            ("Belongs to", c.owner_cell()),
            ("Made with", sum(c.value, &c.currency)),
            ("Comes from", text(CellKind::Text, c.origin_words())),
            ("Made (UTC)", text(CellKind::Time, c.created.clone())),
            ("Added to the account (UTC)", or_dash(CellKind::Time, c.owned)),
        ]))
    }

    async fn ledger(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let c = self.shown(req).await?;
        let before = decode_cursor(req.cursor.as_deref().unwrap_or(""))?;
        let mut rows: Vec<LedgerRow> = sqlx::query_as(LEDGER_SQL)
            .bind(&c.id)
            .bind(before.unwrap_or(i64::MAX))
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        let more = rows.len() > PAGE_SIZE;
        rows.truncate(PAGE_SIZE);
        let page = PageInfo {
            next_cursor: rows.last().filter(|_| more).map(|last| last.id.to_string()),
            size: PAGE_SIZE as u32,
            total: None,
        };
        let columns = vec![
            column("at", "When (UTC)", CellKind::Time),
            column("kind", "What", CellKind::Label),
            column("amount", "Amount", CellKind::Mono),
            column("order", "Order", CellKind::Mono),
            wide("reason", "Why"),
            column("by", "Made by", CellKind::Text),
        ];
        let rows = rows.into_iter().map(|m| ledger_row(m, &c.currency)).collect();
        Ok(table(columns, rows, page, Noun::new("line", "lines")))
    }

    async fn changes(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let c = self.shown(req).await?;
        let rows: Vec<(String, String, String, String)> = sqlx::query_as(CHANGES_SQL)
            .bind(&c.id)
            .bind(PAGE_SIZE as i64)
            .fetch_all(&self.pool)
            .await
            .map_err(unavailable)?;
        if rows.is_empty() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "The card was never blocked".to_owned(),
                detail: String::new(),
            }));
        }
        let columns = vec![
            column("at", "When (UTC)", CellKind::Time),
            column("operator", "Operator", CellKind::Text),
            column("change", "Change", CellKind::Badge),
            wide("reason", "Why"),
        ];
        let rows = rows.into_iter().map(|(at, operator, change, reason)| {
            plain_row(vec![
                text(CellKind::Time, at),
                text(CellKind::Text, operator),
                badge(&change, None),
                text(CellKind::Text, reason),
            ])
        });
        let page = PageInfo {
            next_cursor: None,
            size: PAGE_SIZE as u32,
            total: None,
        };
        let mut body = table(columns, rows.collect(), page, Noun::new("change", "changes"));
        body.note = Some(format!("The latest {PAGE_SIZE}"));
        Ok(body)
    }

    pub(super) async fn card_form(&self, req: &PrepareCall) -> Result<FormSpec, Error> {
        let action = req.action.as_str();
        if ![BLOCK, UNBLOCK, CORRECT].contains(&action) {
            return Err(Error::not_found(format!("{MODULE} prepares no action {action:?}")));
        }
        let c = self.one(card_item(req.item.as_deref())?).await?;
        if c.closed.is_some() {
            return Err(Error::conflict(CLOSED));
        }
        Ok(match action {
            CORRECT => correction_form(&c.currency, c.balance, c.last_movement),
            _ => block_form(action == BLOCK, c.last_change),
        })
    }

    pub(super) async fn change_card(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        match req.action.as_str() {
            BLOCK => self.set_blocked(req, true).await,
            UNBLOCK => self.set_blocked(req, false).await,
            CORRECT => self.correct(req).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn set_blocked(&self, req: &InvokeCall, block: bool) -> Result<InvokeOutcome, Error> {
        let id = card_item(req.item.as_deref())?;
        let seen = seen(req)?;
        let reason = match reason(req) {
            Ok(reason) => reason,
            Err(wrong) => return Ok(InvokeOutcome::FieldErrors(wrong)),
        };
        let (outcome, latest): (String, Option<i64>) =
            sqlx::query_as("SELECT outcome, latest FROM giftcards.set_blocked($1, $2, $3, $4, $5)")
                .bind(id)
                .bind(block)
                .bind(seen)
                .bind(reason)
                .bind(&req.operator)
                .fetch_one(&self.pool)
                .await
                .map_err(unavailable)?;
        let state = if block { "blocked" } else { "unblocked" };
        match outcome.as_str() {
            "done" => Ok(done(format!("The card is {state}"), None)),
            "already" => Ok(InvokeOutcome::NoOp {
                message: format!("The card is {state} already"),
            }),
            "changed" => Ok(InvokeOutcome::Conflict {
                current_revision: latest.unwrap_or(0).max(0) as u64,
            }),
            other => Err(cannot_change(other)),
        }
    }

    async fn correct(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let c = self.one(card_item(req.item.as_deref())?).await?;
        let (seen, request_id) = (seen(req)?, request_id(req)?);
        let sign = match entered(req, FIELD_DIRECTION) {
            ADD => 1,
            TAKE => -1,
            _ => return Ok(refused(FIELD_DIRECTION, "choose what to do")),
        };
        let (amount, reason) = match (amount(req, &c.currency), reason(req)) {
            (Ok(amount), Ok(reason)) => (sign * amount, reason),
            (Err(wrong), _) | (_, Err(wrong)) => return Ok(InvokeOutcome::FieldErrors(wrong)),
        };
        let (outcome, balance, latest): (String, Option<i64>, Option<i64>) = sqlx::query_as(
            "SELECT outcome, balance, latest FROM giftcards.correct_card($1, 'correction/' || $2, $3, $4, $5, $6)",
        )
        .bind(&c.id)
        .bind(request_id)
        .bind(amount)
        .bind(seen)
        .bind(reason)
        .bind(&req.operator)
        .fetch_one(&self.pool)
        .await
        .map_err(unavailable)?;
        let left = money(balance.unwrap_or(0).into(), &c.currency, false);
        match outcome.as_str() {
            "made" => Ok(done(format!("Corrected, there is {left} on the card now"), None)),
            "repeated" => Ok(InvokeOutcome::NoOp {
                message: format!("This correction was made before, there is {left} on the card"),
            }),
            "key taken" => Err(Error::conflict(
                "this form has made another correction already; open it again",
            )),
            "changed" => Ok(InvokeOutcome::Conflict {
                current_revision: latest.unwrap_or(0).max(0) as u64,
            }),
            "below zero" => Ok(refused(FIELD_VALUE, format!("there is only {left} on the card"))),
            other => Err(cannot_change(other)),
        }
    }
}

fn cannot_change(outcome: &str) -> Error {
    match outcome {
        "closed" => Error::conflict(CLOSED),
        "no card" => Error::not_found("giftcards: no such card"),
        other => {
            tracing::error!(outcome = other, "giftcards: changing a card gave an unknown answer");
            Error::internal("giftcards: the card was not changed")
        }
    }
}

#[cfg(test)]
#[path = "admin_card_tests.rs"]
mod tests;
