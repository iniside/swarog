//! The shipping control-plane provider: the Shop section's Shipping page, with shipments by
//! status, "Mark shipped" with a tracking number, "Mark delivered" and the fulfil jobs that
//! need attention, the page of one shipment and the parcels that need attention, its Returns page and the page of one
//! return.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use controlplane::{
    ActionDecl, ActionPoint, Align, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, ContributionDecl, DataTable,
    Delta, Emphasis, EntityHeader, EntityKindDecl, EntityRef, Field, FieldKind, FormSpec, InvokeCall, InvokeOutcome,
    KpiTile, Layout, Link, Manifest, NavEntry, NavSection, Noun, PageDecl, PageInfo, Palette, PanelBody, PanelQuery,
    Point, PrepareCall, Primitive, PropertyList, Provider, QueueItem, QueueState, ReasonReq, Role, Row, SearchHit,
    SearchQuery, Then, Timeline, TimelineEntry, Tone, WorkQueue, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use shippingapi::{ShipmentStatus, MAX_TRACKING_BYTES, SOURCE_ADMIN};

use crate::service::{internal, Service};

#[path = "admin_parcel_actions.rs"]
mod parcel_actions;
#[path = "admin_return_open.rs"]
mod return_open;
#[path = "admin_return_order.rs"]
mod return_order;
#[path = "admin_return_page.rs"]
mod return_page;
#[path = "admin_return_refund.rs"]
mod return_refund;
#[path = "admin_returns.rs"]
mod returns;
#[path = "admin_shipment_page.rs"]
mod shipment_page;
use parcel_actions::{parcel_actions, CORRECT_NUMBER, SHIPMENT_ACTIONS};
use return_open::{open_action, order_ref, OPEN_RETURN};
use return_page::{
    return_kind, return_page, RETURN_FACTS, RETURN_HEADER, RETURN_HISTORY, RETURN_LINES, RETURN_MOVES, RETURN_NOTE,
};
use return_refund::{REFUND_RETURN, RETURN_REFUNDS};
use returns::{move_named, queue_action, return_actions, returns_page, returns_queue, RETURNS, RETURNS_PAGE};
use shipment_page::{
    parcels_list, shipment_kind, shipment_page, shipment_ref, PARCELS, SHIPMENT_EVENTS, SHIPMENT_FACTS,
    SHIPMENT_HEADER, SHIPMENT_PARCEL, SHIPMENT_RECORDS,
};

pub(crate) const MODULE: &str = "shipping";
const SECTION: &str = "shop";
const SECTION_LABEL: &str = "Shop";
const SECTION_ORDER: i32 = 35;

pub(crate) const SHIPPING_PAGE: &str = "shipping";

pub(crate) const TILES: &str = "shipments.tiles";
pub(crate) const SHIPMENTS: &str = "shipments.queue";
pub(crate) const JOBS: &str = "fulfil.jobs";

pub(crate) const MARK_SHIPPED: &str = "mark-shipped";
pub(crate) const MARK_DELIVERED: &str = "mark-delivered";

pub(crate) const FIELD_TRACKING: &str = "tracking";

pub(crate) const ADMIN_KEY_PREFIX: &str = "admin:";

const PAGE_SIZE: usize = 25;
const LIST_CAP: i64 = 100;

pub(crate) const TABS: [(&str, &str); 4] = [
    ("awaiting", "Awaiting"),
    ("shipped", "Shipped"),
    ("delivered", "Delivered"),
    ("cancelled", "Cancelled"),
];

pub(crate) struct ShippingAdmin {
    svc: Arc<Service>,
}

impl ShippingAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> ShippingAdmin {
        ShippingAdmin { svc }
    }
}

fn text(kind: CellKind, value: impl Into<String>) -> Cell {
    Cell {
        kind,
        value: value.into(),
        tone: None,
        link: None,
        bar: None,
        more: Vec::new(),
        row: false,
        label: None,
    }
}

fn toned(kind: CellKind, value: impl Into<String>, tone: Option<Tone>) -> Cell {
    Cell {
        tone,
        ..text(kind, value)
    }
}

fn dash() -> Cell {
    text(CellKind::Text, "—")
}

fn column(key: &str, label: &str, kind: CellKind, align: Align) -> Column {
    Column {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        sortable: false,
        align,
        sorted: None,
        wrap: false,
    }
}

fn thousands(n: i64) -> String {
    let digits = n.max(0).to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn like(needle: &str) -> String {
    let mut out = String::with_capacity(needle.len() + 2);
    out.push('%');
    for c in needle.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('%');
    out
}

fn done(message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.into(),
        reveal: None,
        redirect: None,
    }
}

fn status_tone(status: &str) -> Option<Tone> {
    match status {
        "awaiting" => Some(Tone::Warn),
        "shipped" => Some(Tone::Info),
        "delivered" => Some(Tone::Ok),
        _ => None,
    }
}

fn order_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("shipping: this action needs an order"))
}

/// The status record's idempotency key: the portal's request id, equal for a repeat of one
/// submit, so a replayed click records nothing twice.
fn idempotency_key(req: &InvokeCall) -> Result<String, Error> {
    req.request_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|id| format!("{ADMIN_KEY_PREFIX}{id}"))
        .ok_or_else(|| Error::invalid("shipping: this action needs a request id"))
}

fn contribution(id: &str, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point: Point::Page(SHIPPING_PAGE.to_string()),
        order,
        title: title.to_string(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: Some(60),
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

fn action(id: &str, label: &str, icon: &str, order: i32, then: Then) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point: ActionPoint::QueueRow(SHIPMENTS.to_string()),
        label: label.to_string(),
        icon: icon.to_string(),
        order,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then,
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    }
}

fn mark_shipped_form() -> FormSpec {
    FormSpec {
        fields: vec![Field {
            key: FIELD_TRACKING.to_string(),
            label: "Tracking number".to_string(),
            kind: FieldKind::String,
            required: true,
            help: Some(format!(
                "At most {MAX_TRACKING_BYTES} bytes. The buyer sees it in My orders; a new tracking number on a \
                 shipped order replaces the old one."
            )),
            default: None,
            readonly: false,
            mono: true,
            placeholder: None,
        }],
        hidden: BTreeMap::new(),
        submit_label: "Mark shipped".to_string(),
        note: None,
        revision: None,
        title: Some("Mark shipped".to_string()),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn delivered_confirm(order_id: &str) -> ConfirmSpec {
    ConfirmSpec {
        title: format!("Mark {order_id} delivered?"),
        body: "The shipment moves from shipped to delivered. It cannot go back.".to_string(),
        tone: ConfirmTone::Info,
        impact: vec![
            ("Order".to_string(), text(CellKind::Mono, order_id)),
            ("Status".to_string(), text(CellKind::Text, "shipped → delivered")),
        ],
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Mark delivered".to_string(),
    }
}

/// Without a carrier the Shipping page has no list of parcels; the pretended one adds its clicks.
pub(crate) fn manifest(carrier_set: bool, pretended: bool) -> Manifest {
    let list = carrier_set.then(parcels_list);
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: SECTION.to_string(),
            label: SECTION_LABEL.to_string(),
            order: SECTION_ORDER,
        }],
        entries: vec![
            NavEntry {
                section: SECTION.to_string(),
                id: SHIPPING_PAGE.to_string(),
                label: "Shipping".to_string(),
                icon: "send".to_string(),
                order: 25,
                page: SHIPPING_PAGE.to_string(),
                counter: None,
            },
            NavEntry {
                section: SECTION.to_string(),
                id: RETURNS_PAGE.to_string(),
                label: "Returns".to_string(),
                icon: "refresh".to_string(),
                order: 27,
                page: RETURNS_PAGE.to_string(),
                counter: None,
            },
        ],
        pages: vec![
            PageDecl {
                id: SHIPPING_PAGE.to_string(),
                title: "Shipping".to_string(),
                subtitle: "Shipments of paid orders: mark shipped with a tracking number, then delivered.".to_string(),
                head_actions: Vec::new(),
                tiles: vec![TILES.to_string()],
                layout: Layout::Stack(
                    [SHIPMENTS]
                        .into_iter()
                        .chain(list.is_some().then_some(PARCELS))
                        .chain([JOBS])
                        .map(str::to_string)
                        .collect(),
                ),
                params: Vec::new(),
            },
            returns_page(),
        ],
        entity_kinds: vec![shipment_kind(), return_kind()],
        contributions: vec![
            contribution(TILES, 0, "Shipments"),
            contribution(SHIPMENTS, 10, "Shipments"),
            contribution(JOBS, 20, "Fulfilment jobs needing attention"),
            returns_queue(),
        ]
        .into_iter()
        .chain(list)
        .chain(shipment_page())
        .chain(return_page())
        .collect(),
        actions: vec![
            ActionDecl {
                emphasis: Emphasis::Primary,
                ..action(
                    MARK_SHIPPED,
                    "Mark shipped",
                    "send",
                    10,
                    Then::Form(mark_shipped_form()),
                )
            },
            ActionDecl {
                prepare: true,
                ..action(
                    MARK_DELIVERED,
                    "Mark delivered",
                    "check",
                    20,
                    Then::Confirm(delivered_confirm("this order")),
                )
            },
            open_action(),
        ]
        .into_iter()
        .chain(return_actions())
        .chain(parcel_actions(carrier_set, pretended))
        .collect(),
        search: Vec::new(),
        writes: true,
    }
}

const COUNTS_SQL: &str = "\
SELECT count(*) FILTER (WHERE s.status = 'awaiting' AND f.paid_at IS NOT NULL), \
       count(*) FILTER (WHERE s.status = 'shipped'), \
       count(*) FILTER (WHERE s.status = 'delivered'), \
       count(*) FILTER (WHERE s.status = 'cancelled') \
  FROM shipping.shipments s LEFT JOIN shipping.order_facts f ON f.order_id = s.order_id";

const SHIPMENTS_SQL: &str = "\
SELECT s.order_id, s.user_id, s.status, s.tracking, \
       EXISTS (SELECT 1 FROM shipping.purged_users p WHERE p.user_id = s.user_id), \
       a.recipient, a.city, a.country, \
       to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), l.name || ' (' || l.code || ')', \
       EXISTS (SELECT 1 FROM shipping.parcels p WHERE p.order_id = s.order_id AND p.replaced_at IS NULL), \
       EXISTS (SELECT 1 FROM shipping.order_presents g WHERE g.order_id = s.order_id) \
  FROM shipping.shipments s LEFT JOIN shipping.addresses a ON a.order_id = s.order_id \
  LEFT JOIN shipping.order_lockers l ON l.order_id = s.order_id \
 WHERE s.status = $1 \
   AND ($1 <> 'awaiting' OR EXISTS (SELECT 1 FROM shipping.order_facts f \
                                      WHERE f.order_id = s.order_id AND f.paid_at IS NOT NULL)) \
   AND ($2::text IS NULL OR s.order_id ILIKE $2 OR s.user_id ILIKE $2 OR s.tracking ILIKE $2) \
   AND ($3::text IS NULL OR (s.created_at, s.order_id) < \
        (SELECT c.created_at, c.order_id FROM shipping.shipments c WHERE c.order_id = $3)) \
 ORDER BY s.created_at DESC, s.order_id DESC LIMIT $4";

type ShipmentRow = (
    String,
    String,
    String,
    String,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    Option<String>,
    bool,
    bool,
);

const JOBS_SQL: &str = "\
SELECT order_id, state, attempts, coalesce(last_error, ''), count(*) OVER () \
  FROM shipping.fulfil_jobs \
 WHERE state = 'parked' OR (state = 'pending' AND attempts > 0) \
 ORDER BY updated_at DESC, order_id LIMIT $1";

const PURGED_BUYER_SQL: &str = "\
SELECT EXISTS (SELECT 1 FROM shipping.shipments s JOIN shipping.purged_users p ON p.user_id = s.user_id \
                WHERE s.order_id = $1)";

fn tile(label: &str, value: i64, delta: &str) -> KpiTile {
    KpiTile {
        label: label.to_string(),
        value: thousands(value),
        unit: None,
        delta: Some(Delta {
            value: delta.to_string(),
            period: String::new(),
            tone: None,
        }),
        series: Vec::new(),
        spark: Palette::Chart1,
        capacity: None,
        link: None,
    }
}

fn ship_to(
    purged: bool,
    recipient: Option<String>,
    city: Option<String>,
    country: Option<String>,
    locker: Option<String>,
) -> Cell {
    match (purged, recipient) {
        (true, _) => toned(CellKind::Badge, "address purged", Some(Tone::Err)),
        (false, Some(recipient)) => Cell {
            more: locker
                .into_iter()
                .chain([format!("{}, {}", city.unwrap_or_default(), country.unwrap_or_default())])
                .map(|line| text(CellKind::Text, line))
                .collect(),
            ..text(CellKind::Text, recipient)
        },
        (false, None) => dash(),
    }
}

fn shipment_item(r: ShipmentRow, carrier_set: bool) -> QueueItem {
    let (order_id, user_id, status, tracking, purged, recipient, city, country, updated, locker, has_parcel, present) =
        r;
    let present = present && !purged;
    let page = (carrier_set || has_parcel || present).then(|| Link::Entity(shipment_ref(&order_id)));
    let actions = match status.as_str() {
        "awaiting" if !purged => vec![MARK_SHIPPED.to_string()],
        "shipped" if !purged => vec![MARK_DELIVERED.to_string(), CORRECT_NUMBER.to_string()],
        "shipped" => vec![MARK_DELIVERED.to_string()],
        "delivered" if !purged => vec![OPEN_RETURN.to_string()],
        _ => Vec::new(),
    };
    QueueItem {
        entity: (status == "delivered").then(|| order_ref(&order_id)),
        id: order_id,
        state: status.clone(),
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions,
        cells: vec![
            Cell {
                link: Some(Link::Entity(EntityRef {
                    kind: "user".to_string(),
                    id: user_id.clone(),
                })),
                ..text(CellKind::User, user_id)
            },
            Cell {
                link: page,
                more: present
                    .then(|| toned(CellKind::Badge, "present", Some(Tone::Info)))
                    .into_iter()
                    .collect(),
                ..toned(CellKind::Badge, status.clone(), status_tone(&status))
            },
            if tracking.is_empty() || purged {
                dash()
            } else {
                text(CellKind::Mono, tracking)
            },
            ship_to(purged, recipient, city, country, locker),
            text(CellKind::Time, updated),
        ],
    }
}

impl ShippingAdmin {
    async fn counts(&self) -> Result<[i64; 4], Error> {
        let (awaiting, shipped, delivered, cancelled): (i64, i64, i64, i64) = sqlx::query_as(COUNTS_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok([awaiting, shipped, delivered, cancelled])
    }

    async fn tiles(&self) -> Result<PanelBody, Error> {
        let counts = self.counts().await?;
        Ok(PanelBody::new(Primitive::KpiTiles(
            TABS.iter()
                .zip(counts)
                .map(|((key, label), n)| {
                    tile(
                        label,
                        n,
                        if *key == "awaiting" {
                            "paid, not yet shipped"
                        } else {
                            ""
                        },
                    )
                })
                .collect(),
        )))
    }

    async fn shipments(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let selected = match req.queue_state.as_deref() {
            None => 0,
            Some(key) => TABS
                .iter()
                .position(|(k, _)| *k == key)
                .ok_or_else(|| Error::invalid(format!("shipping: unknown shipment status {key:?}")))?,
        };
        let tab = TABS[selected].0;
        let needle = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(like);
        let counts = self.counts().await?;
        let mut rows: Vec<ShipmentRow> = sqlx::query_as(SHIPMENTS_SQL)
            .bind(tab)
            .bind(needle.as_deref())
            .bind(req.cursor.as_deref())
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|r| r.0.clone())
        } else {
            None
        };
        let queue = WorkQueue {
            states: TABS
                .iter()
                .zip(counts)
                .map(|((key, label), count)| QueueState {
                    key: key.to_string(),
                    label: label.to_string(),
                    count: count.max(0) as u64,
                    tone: None,
                })
                .collect(),
            selected: tab.to_string(),
            items: rows
                .into_iter()
                .map(|r| shipment_item(r, self.svc.carrier.name().is_some()))
                .collect(),
            item_label: "Order".to_string(),
            item_noun: Noun::new("shipment", "shipments"),
            columns: vec![
                column("buyer", "Buyer", CellKind::User, Align::Left),
                column("status", "Status", CellKind::Badge, Align::Left),
                column("tracking", "Tracking", CellKind::Mono, Align::Left),
                column("ship_to", "Ship to", CellKind::Text, Align::Left),
                column("updated", "Updated", CellKind::Time, Align::Left),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: needle.is_none().then(|| counts[selected].max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: Some("Order id, user or tracking".to_string()),
            selectable: false,
        };
        Ok(PanelBody::new(Primitive::WorkQueue(queue)))
    }

    async fn jobs(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(String, String, i32, String, i64)> = sqlx::query_as(JOBS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.4);
        if rows.is_empty() {
            let mut body = PanelBody::new(Primitive::Empty {
                title: "No parked fulfilment jobs".to_string(),
                detail: "Every delivered shipment was reported to the store.".to_string(),
            });
            body.meta = Some("0".to_string());
            return Ok(body);
        }
        let table = DataTable {
            columns: vec![
                column("order", "Order", CellKind::Mono, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("attempts", "Attempts", CellKind::Number, Align::Right),
                Column {
                    wrap: true,
                    ..column("error", "Last error", CellKind::Mono, Align::Left)
                },
            ],
            rows: rows
                .into_iter()
                .map(|(order_id, state, attempts, error, _)| Row {
                    entity: None,
                    cells: vec![
                        text(CellKind::Mono, order_id),
                        toned(CellKind::Badge, state, Some(Tone::Err)),
                        text(CellKind::Number, attempts.to_string()),
                        if error.is_empty() {
                            dash()
                        } else {
                            text(CellKind::Mono, error)
                        },
                    ],
                    highlight: false,
                    item: None,
                    actions: Vec::new(),
                })
                .collect(),
            page: PageInfo {
                next_cursor: None,
                size: LIST_CAP as u32,
                total: Some(total.max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: None,
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("job", "jobs")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.meta = Some(thousands(total));
        Ok(body)
    }

    async fn mark_shipped(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let order_id = order_item(req.item.as_deref())?;
        let tracking = req
            .input
            .get(FIELD_TRACKING)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::invalid("shipping: mark shipped needs a tracking number"))?;
        let key = idempotency_key(req)?;
        let purged: bool = sqlx::query_scalar(PURGED_BUYER_SQL)
            .bind(order_id)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        if purged {
            return Err(Error::conflict(
                "shipping: the buyer was purged and the delivery address with them",
            ));
        }
        self.svc
            .record_status(
                order_id.to_string(),
                ShipmentStatus::Shipped,
                tracking.to_string(),
                SOURCE_ADMIN.to_string(),
                key,
            )
            .await?;
        Ok(done(format!("{order_id} marked shipped")))
    }

    async fn mark_delivered(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let order_id = order_item(req.item.as_deref())?;
        let key = idempotency_key(req)?;
        self.svc
            .record_status(
                order_id.to_string(),
                ShipmentStatus::Delivered,
                String::new(),
                SOURCE_ADMIN.to_string(),
                key,
            )
            .await?;
        Ok(done(format!("{order_id} delivered")))
    }
}

#[async_trait]
impl Provider for ShippingAdmin {
    fn manifest(&self) -> Manifest {
        manifest(self.svc.carrier.name().is_some(), self.svc.carrier.fake().is_some())
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            TILES => self.tiles().await,
            SHIPMENTS => self.shipments(&req).await,
            PARCELS => self.parcels_attention().await,
            JOBS => self.jobs().await,
            SHIPMENT_HEADER => self.shipment_header(&req).await,
            SHIPMENT_FACTS => self.shipment_facts(&req).await,
            SHIPMENT_PARCEL => self.shipment_parcel(&req).await,
            SHIPMENT_EVENTS => self.shipment_events(&req).await,
            SHIPMENT_RECORDS => self.shipment_records(&req).await,
            SHIPMENT_ACTIONS => self.shipment_actions(&req).await,
            RETURNS => self.returns(&req).await,
            RETURN_HEADER => self.return_header(&req).await,
            RETURN_FACTS => self.return_facts(&req).await,
            RETURN_MOVES => self.return_moves(&req).await,
            RETURN_REFUNDS => self.return_refunds(&req).await,
            RETURN_LINES => self.return_lines(&req).await,
            RETURN_NOTE => self.return_note(&req).await,
            RETURN_HISTORY => self.return_history(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        if !controlplane::input_within_cap(&req.input) {
            return Err(Error::invalid(format!(
                "an input value is longer than {} bytes",
                controlplane::MAX_INPUT_VALUE_BYTES
            )));
        }
        if let Some(answer) = self.parcel_invoke(&req).await {
            return answer;
        }
        let action = queue_action(&req.action);
        if let Some(what) = move_named(action) {
            return self.move_return(what, &req).await;
        }
        match action {
            MARK_SHIPPED => self.mark_shipped(&req).await,
            MARK_DELIVERED => self.mark_delivered(&req).await,
            REFUND_RETURN => self.refund_return(&req).await,
            OPEN_RETURN => self.open_return(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        if let Some(form) = self.parcel_form(&req.action, req.item.as_deref()).await {
            return form.map(Then::Form);
        }
        let action = queue_action(&req.action);
        if let Some(what) = move_named(action) {
            return self.move_form(what, req.item.as_deref()).await.map(Then::Form);
        }
        match action {
            OPEN_RETURN => self.open_return_form(req.item.as_deref()).await.map(Then::Form),
            MARK_DELIVERED => Ok(Then::Confirm(delivered_confirm(order_item(req.item.as_deref())?))),
            REFUND_RETURN => self.refund_form(req.item.as_deref()).await.map(Then::Form),
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
pub(crate) mod tests;
