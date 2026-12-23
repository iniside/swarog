//! The Alerts page of the admin's Shop section: numbers about the alerts and their mails, and the state of the
//! settings. It shows no user, address or token, and changes nothing.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use controlplane::{
    Align, Cell, CellKind, Column, ContributionDecl, DataTable, Delta, InvokeCall, InvokeOutcome, KpiTile, Layout,
    Manifest, NavEntry, NavSection, Noun, PageDecl, PageInfo, Palette, PanelBody, PanelQuery, Point, Primitive,
    PropertyList, Provider, Role, Row, SearchHit, SearchQuery, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use storeapi::MAX_CART_LINES;

use crate::alerts::SHOP_BASE_URL_ENV;
use crate::sending::MAILS_ENV;
use crate::service::{internal, Service};

pub(crate) const MODULE: &str = "wishes";
const PAGE: &str = "product-alerts";
pub(crate) const TILES: &str = "product-alerts.tiles";
pub(crate) const SETTINGS: &str = "product-alerts.settings";
pub(crate) const WAITING: &str = "product-alerts.waiting";
pub(crate) const PRODUCTS: &str = "product-alerts.products";

pub(crate) const PAGE_SIZE: usize = 25;
/// Below the panel's deadline: a silent `store` costs the names, not the table.
const NAMES_TIMEOUT: Duration = Duration::from_millis(500);
const _: () = assert!(PAGE_SIZE <= MAX_CART_LINES);

/// The alerts `a` that are open, without those of a deleted user.
macro_rules! open_alerts {
    () => {
        " a.ended_at IS NULL AND NOT EXISTS (SELECT 1 FROM wishes.purged_users u WHERE u.user_id = a.user_id)"
    };
}

/// The mails of the limit's current hour.
macro_rules! mails_this_hour {
    () => {
        "(SELECT coalesce(sum(mails), 0) FROM wishes.mail_quota WHERE window_started_at > now() - interval '1 hour')"
    };
}

const THIS_HOUR_SQL: &str = concat!("SELECT ", mails_this_hour!());

/// The met alerts that wait, those of this hour of the limit, and the ended ones whose mail was requested.
const COUNTS_SQL: &str = concat!(
    "SELECT (SELECT count(*) FROM wishes.alert_mails m JOIN wishes.alerts a ON a.id = m.alert_id WHERE",
    open_alerts!(),
    "), ",
    mails_this_hour!(),
    ", (SELECT count(*) FROM wishes.alerts WHERE ended_as = 'mailed')"
);

const WAITING_SQL: &str = concat!(
    "SELECT m.last_error AS reason, count(*) \
       FROM wishes.alert_mails m JOIN wishes.alerts a ON a.id = m.alert_id \
      WHERE",
    open_alerts!(),
    " GROUP BY 1 ORDER BY 2 DESC, 1"
);

/// The most waited for first; `$1` and `$2` are the number and the id of the last row of the page before.
const PRODUCTS_SQL: &str = concat!(
    "SELECT product_id, stock, price FROM ( \
       SELECT a.product_id, count(*) FILTER (WHERE a.kind = 'stock') AS stock, \
              count(*) FILTER (WHERE a.kind = 'price') AS price \
         FROM wishes.alerts a WHERE",
    open_alerts!(),
    " GROUP BY a.product_id) p \
     WHERE $1::bigint IS NULL OR stock + price < $1 OR (stock + price = $1 AND product_id > $2) \
     ORDER BY stock + price DESC, product_id LIMIT $3"
);

const PRODUCT_COUNT_SQL: &str = concat!(
    "SELECT count(DISTINCT a.product_id) FROM wishes.alerts a WHERE",
    open_alerts!()
);

pub(crate) struct WishesAdmin {
    svc: Arc<Service>,
}

impl WishesAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> WishesAdmin {
        WishesAdmin { svc }
    }

    async fn tiles(&self) -> Result<PanelBody, Error> {
        let (waiting, this_hour, total): (i64, i64, i64) = sqlx::query_as(COUNTS_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let limit = format!("of at most {} an hour", self.svc.sending.per_hour);
        Ok(PanelBody::new(Primitive::KpiTiles(vec![
            tile("Waiting for their mail", waiting, "met alerts"),
            tile("Mails in the current hour", this_hour, &limit),
            tile("Mails handed over", total, "in total"),
        ])))
    }

    fn settings(&self) -> PanelBody {
        let state = |good: bool, yes: &str, no: &str| Cell {
            tone: Some(if good { Tone::Ok } else { Tone::Warn }),
            ..text(CellKind::Badge, if good { yes } else { no })
        };
        let items = [
            ("Alert mails", state(self.svc.sending.on, "On", "Off")),
            ("Shop address", state(self.svc.shop.is_some(), "Set", "Not set")),
        ];
        let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
            items: items.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            columns: 2,
            item: None,
            code: None,
        }));
        body.foot = Some(format!(
            "These are the settings of the process that answered. Each process that hosts wishes has its own, so \
             another may still send while this one reads Off. To turn the mails off or on, set {MAILS_ENV} to off \
             or on in every such process and restart it. Without {SHOP_BASE_URL_ENV} no alert is taken, noticed or mailed."
        ));
        body
    }

    /// Why this process hands no mail over now; none when it does.
    async fn held(&self) -> Result<Option<&'static str>, Error> {
        if !self.svc.sending.on {
            return Ok(Some("the mails are off"));
        }
        if self.svc.shop.is_none() {
            return Ok(Some("the shop's address is not set"));
        }
        let this_hour: i64 = sqlx::query_scalar(THIS_HOUR_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let used_up = this_hour >= i64::from(self.svc.sending.per_hour);
        Ok(used_up.then_some("the hourly limit is used up"))
    }

    async fn waiting(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(Option<String>, i64)> = sqlx::query_as(WAITING_SQL)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        if rows.is_empty() {
            return Ok(empty(
                "No alert waits for its mail",
                "The queue of met alerts is empty.",
            ));
        }
        let held = self.held().await?;
        // One row per reason of `sending`, so all of them fit.
        let size = rows.len() as u32;
        let rows = rows.into_iter().map(|(reason, alerts)| {
            let reason = reason.unwrap_or_else(|| held.unwrap_or("waits for its turn").to_string());
            row(vec![
                text(CellKind::Text, reason),
                text(CellKind::Number, alerts.to_string()),
            ])
        });
        let mut body = PanelBody::new(Primitive::DataTable(table(
            vec![
                column("why", "Why it waits", CellKind::Text, Align::Left),
                column("alerts", "Alerts", CellKind::Number, Align::Right),
            ],
            rows.collect(),
            PageInfo {
                next_cursor: None,
                size,
                total: Some(u64::from(size)),
            },
            Noun::new("reason", "reasons"),
        )));
        body.foot = held.map(|why| format!("This process sends no alert mail now: {why}."));
        Ok(body)
    }

    /// The names of the products; none when `store` does not tell.
    async fn names(&self, ids: Vec<String>) -> HashMap<String, String> {
        let asked = async { self.svc.storefront()?.check_products(ids).await };
        let answer = tokio::time::timeout(NAMES_TIMEOUT, asked)
            .await
            .unwrap_or_else(|_| Err(Error::unavailable("store did not answer in time")));
        match answer {
            Ok(products) => products.into_iter().map(|p| (p.product_id, p.title)).collect(),
            Err(e) => {
                tracing::warn!(error = %e, "wishes: store did not tell the names of the products");
                HashMap::new()
            }
        }
    }

    async fn products(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let after = req.cursor.as_deref().map(parse_cursor).transpose()?;
        let mut rows: Vec<(String, i64, i64)> = sqlx::query_as(PRODUCTS_SQL)
            .bind(after.map(|(alerts, _)| alerts))
            .bind(after.map(|(_, id)| id))
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        if rows.is_empty() && after.is_none() {
            return Ok(empty("No open alert", "Nobody waits for a product."));
        }
        let next_cursor = if rows.len() > PAGE_SIZE {
            rows.truncate(PAGE_SIZE);
            rows.last().map(|(id, stock, price)| format!("{}.{id}", stock + price))
        } else {
            None
        };
        let total: i64 = sqlx::query_scalar(PRODUCT_COUNT_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let names = if rows.is_empty() {
            HashMap::new()
        } else {
            self.names(rows.iter().map(|r| r.0.clone()).collect()).await
        };
        let rows = rows.into_iter().map(|(id, stock, price)| {
            row(vec![
                product_cell(&id, names.get(&id).map(String::as_str)),
                text(CellKind::Number, stock.to_string()),
                text(CellKind::Number, price.to_string()),
            ])
        });
        let mut body = PanelBody::new(Primitive::DataTable(table(
            vec![
                Column {
                    wrap: true,
                    ..column("product", "Product", CellKind::Text, Align::Left)
                },
                column("stock", "Back in stock", CellKind::Number, Align::Right),
                column("price", "Lower price", CellKind::Number, Align::Right),
            ],
            rows.collect(),
            PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: Some(total.max(0) as u64),
            },
            Noun::new("product", "products"),
        )));
        body.foot = Some("Open alerts, those that wait for their mail included.".to_string());
        Ok(body)
    }
}

/// The number of alerts and the product id of a page's last row.
fn parse_cursor(raw: &str) -> Result<(i64, &str), Error> {
    raw.split_once('.')
        .and_then(|(alerts, id)| Some((alerts.parse().ok()?, id)))
        .ok_or_else(|| Error::invalid("wishes: malformed cursor"))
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

/// The id alone when `store` told no name.
fn product_cell(id: &str, name: Option<&str>) -> Cell {
    let id = text(CellKind::Mono, id);
    match name {
        Some(name) => Cell {
            more: vec![id],
            ..text(CellKind::Text, name)
        },
        None => id,
    }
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

fn row(cells: Vec<Cell>) -> Row {
    Row {
        entity: None,
        cells,
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn table(columns: Vec<Column>, rows: Vec<Row>, page: PageInfo, noun: Noun) -> DataTable {
    DataTable {
        columns,
        rows,
        page,
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }
}

fn empty(title: &str, detail: &str) -> PanelBody {
    PanelBody::new(Primitive::Empty {
        title: title.to_string(),
        detail: detail.to_string(),
    })
}

fn tile(label: &str, value: i64, note: &str) -> KpiTile {
    KpiTile {
        label: label.to_string(),
        value: value.to_string(),
        unit: None,
        delta: Some(Delta {
            value: note.to_string(),
            period: String::new(),
            tone: None,
        }),
        series: Vec::new(),
        spark: Palette::Chart1,
        capacity: None,
        link: None,
    }
}

fn contribution(id: &str, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point: Point::Page(PAGE.to_string()),
        order,
        title: title.to_string(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: Some(60),
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: "shop".to_string(),
            label: "Shop".to_string(),
            order: 35,
        }],
        entries: vec![NavEntry {
            section: "shop".to_string(),
            id: PAGE.to_string(),
            label: "Alerts".to_string(),
            icon: "bell".to_string(),
            order: 29,
            page: PAGE.to_string(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_string(),
            title: "Product alerts".to_string(),
            subtitle: "What customers wait for, and the mails that tell them. Who waits is not shown.".to_string(),
            head_actions: Vec::new(),
            tiles: vec![TILES.to_string()],
            layout: Layout::Stack(vec![SETTINGS.to_string(), WAITING.to_string(), PRODUCTS.to_string()]),
            params: Vec::new(),
        }],
        entity_kinds: Vec::new(),
        contributions: vec![
            contribution(TILES, 0, "Alert mails"),
            contribution(SETTINGS, 10, "Settings"),
            contribution(WAITING, 20, "Met alerts waiting for their mail"),
            contribution(PRODUCTS, 30, "Open alerts per product"),
        ],
        actions: Vec::new(),
        search: Vec::new(),
        writes: false,
    }
}

#[async_trait]
impl Provider for WishesAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            TILES => self.tiles().await,
            SETTINGS => Ok(self.settings()),
            WAITING => self.waiting().await,
            PRODUCTS => self.products(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        Err(Error::not_found(format!("{MODULE} has no action {:?}", req.action)))
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
