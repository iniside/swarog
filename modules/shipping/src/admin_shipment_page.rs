//! The page of one shipment, the `shipment` entity whose id is the order's: its facts, its parcel with what the carrier
//! told, and its records; and the list of the parcels that need an operator.
//! No panel is cached, so the portal keeps nothing of a deleted user's parcel.

use super::parcel_actions::{MARK_SEEN, SHIPMENT_ACTIONS};
use super::return_page::whole_table;
use super::returns::{user_cell, words};
use super::*;
use crate::present::present_of;
use crate::service::is_uuid_text;
use shippingapi::Present;

pub(crate) const SHIPMENT_KIND: &str = "shipment";
pub(crate) const SHIPMENT_HEADER: &str = "shipment.header";
pub(crate) const SHIPMENT_FACTS: &str = "shipment.facts";
pub(crate) const SHIPMENT_PARCEL: &str = "shipment.parcel";
pub(crate) const SHIPMENT_EVENTS: &str = "shipment.events";
pub(crate) const SHIPMENT_RECORDS: &str = "shipment.records";
/// The list on the Shipping page.
pub(crate) const PARCELS: &str = "parcels.attention";
const TAB: &str = "overview";
const ROWS_CAP: i64 = 200;

const PARCEL_GONE: &str = "The customer's account was deleted, and the parcel with it.";

macro_rules! utc {
    ($at:literal) => {
        concat!("to_char((", $at, ") AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')")
    };
}

/// Why the parcel `p` was put on the list, NULL when it was not. The state of a parcel that is not believed is
/// somebody else's, so that reason comes first.
macro_rules! reason {
    () => {
        "CASE WHEN p.doubted_at IS NOT NULL THEN 'doubted' WHEN p.gave_up_at IS NOT NULL THEN 'gave_up' \
              WHEN p.state = 'returned' THEN 'returned' END"
    };
}

/// Whether the parcel `p` of the shipment `s` waits for an operator. The first line is that of
/// `parcels_attention_idx`.
macro_rules! waits {
    () => {
        "p.replaced_at IS NULL AND p.seen_at IS NULL \
         AND (p.state = 'returned' OR p.gave_up_at IS NOT NULL OR p.doubted_at IS NOT NULL) \
         AND s.status = 'shipped' AND s.tracking = p.tracking \
         AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id) \
         AND NOT EXISTS (SELECT 1 FROM shipping.order_facts f \
                          WHERE f.order_id = s.order_id AND f.refunded_at IS NOT NULL)"
    };
}

/// Takes the parcel `$1` off the list for the operator `$2`.
pub(super) const SEEN_SQL: &str = concat!(
    "UPDATE shipping.parcels p SET seen_at = now(), seen_by = $2, updated_at = now() \
       FROM shipping.shipments s WHERE p.id = $1 AND s.order_id = p.order_id AND ",
    waits!()
);

const SHIPMENT_SQL: &str = concat!(
    "SELECT s.order_id, s.user_id, s.status, s.tracking, \
            EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id) AS user_gone, \
            a.recipient, a.city, a.country, l.name || ' (' || l.code || ')' AS locker, \
            g.message, to_char(g.wished_on, 'YYYY-MM-DD') AS wished_day, g.hide_prices, ",
    utc!("f.paid_at"),
    " AS paid, ",
    utc!("f.refunded_at"),
    " AS refunded, ",
    utc!("s.updated_at"),
    " AS updated \
       FROM shipping.shipments s \
       LEFT JOIN shipping.addresses a ON a.order_id = s.order_id \
       LEFT JOIN shipping.order_lockers l ON l.order_id = s.order_id \
       LEFT JOIN shipping.order_presents g ON g.order_id = s.order_id \
       LEFT JOIN shipping.order_facts f ON f.order_id = s.order_id \
      WHERE s.order_id = $1"
);

/// The parcel of the number the shipment has now.
const PARCEL_SQL: &str = concat!(
    "SELECT p.id, p.carrier, p.tracking, p.state, ",
    utc!("p.state_at"),
    " AS state_at, ",
    utc!("p.estimated_at"),
    " AS estimated, p.page_url, ",
    utc!("p.answered_at"),
    " AS answered, p.number_known, p.last_error, ",
    utc!("p.last_error_at"),
    " AS error_at, p.attempts, p.next_ask_at IS NOT NULL AS followed, ",
    reason!(),
    " AS reason, COALESCE(",
    waits!(),
    ", false) AS waits, ",
    utc!("p.seen_at"),
    " AS seen, p.seen_by \
       FROM shipping.parcels p JOIN shipping.shipments s ON s.order_id = p.order_id \
      WHERE p.order_id = $1 AND p.replaced_at IS NULL AND p.tracking = s.tracking"
);

const TOLD_SQL: &str = concat!(
    "SELECT ",
    utc!("e.happened_at"),
    ", e.state, e.word, e.place, count(*) OVER () \
       FROM shipping.parcels p \
       JOIN shipping.shipments s ON s.order_id = p.order_id \
       JOIN shipping.parcel_events e ON e.parcel_id = p.id \
      WHERE p.order_id = $1 AND p.replaced_at IS NULL AND p.tracking = s.tracking \
        AND NOT EXISTS (SELECT 1 FROM shipping.purged_users u WHERE u.user_id = s.user_id) \
      ORDER BY e.happened_at DESC, e.seq DESC LIMIT $2"
);

const RECORDS_SQL: &str = concat!(
    "SELECT ",
    utc!("r.created_at"),
    ", r.status, r.tracking, r.source, count(*) OVER () \
       FROM shipping.status_records r WHERE r.order_id = $1 \
      ORDER BY r.created_at DESC, r.idempotency_key LIMIT $2"
);

const ATTENTION_SQL: &str = concat!(
    "SELECT p.order_id, s.user_id, ",
    reason!(),
    ", p.carrier, p.tracking, ",
    utc!("COALESCE(p.doubted_at, p.gave_up_at, p.state_at)"),
    ", ",
    utc!("p.answered_at"),
    ", count(*) OVER (), p.id \
       FROM shipping.parcels p JOIN shipping.shipments s ON s.order_id = p.order_id \
      WHERE ",
    waits!(),
    " ORDER BY COALESCE(p.doubted_at, p.gave_up_at, p.state_at), p.order_id LIMIT $1"
);

type AttentionRow = (
    String,
    String,
    String,
    String,
    String,
    String,
    Option<String>,
    i64,
    String,
);

#[derive(sqlx::FromRow)]
pub(super) struct ShipmentFacts {
    pub(super) order_id: String,
    user_id: String,
    pub(super) status: String,
    pub(super) tracking: String,
    pub(super) user_gone: bool,
    recipient: Option<String>,
    city: Option<String>,
    country: Option<String>,
    locker: Option<String>,
    message: Option<String>,
    wished_day: Option<String>,
    hide_prices: Option<bool>,
    paid: Option<String>,
    refunded: Option<String>,
    updated: String,
}

#[derive(sqlx::FromRow)]
pub(super) struct ParcelFacts {
    pub(super) id: String,
    pub(super) carrier: String,
    tracking: String,
    state: Option<String>,
    state_at: Option<String>,
    estimated: Option<String>,
    page_url: Option<String>,
    answered: Option<String>,
    number_known: Option<bool>,
    last_error: Option<String>,
    error_at: Option<String>,
    attempts: i32,
    followed: bool,
    pub(super) reason: Option<String>,
    pub(super) waits: bool,
    seen: Option<String>,
    seen_by: Option<String>,
}

pub(super) fn reason_label(reason: &str) -> &'static str {
    match reason {
        "doubted" => "not believed",
        "gave_up" => "given up",
        _ => "returned",
    }
}

fn reason_note(reason: &str, waits: bool) -> &'static str {
    match reason {
        "doubted" => {
            "An event is from more than a day before the shipment, so the number is likely of somebody else's parcel. \
             It delivers nothing, and the customer is not told of it."
        }
        "gave_up" => "The carrier told no end of the way in time, so nobody asks about the parcel any more.",
        _ if waits => "The parcel went back to the sender. The order stays shipped until somebody decides about it.",
        _ => "The parcel went back to the sender.",
    }
}

fn parcel_state(state: Option<&str>) -> Cell {
    let Some(state) = state else {
        return dash();
    };
    let tone = match state {
        "delivered" => Tone::Ok,
        "attempt_failed" | "returning" => Tone::Warn,
        "returned" => Tone::Err,
        _ => Tone::Info,
    };
    toned(CellKind::Badge, words(state), Some(tone))
}

fn or_dash(kind: CellKind, value: Option<String>) -> Cell {
    value.filter(|v| !v.is_empty()).map_or_else(dash, |v| text(kind, v))
}

pub(super) fn empty(title: &str, detail: &str) -> PanelBody {
    PanelBody::new(Primitive::Empty {
        title: title.to_string(),
        detail: detail.to_string(),
    })
}

fn properties(items: Vec<(&str, Cell)>) -> PanelBody {
    PanelBody::new(Primitive::PropertyList(PropertyList {
        items: items.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        columns: 2,
        item: None,
        code: None,
    }))
}

/// What whoever packs a present has to know.
fn present_items(present: Present) -> [(&'static str, Cell); 3] {
    let prices = if present.hide_prices {
        toned(CellKind::Badge, "no prices in the parcel", Some(Tone::Warn))
    } else {
        text(CellKind::Text, "as in any order")
    };
    [
        ("Message of the present", or_dash(CellKind::Text, Some(present.message))),
        ("Wished day, not a promise", or_dash(CellKind::Text, present.wished_day)),
        ("Prices of the present", prices),
    ]
}

/// A table of the newest rows of `total`.
fn capped(columns: Vec<Column>, rows: Vec<Row>, noun: Noun, total: i64) -> PanelBody {
    let mut body = whole_table(columns, rows, Some(noun));
    if let Primitive::DataTable(table) = &mut body.primitive {
        table.page.total = Some(total.max(0) as u64);
    }
    body
}

fn plain_row(cells: Vec<Cell>) -> Row {
    Row {
        entity: None,
        cells,
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

pub(super) fn shipment_ref(order_id: &str) -> EntityRef {
    EntityRef {
        kind: SHIPMENT_KIND.to_string(),
        id: order_id.to_string(),
    }
}

pub(super) fn shipment_kind() -> EntityKindDecl {
    EntityKindDecl {
        kind: SHIPMENT_KIND.to_string(),
        label: "Shipment".to_string(),
        icon: "send".to_string(),
    }
}

pub(super) fn shipment_page() -> [ContributionDecl; 6] {
    let placed = |id: &str, point: Point, order: i32, title: &str| ContributionDecl {
        point,
        cache_ttl_s: None,
        ..contribution(id, order, title)
    };
    let tab = || Point::EntityTab {
        kind: SHIPMENT_KIND.to_string(),
        tab: TAB.to_string(),
        tab_label: "Overview".to_string(),
        columns: 1,
        params: Vec::new(),
    };
    [
        placed(
            SHIPMENT_HEADER,
            Point::EntityHeader(SHIPMENT_KIND.to_string()),
            0,
            "Shipment",
        ),
        placed(SHIPMENT_FACTS, tab(), 0, "Shipment"),
        placed(SHIPMENT_PARCEL, tab(), 10, "Parcel"),
        placed(SHIPMENT_ACTIONS, tab(), 15, "Actions"),
        placed(SHIPMENT_EVENTS, tab(), 20, "What the carrier told"),
        placed(SHIPMENT_RECORDS, tab(), 30, "Records"),
    ]
}

pub(super) fn parcels_list() -> ContributionDecl {
    ContributionDecl {
        cache_ttl_s: None,
        ..contribution(PARCELS, 15, "Parcels needing attention")
    }
}

fn attention_row(r: AttentionRow) -> Row {
    let (order_id, user_id, reason, carrier, tracking, since, answered, _, parcel_id) = r;
    Row {
        entity: Some(shipment_ref(&order_id)),
        item: Some(parcel_id),
        actions: vec![MARK_SEEN.to_string()],
        ..plain_row(vec![
            text(CellKind::Mono, order_id),
            toned(CellKind::Badge, reason_label(&reason), Some(Tone::Err)),
            text(CellKind::Text, carrier),
            text(CellKind::Mono, tracking),
            user_cell(&user_id, false),
            text(CellKind::Time, since),
            or_dash(CellKind::Time, answered),
        ])
    }
}

impl ShippingAdmin {
    pub(super) async fn shown_shipment(&self, req: &PanelQuery) -> Result<ShipmentFacts, Error> {
        let id = match &req.entity {
            Some(e) if e.kind == SHIPMENT_KIND => &e.id,
            _ => return Err(Error::invalid("shipping: this panel needs a shipment")),
        };
        let found = if is_uuid_text(id) {
            sqlx::query_as(SHIPMENT_SQL)
                .bind(id)
                .fetch_optional(&self.svc.pool)
                .await
                .map_err(internal)?
        } else {
            None
        };
        found.ok_or_else(|| Error::not_found("shipping: no such shipment"))
    }

    pub(super) async fn shipment_header(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown_shipment(req).await?;
        Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
            title: "Shipment".to_string(),
            crumb: Some(s.order_id.clone()),
            subtitle: format!("order {} · updated {} UTC", s.order_id, s.updated),
            status: Some(toned(CellKind::Badge, s.status.clone(), status_tone(&s.status))),
            badges: Vec::new(),
            avatar_seed: s.order_id,
        })))
    }

    pub(super) async fn shipment_facts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown_shipment(req).await?;
        let present = present_of(s.message, s.wished_day, s.hide_prices).filter(|_| !s.user_gone);
        let mut items = vec![
            ("Order", text(CellKind::Mono, s.order_id)),
            ("Buyer", user_cell(&s.user_id, s.user_gone)),
            (
                "Tracking",
                or_dash(CellKind::Mono, (!s.user_gone).then_some(s.tracking)),
            ),
            (
                "Ship to",
                ship_to(s.user_gone, s.recipient, s.city, s.country, s.locker),
            ),
            ("Paid", or_dash(CellKind::Time, s.paid)),
            ("Whole payment given back", or_dash(CellKind::Time, s.refunded)),
        ];
        items.extend(present.into_iter().flat_map(present_items));
        Ok(properties(items))
    }

    /// Why an order has no parcel now.
    fn no_parcel(&self, s: &ShipmentFacts) -> &'static str {
        if s.user_gone {
            PARCEL_GONE
        } else if self.svc.carrier.name().is_none() {
            "No carrier is set, so nobody asks about parcels."
        } else if s.refunded.is_some() {
            "The whole payment was given back, so nobody asks about the parcel."
        } else if s.status == "awaiting" {
            "The order gets its parcel when it is shipped with a tracking number."
        } else if s.tracking.trim().is_empty() {
            "The shipment has no tracking number."
        } else {
            "Nobody asked the carrier about this number."
        }
    }

    /// The parcel of the number the shipment has now; none is told of a deleted user.
    pub(super) async fn parcel_of(&self, s: &ShipmentFacts) -> Result<Option<ParcelFacts>, Error> {
        if s.user_gone {
            return Ok(None);
        }
        sqlx::query_as(PARCEL_SQL)
            .bind(&s.order_id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)
    }

    pub(super) async fn shipment_parcel(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown_shipment(req).await?;
        let Some(p) = self.parcel_of(&s).await? else {
            return Ok(empty("No parcel", self.no_parcel(&s)));
        };
        let mut answered = p
            .answered
            .map_or_else(|| text(CellKind::Text, "none yet"), |at| text(CellKind::Time, at));
        if p.number_known == Some(false) {
            answered.more.push(toned(
                CellKind::Badge,
                "the carrier does not know the number",
                Some(Tone::Warn),
            ));
        }
        let error = p.last_error.map_or_else(dash, |error| Cell {
            more: p
                .error_at
                .into_iter()
                .map(|at| format!("{at}, questions without an answer: {}", p.attempts))
                .map(|line| text(CellKind::Muted, line))
                .collect(),
            ..toned(CellKind::Text, error, Some(Tone::Err))
        });
        let attention = p.reason.as_deref().map_or_else(dash, |reason| Cell {
            more: p
                .seen
                .map(|at| {
                    text(
                        CellKind::Muted,
                        format!("seen by {} {at}", p.seen_by.unwrap_or_default()),
                    )
                })
                .into_iter()
                .collect(),
            ..toned(CellKind::Badge, reason_label(reason), p.waits.then_some(Tone::Err))
        });
        let mut notes: Vec<String> = p.reason.iter().map(|r| reason_note(r, p.waits).to_string()).collect();
        if p.followed && self.svc.carrier.name() != Some(p.carrier.as_str()) {
            notes.push(format!(
                "{} is not the carrier that is set now, so nobody asks about this parcel and it stays as it was last told.",
                p.carrier
            ));
        }
        let mut body = properties(vec![
            ("Carrier", text(CellKind::Text, p.carrier)),
            ("Number", text(CellKind::Mono, p.tracking)),
            ("State", parcel_state(p.state.as_deref())),
            ("In this state since", or_dash(CellKind::Time, p.state_at)),
            ("Estimated delivery", or_dash(CellKind::Time, p.estimated)),
            ("Last answer", answered),
            ("Error since that answer", error),
            ("Needs attention", attention),
            ("The carrier's page", or_dash(CellKind::Mono, p.page_url)),
        ]);
        body.foot = (!notes.is_empty()).then(|| notes.join(" "));
        Ok(body)
    }

    pub(super) async fn shipment_events(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown_shipment(req).await?;
        let events: Vec<(String, Option<String>, String, String, i64)> = sqlx::query_as(TOLD_SQL)
            .bind(&s.order_id)
            .bind(ROWS_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let Some(total) = events.first().map(|e| e.4) else {
            let detail = if s.user_gone {
                PARCEL_GONE
            } else {
                "The carrier told of nothing that happened to a parcel of this number."
            };
            return Ok(empty("No events", detail));
        };
        let columns = vec![
            column("at", "Time", CellKind::Time, Align::Left),
            column("state", "State", CellKind::Badge, Align::Left),
            Column {
                wrap: true,
                ..column("word", "The carrier's word", CellKind::Mono, Align::Left)
            },
            column("place", "Place", CellKind::Text, Align::Left),
        ];
        let rows = events
            .into_iter()
            .map(|(at, state, word, place, _)| {
                plain_row(vec![
                    text(CellKind::Time, at),
                    parcel_state(state.as_deref()),
                    or_dash(CellKind::Mono, Some(word)),
                    or_dash(CellKind::Text, Some(place)),
                ])
            })
            .collect();
        Ok(capped(columns, rows, Noun::new("event", "events"), total))
    }

    pub(super) async fn shipment_records(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown_shipment(req).await?;
        let records: Vec<(String, String, String, String, i64)> = sqlx::query_as(RECORDS_SQL)
            .bind(&s.order_id)
            .bind(ROWS_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let Some(total) = records.first().map(|r| r.4) else {
            return Ok(empty("No records", "Nobody has moved the shipment yet."));
        };
        let gone = s.user_gone;
        let columns = vec![
            column("at", "Time", CellKind::Time, Align::Left),
            column("status", "Status", CellKind::Badge, Align::Left),
            column("tracking", "Tracking", CellKind::Mono, Align::Left),
            column("source", "Recorded by", CellKind::Text, Align::Left),
        ];
        let rows = records
            .into_iter()
            .map(|(at, status, tracking, source, _)| {
                plain_row(vec![
                    text(CellKind::Time, at),
                    toned(CellKind::Badge, status.clone(), status_tone(&status)),
                    or_dash(CellKind::Mono, (!gone).then_some(tracking)),
                    text(CellKind::Text, source),
                ])
            })
            .collect();
        Ok(capped(columns, rows, Noun::new("record", "records"), total))
    }

    pub(super) async fn parcels_attention(&self) -> Result<PanelBody, Error> {
        let rows: Vec<AttentionRow> = sqlx::query_as(ATTENTION_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.7);
        let mut body = if rows.is_empty() {
            empty(
                "No parcel needs attention",
                "None went back to the sender, was given up or belongs to somebody else.",
            )
        } else {
            let columns = vec![
                column("order", "Order", CellKind::Mono, Align::Left),
                column("reason", "Reason", CellKind::Badge, Align::Left),
                column("carrier", "Carrier", CellKind::Text, Align::Left),
                column("tracking", "Tracking", CellKind::Mono, Align::Left),
                column("buyer", "Buyer", CellKind::User, Align::Left),
                column("since", "Since", CellKind::Time, Align::Left),
                column("answered", "Last answer", CellKind::Time, Align::Left),
            ];
            let mut table = capped(
                columns,
                rows.into_iter().map(attention_row).collect(),
                Noun::new("parcel", "parcels"),
                total,
            );
            table.foot = Some(
                "A parcel leaves the list when the order is delivered or wholly refunded, its number is corrected, or \
                 it is marked as seen."
                    .to_string(),
            );
            table
        };
        body.meta = Some(thousands(total));
        Ok(body)
    }
}

#[cfg(test)]
#[path = "admin_shipment_page_tests.rs"]
mod tests;
