//! The page of one return, the `return` entity: its facts and lines, the queue's moves, its refunds, the note it was
//! opened with, and its history.
//! No panel is cached, so the portal keeps no text of a deleted user.

use super::return_order::{extras_of, EXTRAS_UNREAD, EXTRA_TEXTS_GONE};
use super::return_refund::RETURN_REFUNDS;
use super::returns::{offered_on_page, price, return_ref, user_cell, words, ReturnRow, ERP_NOTE, RETURN_KIND};
use super::*;
use crate::service::is_uuid_text;

pub(crate) const RETURN_HEADER: &str = "return.header";
pub(crate) const RETURN_FACTS: &str = "return.facts";
pub(crate) const RETURN_MOVES: &str = "return.moves";
pub(crate) const RETURN_LINES: &str = "return.lines";
pub(crate) const RETURN_NOTE: &str = "return.note";
pub(crate) const RETURN_HISTORY: &str = "return.history";
const TAB: &str = "overview";

const TEXTS_GONE: &str = "The customer's account was deleted, and the note and the operator's texts with it.";

const LINES_SQL: &str = "\
SELECT line_index, title, quantity, unit_price FROM shipping.return_lines WHERE return_id = $1 ORDER BY line_index";

/// The texts of a deleted user are hidden before the purge empties them.
const HISTORY_SQL: &str = "\
SELECT c.seq, c.state, c.made_by, c.operator, c.cause, t.text, \
       to_char(c.at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS at \
  FROM shipping.returns r \
  JOIN shipping.return_changes c ON c.return_id = r.id \
  LEFT JOIN shipping.return_texts t ON t.return_id = c.return_id AND t.seq = c.seq \
        AND NOT EXISTS (SELECT 1 FROM shipping.purged_users p WHERE p.user_id = r.user_id) \
 WHERE r.id = $1 ORDER BY c.seq DESC";

#[derive(sqlx::FromRow)]
struct LineRow {
    line_index: i32,
    title: String,
    quantity: i64,
    unit_price: i64,
}

#[derive(sqlx::FromRow)]
struct ChangeRow {
    seq: i32,
    state: String,
    made_by: String,
    operator: Option<String>,
    cause: Option<String>,
    text: Option<String>,
    at: String,
}

impl ChangeRow {
    fn who(&self) -> String {
        match &self.operator {
            Some(login) => format!("{} {login}", self.made_by),
            None => self.made_by.clone(),
        }
    }
}

fn return_tone(state: &str) -> Option<Tone> {
    match state {
        "requested" | "received" => Some(Tone::Warn),
        "accepted" | "refund_asked" => Some(Tone::Info),
        "refunded" => Some(Tone::Ok),
        "rejected" | "stopped" => Some(Tone::Err),
        _ => None,
    }
}

pub(super) fn return_kind() -> EntityKindDecl {
    EntityKindDecl {
        kind: RETURN_KIND.to_string(),
        label: "Return".to_string(),
        icon: "refresh".to_string(),
    }
}

pub(super) fn return_page() -> [ContributionDecl; 7] {
    let placed = |id: &str, point: Point, order: i32, title: &str| ContributionDecl {
        point,
        cache_ttl_s: None,
        ..contribution(id, order, title)
    };
    let tab = || Point::EntityTab {
        kind: RETURN_KIND.to_string(),
        tab: TAB.to_string(),
        tab_label: "Overview".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    [
        placed(RETURN_HEADER, Point::EntityHeader(RETURN_KIND.to_string()), 0, "Return"),
        placed(RETURN_FACTS, tab(), 0, "Return"),
        placed(RETURN_MOVES, tab(), 5, "State"),
        placed(RETURN_REFUNDS, tab(), 7, "Refunds"),
        placed(RETURN_LINES, tab(), 10, "Products"),
        placed(RETURN_NOTE, tab(), 20, "Note"),
        placed(RETURN_HISTORY, tab(), 30, "History"),
    ]
}

/// A table that is shown whole.
pub(super) fn whole_table(columns: Vec<Column>, rows: Vec<Row>, noun: Option<Noun>) -> PanelBody {
    let count = rows.len();
    PanelBody::new(Primitive::DataTable(DataTable {
        columns,
        rows,
        page: PageInfo {
            next_cursor: None,
            size: count as u32,
            total: noun.is_some().then_some(count as u64),
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: noun,
    }))
}

fn change_entry(c: ChangeRow) -> TimelineEntry {
    let summary = match (c.seq, c.made_by.as_str(), c.cause.as_deref()) {
        (1, "operator", _) => "Opened for the customer.".to_string(),
        (_, _, None) => String::new(),
        (_, _, Some("refund")) => "The whole payment was refunded.".to_string(),
        (_, _, Some("chargeback")) => "The payment was charged back.".to_string(),
        (_, _, Some("given_back")) => "The whole payment was given back.".to_string(),
        (_, _, Some(other)) => words(other),
    };
    TimelineEntry {
        actor: Some(text(CellKind::Text, c.who())),
        title: Some(words(&c.state)),
        verb: String::new(),
        target: None,
        summary,
        badges: Vec::new(),
        // The first text is the note, which has its own panel.
        detail: c.text.filter(|_| c.seq > 1),
        icon: "activity".to_string(),
        tone: return_tone(&c.state),
        at: c.at,
    }
}

impl ShippingAdmin {
    pub(super) async fn shown_return(&self, req: &PanelQuery) -> Result<ReturnRow, Error> {
        let id = match &req.entity {
            Some(e) if e.kind == RETURN_KIND => &e.id,
            _ => return Err(Error::invalid("shipping: this panel needs a return")),
        };
        let found = if is_uuid_text(id) {
            self.find_return(id).await?
        } else {
            None
        };
        found.ok_or_else(|| Error::not_found("shipping: no such return"))
    }

    async fn changes(&self, id: &str) -> Result<Vec<ChangeRow>, Error> {
        sqlx::query_as(HISTORY_SQL)
            .bind(id)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)
    }

    pub(super) async fn return_header(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
            title: "Return".to_string(),
            crumb: Some(r.id.clone()),
            subtitle: format!("order {} · asked {} UTC", r.order_id, r.asked),
            status: Some(toned(CellKind::Badge, words(&r.state), return_tone(&r.state))),
            badges: Vec::new(),
            avatar_seed: r.id,
        })))
    }

    pub(super) async fn return_facts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        let items = [
            ("Order", text(CellKind::Mono, r.order_id)),
            ("Buyer", user_cell(&r.user_id, r.user_gone)),
            ("Reason", text(CellKind::Text, words(&r.reason))),
            (
                "Value of the products",
                text(CellKind::Mono, price(r.value, &r.currency)),
            ),
            (
                "Delivery price of the order",
                text(CellKind::Mono, price(r.delivery_price, &r.currency)),
            ),
            ("Asked", text(CellKind::Time, r.asked)),
            ("Changed", text(CellKind::Time, r.changed)),
        ];
        let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
            items: items.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            columns: 2,
            item: None,
            code: None,
        }));
        body.foot = Some(ERP_NOTE.to_string());
        Ok(body)
    }

    pub(super) async fn return_moves(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        let row = Row {
            entity: None,
            cells: vec![
                toned(CellKind::Badge, words(&r.state), return_tone(&r.state)),
                text(CellKind::Time, r.changed),
            ],
            highlight: false,
            actions: offered_on_page(&r.state),
            item: Some(r.id),
        };
        let columns = vec![
            column("state", "State", CellKind::Badge, Align::Left),
            column("since", "Since", CellKind::Time, Align::Left),
        ];
        Ok(whole_table(columns, vec![row], None))
    }

    pub(super) async fn return_lines(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        let lines = sqlx::query_as(LINES_SQL).bind(&r.id).fetch_all(&self.svc.pool);
        let (lines, order) = tokio::join!(lines, self.order_behind(&r));
        let lines: Vec<LineRow> = lines.map_err(internal)?;
        let rows = lines
            .into_iter()
            .map(|l| {
                let extras = match &order {
                    None => text(CellKind::Text, "not known now"),
                    Some(order) => match extras_of(order, &r, l.line_index) {
                        none if none.is_empty() => dash(),
                        extras => text(CellKind::Text, extras.join(", ")),
                    },
                };
                Row {
                    entity: None,
                    cells: vec![
                        text(CellKind::Number, l.line_index.to_string()),
                        text(CellKind::Text, l.title),
                        extras,
                        text(CellKind::Number, thousands(l.quantity)),
                        text(CellKind::Mono, price(l.unit_price, &r.currency)),
                    ],
                    highlight: false,
                    item: None,
                    actions: Vec::new(),
                }
            })
            .collect();
        let columns = vec![
            column("line", "Order line", CellKind::Number, Align::Left),
            Column {
                wrap: true,
                ..column("product", "Product", CellKind::Text, Align::Left)
            },
            Column {
                wrap: true,
                ..column("extras", "Extras of each piece", CellKind::Text, Align::Left)
            },
            column("pieces", "Pieces", CellKind::Number, Align::Right),
            column("price", "Price of one", CellKind::Mono, Align::Right),
        ];
        let mut body = whole_table(columns, rows, Some(Noun::new("line", "lines")));
        let mut foot = vec!["The price of one is what was paid for it with its extras, such as an engraving."];
        match &order {
            None => foot.push(EXTRAS_UNREAD),
            Some(o) if r.user_gone && o.extras_total.is_some() => foot.push(EXTRA_TEXTS_GONE),
            Some(_) => {}
        }
        body.foot = Some(foot.join(" "));
        Ok(body)
    }

    pub(super) async fn return_note(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        let first = self.changes(&r.id).await?.pop();
        let empty = |title: &str, detail: &str| {
            PanelBody::new(Primitive::Empty {
                title: title.to_string(),
                detail: detail.to_string(),
            })
        };
        if r.user_gone {
            return Ok(empty("The note is gone", TEXTS_GONE));
        }
        let written = first.and_then(|c| Some((c.who(), c.text?)));
        let Some((who, note)) = written else {
            return Ok(empty("No note", "The return was opened without a note."));
        };
        Ok(PanelBody::new(Primitive::PropertyList(PropertyList {
            items: vec![("Written by".to_string(), text(CellKind::Text, who))],
            columns: 1,
            item: None,
            code: Some(note),
        })))
    }

    pub(super) async fn return_history(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let r = self.shown_return(req).await?;
        let mut body = PanelBody::new(Primitive::Timeline(Timeline {
            entries: self.changes(&r.id).await?.into_iter().map(change_entry).collect(),
            cursor_before: None,
            live: false,
            days: true,
            date_only: false,
        }));
        let foot = if r.user_gone {
            TEXTS_GONE
        } else {
            "The customer reads the texts too."
        };
        body.foot = Some(foot.to_string());
        Ok(body)
    }
}

pub(super) fn return_link(id: &str) -> Link {
    Link::Entity(return_ref(id))
}

#[cfg(test)]
#[path = "admin_return_page_tests.rs"]
pub(crate) mod tests;
