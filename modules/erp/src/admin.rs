//! The erp control-plane provider: the Shop section's ERP page, with the connection settings,
//! the write-only Odoo API key, the last sync, the attention rows, the order jobs, the products
//! the sync skipped as invalid and, with the fake provider, controls over the fake ERP's tables.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use controlplane::{
    ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, ContributionDecl,
    DataTable, Emphasis, Field, FieldKind, FormSpec, InvokeCall, InvokeOutcome, Layout, Manifest, NavEntry, NavSection,
    Noun, PageDecl, PageInfo, PanelBody, PanelQuery, Point, PrepareCall, Primitive, PropertyList, Provider, ReasonReq,
    Role, Row, SearchHit, SearchQuery, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use sealing::Kek;

use crate::adapter::{ErpError, ErpProduct};
use crate::config::{ProviderKind, FAKE_PROVIDER, ODOO_PROVIDER, PROVIDER_ENV, SECRETS_KEK_ENV};
use crate::fake::FakeErp;
use crate::odoo::OdooErp;
use crate::secrets::{self, ODOO_API_KEY};
use crate::service::{internal, Service};
use crate::sync::mark_due_on;

pub(crate) const MODULE: &str = "erp";
const SECTION: &str = "shop";
const SECTION_LABEL: &str = "Shop";
const SECTION_ORDER: i32 = 35;

pub(crate) const ERP_PAGE: &str = "erp";

pub(crate) const CONNECTION: &str = "erp.connection";
pub(crate) const API_KEY: &str = "erp.api_key";
pub(crate) const SYNC: &str = "erp.sync";
pub(crate) const ATTENTION: &str = "erp.attention";
pub(crate) const SKIPPED: &str = "erp.skipped";
pub(crate) const JOBS: &str = "erp.jobs";
pub(crate) const FAKE_PRODUCTS: &str = "erp.fake.products";
pub(crate) const FAKE_ORDERS: &str = "erp.fake.orders";
pub(crate) const NAV_ATTENTION: &str = "nav.attention";

pub(crate) const SET_KEY: &str = "set-api-key";
pub(crate) const SYNC_NOW: &str = "sync-now";
pub(crate) const ADD_PRODUCT: &str = "fake-add-product";
pub(crate) const EDIT_PRODUCT: &str = "fake-edit-product";
pub(crate) const SET_LEVEL: &str = "fake-set-level";
pub(crate) const REMOVE_PRODUCT: &str = "fake-remove-product";
pub(crate) const COMPLETE_PICKING: &str = "fake-complete-picking";

pub(crate) const FIELD_KEY: &str = "api_key";
pub(crate) const FIELD_REFERENCE: &str = "reference";
pub(crate) const FIELD_TITLE: &str = "title";
pub(crate) const FIELD_DESCRIPTION: &str = "description";
pub(crate) const FIELD_PRICE: &str = "price";
pub(crate) const FIELD_CURRENCY: &str = "currency";
pub(crate) const FIELD_ACTIVE: &str = "active";
pub(crate) const FIELD_LEVEL: &str = "level";
pub(crate) const FIELD_TRACKING: &str = "tracking";

const LIST_CAP: i64 = 100;

const KEY_NOTE: &str = "Sealed with the ERP key-encryption key and never shown back; enter a new value to replace it. \
                        A new key takes effect at once.";
const FAKE_ONLY: &str = "The fake ERP controls appear only when the provider is fake.";

/// What migrate resolved from the environment: the provider, the Odoo settings it validated
/// and the KEK. Set once by `ErpModule::migrate`, which runs after init contributes the provider.
#[derive(Clone)]
pub(crate) struct Setup {
    pub(crate) kind: ProviderKind,
    pub(crate) url: Option<String>,
    pub(crate) database: Option<String>,
    pub(crate) allowlist: Option<String>,
    pub(crate) anonymize: bool,
    pub(crate) kek: Option<Kek>,
    pub(crate) odoo: Option<Arc<OdooErp>>,
}

pub(crate) struct ErpAdmin {
    svc: Arc<Service>,
    setup: Arc<OnceLock<Setup>>,
    fake: FakeErp,
}

impl ErpAdmin {
    pub(crate) fn new(svc: Arc<Service>, setup: Arc<OnceLock<Setup>>) -> ErpAdmin {
        let fake = FakeErp::new(svc.pool.clone());
        ErpAdmin { svc, setup, fake }
    }

    fn setup(&self) -> Result<&Setup, Error> {
        self.setup
            .get()
            .ok_or_else(|| Error::unavailable(format!("erp: {PROVIDER_ENV} is not resolved yet")))
    }

    fn fake_only(&self) -> Result<(), Error> {
        match self.setup()?.kind {
            ProviderKind::Fake => Ok(()),
            ProviderKind::Odoo => Err(Error::conflict(format!(
                "erp: the fake ERP controls need {PROVIDER_ENV}={FAKE_PROVIDER}"
            ))),
        }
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

fn opt(kind: CellKind, value: Option<String>) -> Cell {
    value.filter(|v| !v.is_empty()).map_or_else(dash, |v| text(kind, v))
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

fn done(message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.into(),
        reveal: None,
        redirect: None,
    }
}

fn field_error(key: &str, message: &str) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(BTreeMap::from([(key.to_string(), message.to_string())]))
}

fn erp_error(e: ErpError) -> Error {
    match e {
        ErpError::Rejected(m) => Error::invalid(m),
        ErpError::Unavailable(m) => Error::unavailable(m),
    }
}

fn money(minor: i64, currency: &str) -> String {
    let sign = if minor < 0 { "-" } else { "" };
    let abs = minor.unsigned_abs();
    format!("{sign}{}.{:02} {currency}", abs / 100, abs % 100)
}

fn item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("erp: this action needs a row"))
}

fn table(columns: Vec<Column>, rows: Vec<Row>, noun: Noun) -> PanelBody {
    let total = rows.len() as u64;
    PanelBody::new(Primitive::DataTable(DataTable {
        columns,
        rows,
        page: PageInfo {
            next_cursor: None,
            size: LIST_CAP as u32,
            total: Some(total),
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }))
}

fn row(cells: Vec<Cell>, item: Option<String>, actions: Vec<String>) -> Row {
    Row {
        entity: None,
        cells,
        highlight: false,
        item,
        actions,
    }
}

fn empty(title: &str, detail: &str) -> PanelBody {
    let mut body = PanelBody::new(Primitive::Empty {
        title: title.to_string(),
        detail: detail.to_string(),
    });
    body.meta = Some("0".to_string());
    body
}

fn contribution(id: &str, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point: Point::Page(ERP_PAGE.to_string()),
        order,
        title: title.to_string(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: Some(60),
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

fn action(id: &str, point: ActionPoint, label: &str, icon: &str, order: i32, then: Then) -> ActionDecl {
    ActionDecl {
        id: id.to_string(),
        point,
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

fn field(key: &str, label: &str, kind: FieldKind) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind,
        required: true,
        help: None,
        default: None,
        readonly: false,
        mono: false,
        placeholder: None,
    }
}

fn form(fields: Vec<Field>, submit_label: &str, title: &str) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit_label.to_string(),
        note: None,
        revision: None,
        title: Some(title.to_string()),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn key_field(set: bool) -> Field {
    Field {
        help: Some(KEY_NOTE.to_string()),
        mono: true,
        placeholder: Some(
            if set {
                "Replace the API key…"
            } else {
                "Enter the API key…"
            }
            .to_string(),
        ),
        ..field(FIELD_KEY, "Odoo API key", FieldKind::String)
    }
}

fn product_fields(current: Option<&ErpProduct>) -> Vec<Field> {
    let default = |v: String| current.map(|_| v);
    let mut fields = Vec::new();
    if current.is_none() {
        fields.push(Field {
            mono: true,
            ..field(FIELD_REFERENCE, "Reference", FieldKind::String)
        });
    }
    fields.extend([
        Field {
            default: default(current.map(|p| p.title.clone()).unwrap_or_default()),
            ..field(FIELD_TITLE, "Title", FieldKind::String)
        },
        Field {
            required: false,
            default: default(current.map(|p| p.description.clone()).unwrap_or_default()),
            ..field(FIELD_DESCRIPTION, "Description", FieldKind::Text)
        },
        Field {
            help: Some("In minor units: 4999 is 49.99.".to_string()),
            default: default(current.map_or(0, |p| p.price).to_string()),
            ..field(FIELD_PRICE, "Price", FieldKind::Int)
        },
        Field {
            mono: true,
            default: Some(current.map_or_else(|| "PLN".to_string(), |p| p.currency.clone())),
            ..field(FIELD_CURRENCY, "Currency", FieldKind::String)
        },
        Field {
            required: false,
            default: Some(current.is_none_or(|p| p.active).to_string()),
            ..field(FIELD_ACTIVE, "Active", FieldKind::Bool)
        },
        Field {
            default: Some(current.map_or(0, |p| p.level).to_string()),
            ..field(FIELD_LEVEL, "Stock level", FieldKind::Int)
        },
    ]);
    fields
}

fn level_form() -> FormSpec {
    form(
        vec![field(FIELD_LEVEL, "Stock level", FieldKind::Int)],
        "Set level",
        "Set stock level",
    )
}

fn picking_form() -> FormSpec {
    form(
        vec![Field {
            mono: true,
            help: Some("The next sync reports the picking shipped with this tracking number.".to_string()),
            ..field(FIELD_TRACKING, "Tracking number", FieldKind::String)
        }],
        "Complete picking",
        "Complete picking",
    )
}

fn remove_confirm(reference: &str) -> ConfirmSpec {
    ConfirmSpec {
        title: format!("Remove {reference} from the fake ERP?"),
        body: "The next sync finds it gone and retires it in the store.".to_string(),
        tone: ConfirmTone::Danger,
        impact: vec![("Reference".to_string(), text(CellKind::Mono, reference))],
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Remove".to_string(),
    }
}

pub(crate) fn manifest() -> Manifest {
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: SECTION.to_string(),
            label: SECTION_LABEL.to_string(),
            order: SECTION_ORDER,
        }],
        entries: vec![NavEntry {
            section: SECTION.to_string(),
            id: ERP_PAGE.to_string(),
            label: "ERP".to_string(),
            icon: "server".to_string(),
            order: 40,
            page: ERP_PAGE.to_string(),
            counter: Some(NAV_ATTENTION.to_string()),
        }],
        pages: vec![PageDecl {
            id: ERP_PAGE.to_string(),
            title: "ERP".to_string(),
            subtitle: "Product sync and order forwarding to the ERP, plus what needs an operator.".to_string(),
            head_actions: Vec::new(),
            tiles: Vec::new(),
            layout: Layout::Stack(vec![
                CONNECTION.to_string(),
                API_KEY.to_string(),
                SYNC.to_string(),
                ATTENTION.to_string(),
                JOBS.to_string(),
                SKIPPED.to_string(),
                FAKE_PRODUCTS.to_string(),
                FAKE_ORDERS.to_string(),
            ]),
            params: Vec::new(),
        }],
        entity_kinds: Vec::new(),
        contributions: vec![
            contribution(CONNECTION, 0, "Connection"),
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(API_KEY, 5, "Odoo API key")
            },
            contribution(SYNC, 10, "Sync"),
            ContributionDecl {
                point: Point::NavCounter,
                ..contribution(NAV_ATTENTION, 0, "Open attention rows")
            },
            contribution(ATTENTION, 20, "Attention"),
            contribution(JOBS, 30, "Order jobs needing attention"),
            contribution(SKIPPED, 40, "Skipped invalid products"),
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(FAKE_PRODUCTS, 50, "Fake ERP: products")
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(FAKE_ORDERS, 60, "Fake ERP: sales orders")
            },
        ],
        actions: vec![
            action(
                SYNC_NOW,
                ActionPoint::PanelTool(SYNC.to_string()),
                "Sync now",
                "refresh",
                10,
                Then::Invoke,
            ),
            ActionDecl {
                min_role: Role::Admin,
                ..action(
                    SET_KEY,
                    ActionPoint::PanelForm(API_KEY.to_string()),
                    "Set API key",
                    "",
                    10,
                    Then::Invoke,
                )
            },
            ActionDecl {
                emphasis: Emphasis::Primary,
                when_empty: true,
                ..action(
                    ADD_PRODUCT,
                    ActionPoint::PanelTool(FAKE_PRODUCTS.to_string()),
                    "Add product",
                    "plus",
                    10,
                    Then::Form(form(product_fields(None), "Add product", "Add product")),
                )
            },
            ActionDecl {
                prepare: true,
                ..action(
                    EDIT_PRODUCT,
                    ActionPoint::TableRow(FAKE_PRODUCTS.to_string()),
                    "Edit product…",
                    "edit",
                    10,
                    Then::Form(form(Vec::new(), "Save", "Edit product")),
                )
            },
            action(
                SET_LEVEL,
                ActionPoint::TableRow(FAKE_PRODUCTS.to_string()),
                "Set stock level…",
                "box",
                20,
                Then::Form(level_form()),
            ),
            ActionDecl {
                danger: true,
                prepare: true,
                ..action(
                    REMOVE_PRODUCT,
                    ActionPoint::TableRow(FAKE_PRODUCTS.to_string()),
                    "Remove product…",
                    "ban",
                    30,
                    Then::Confirm(remove_confirm("this product")),
                )
            },
            action(
                COMPLETE_PICKING,
                ActionPoint::TableRow(FAKE_ORDERS.to_string()),
                "Complete picking",
                "check",
                10,
                Then::Form(picking_form()),
            ),
        ],
        search: Vec::new(),
        writes: true,
    }
}

const KEY_SQL: &str =
    "SELECT to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM erp.secrets WHERE name = $1";

const SYNC_SQL: &str = "\
SELECT to_char(s.last_finished_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), s.last_error, s.source_rev, s.due, \
       (SELECT count(*) FROM erp.synced_products WHERE retired_at IS NULL) \
  FROM erp.sync_state s WHERE s.source = 'erp'";

const OPEN_ATTENTION_SQL: &str = "SELECT count(*) FROM erp.attention WHERE cleared_at IS NULL";

const JOB_COUNTS_SQL: &str = "SELECT state, count(*) FROM erp.order_jobs GROUP BY state ORDER BY state";

const ATTENTION_SQL: &str = "\
SELECT order_id, reason, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(cleared_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM erp.attention ORDER BY cleared_at IS NOT NULL, created_at DESC LIMIT $1";

const JOBS_SQL: &str = "\
SELECT order_id, state, attempts, COALESCE(last_error, ''), \
       to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM erp.order_jobs WHERE state IN ('attention', 'parked') OR (state = 'pending' AND attempts > 0) \
 ORDER BY updated_at DESC LIMIT $1";

const SKIPPED_SQL: &str = "\
SELECT external_ref, reason, to_char(seen_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM erp.skipped_products ORDER BY seen_at DESC, external_ref LIMIT $1";

const FAKE_PRODUCTS_SQL: &str = "\
SELECT external_ref, title, description, price, currency, active, level \
  FROM erp.fake_products ORDER BY external_ref LIMIT $1";

const FAKE_PRODUCT_SQL: &str = "\
SELECT external_ref, title, description, price, currency, active, level \
  FROM erp.fake_products WHERE external_ref = $1";

const FAKE_ORDERS_SQL: &str = "\
SELECT id, reference, customer, state, picking_done, tracking \
  FROM erp.fake_sales_orders ORDER BY created_at DESC LIMIT $1";

type ProductRow = (String, String, String, i64, String, bool, i64);
type SyncRow = (Option<String>, Option<String>, i64, bool, i64);
type SalesOrderRow = (String, String, String, String, bool, String);

fn product(r: ProductRow) -> ErpProduct {
    let (external_ref, title, description, price, currency, active, level) = r;
    ErpProduct {
        external_ref,
        title,
        description,
        price,
        currency,
        active,
        level,
    }
}

fn int(input: &BTreeMap<String, String>, key: &str, label: &str, errors: &mut BTreeMap<String, String>) -> i64 {
    match input.get(key).map(|s| s.trim()).unwrap_or("").parse::<i64>() {
        Ok(n) if n >= 0 => n,
        _ => {
            errors.insert(key.to_string(), format!("{label} must be a whole number, 0 or more"));
            0
        }
    }
}

fn required(input: &BTreeMap<String, String>, key: &str, label: &str, errors: &mut BTreeMap<String, String>) -> String {
    let value = input.get(key).map(|s| s.trim()).unwrap_or("");
    if value.is_empty() {
        errors.insert(key.to_string(), format!("Enter the {label}"));
    }
    value.to_string()
}

fn product_input(reference: String, input: &BTreeMap<String, String>) -> Result<ErpProduct, BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let title = required(input, FIELD_TITLE, "title", &mut errors);
    let currency = required(input, FIELD_CURRENCY, "currency", &mut errors);
    let price = int(input, FIELD_PRICE, "The price", &mut errors);
    let level = int(input, FIELD_LEVEL, "The stock level", &mut errors);
    let active = match input.get(FIELD_ACTIVE).map(|s| s.trim()) {
        None | Some("" | "true") => true,
        Some("false") => false,
        Some(_) => {
            errors.insert(FIELD_ACTIVE.to_string(), "Active is true or false".to_string());
            true
        }
    };
    if !errors.is_empty() {
        return Err(errors);
    }
    Ok(ErpProduct {
        external_ref: reference,
        title,
        description: input
            .get(FIELD_DESCRIPTION)
            .map(|s| s.trim().to_string())
            .unwrap_or_default(),
        price,
        currency,
        active,
        level,
    })
}

impl ErpAdmin {
    async fn key_updated(&self) -> Result<Option<String>, Error> {
        sqlx::query_scalar(KEY_SQL)
            .bind(ODOO_API_KEY)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)
    }

    async fn connection(&self) -> Result<PanelBody, Error> {
        let setup = self.setup()?;
        let key = match self.key_updated().await? {
            Some(at) => Cell {
                more: vec![text(CellKind::Time, format!("replaced {at}"))],
                row: true,
                ..toned(CellKind::Badge, "set", Some(Tone::Ok))
            },
            None => toned(
                CellKind::Badge,
                "not set",
                Some(match setup.kind {
                    ProviderKind::Odoo => Tone::Err,
                    ProviderKind::Fake => Tone::Warn,
                }),
            ),
        };
        let (provider, tone) = match setup.kind {
            ProviderKind::Fake => (FAKE_PROVIDER, Tone::Warn),
            ProviderKind::Odoo => (ODOO_PROVIDER, Tone::Ok),
        };
        let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
            items: vec![
                ("Provider".to_string(), toned(CellKind::Badge, provider, Some(tone))),
                ("Odoo URL".to_string(), opt(CellKind::Mono, setup.url.clone())),
                ("Odoo database".to_string(), opt(CellKind::Mono, setup.database.clone())),
                (
                    "Outbound allowlist".to_string(),
                    opt(CellKind::Mono, setup.allowlist.clone()),
                ),
                (
                    "Anonymize on delete".to_string(),
                    toned(
                        CellKind::Badge,
                        if setup.anonymize { "on" } else { "off" },
                        setup.anonymize.then_some(Tone::Ok),
                    ),
                ),
                ("Odoo API key".to_string(), key),
            ],
            columns: 1,
            item: None,
            code: None,
        }));
        body.tag = Some(provider.to_string());
        Ok(body)
    }

    async fn api_key(&self) -> Result<PanelBody, Error> {
        let setup = self.setup()?;
        let set = self.key_updated().await?.is_some();
        let mut body = PanelBody::new(Primitive::Form(form(
            vec![key_field(set)],
            if set { "Replace" } else { "Set" },
            "Odoo API key",
        )));
        body.tag = Some(if set { "set" } else { "not set" }.to_string());
        if setup.kek.is_none() {
            body.banner = Some(Banner {
                tone: Tone::Warn,
                text: format!("{SECRETS_KEK_ENV} is not set: the Odoo API key cannot be stored."),
            });
        }
        Ok(body)
    }

    async fn sync(&self) -> Result<PanelBody, Error> {
        let state: Option<SyncRow> = sqlx::query_as(SYNC_SQL)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let (last, error, rev, due, synced) = state.unwrap_or((None, None, 0, true, 0));
        let jobs: Vec<(String, i64)> = sqlx::query_as(JOB_COUNTS_SQL)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let jobs = if jobs.is_empty() {
            "none".to_string()
        } else {
            jobs.iter()
                .map(|(s, n)| format!("{s} {n}"))
                .collect::<Vec<_>>()
                .join(" · ")
        };
        let tag = match (&last, &error) {
            (_, Some(e)) if !e.is_empty() => "failed",
            (None, _) => "never",
            _ => "ok",
        };
        let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
            items: vec![
                ("Last sync".to_string(), opt(CellKind::Time, last)),
                ("Last error".to_string(), opt(CellKind::Mono, error)),
                ("Source revision".to_string(), text(CellKind::Number, rev.to_string())),
                (
                    "Products synced".to_string(),
                    text(CellKind::Number, synced.to_string()),
                ),
                (
                    "Sync queued".to_string(),
                    text(CellKind::Text, if due { "yes" } else { "no" }),
                ),
                ("Order jobs".to_string(), text(CellKind::Text, jobs)),
            ],
            columns: 1,
            item: None,
            code: None,
        }));
        body.tag = Some(tag.to_string());
        Ok(body)
    }

    async fn nav_counter(&self) -> Result<Primitive, Error> {
        let open: i64 = sqlx::query_scalar(OPEN_ATTENTION_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        if open == 0 {
            return Ok(Primitive::Empty {
                title: "Nothing needs attention".to_string(),
                detail: String::new(),
            });
        }
        Ok(Primitive::Cell(toned(
            CellKind::Badge,
            open.to_string(),
            Some(Tone::Err),
        )))
    }

    async fn attention(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(ATTENTION_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        if rows.is_empty() {
            return Ok(empty(
                "Nothing needs attention",
                "No refund after shipping and no purged address.",
            ));
        }
        let open = rows.iter().filter(|r| r.3.is_none()).count();
        let rows = rows
            .into_iter()
            .map(|(order_id, reason, since, cleared)| {
                let tone = cleared.is_none().then_some(Tone::Err);
                row(
                    vec![
                        text(CellKind::Mono, order_id),
                        toned(CellKind::Badge, reason, tone),
                        text(CellKind::Time, since),
                        opt(CellKind::Time, cleared),
                    ],
                    None,
                    Vec::new(),
                )
            })
            .collect();
        let mut body = table(
            vec![
                column("order", "Order", CellKind::Mono, Align::Left),
                column("reason", "Reason", CellKind::Badge, Align::Left),
                column("since", "Since", CellKind::Time, Align::Left),
                column("cleared", "Cleared", CellKind::Time, Align::Left),
            ],
            rows,
            Noun::new("row", "rows"),
        );
        body.meta = Some(format!("{open} open"));
        Ok(body)
    }

    async fn jobs(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(String, String, i32, String, String)> = sqlx::query_as(JOBS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        if rows.is_empty() {
            return Ok(empty(
                "No order jobs need attention",
                "Every paid order reached the ERP.",
            ));
        }
        let rows = rows
            .into_iter()
            .map(|(order_id, state, attempts, error, updated)| {
                let tone = if state == "pending" { Tone::Warn } else { Tone::Err };
                row(
                    vec![
                        text(CellKind::Mono, order_id),
                        toned(CellKind::Badge, state, Some(tone)),
                        text(CellKind::Number, attempts.to_string()),
                        opt(CellKind::Mono, Some(error)),
                        text(CellKind::Time, updated),
                    ],
                    None,
                    Vec::new(),
                )
            })
            .collect();
        Ok(table(
            vec![
                column("order", "Order", CellKind::Mono, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("attempts", "Attempts", CellKind::Number, Align::Right),
                Column {
                    wrap: true,
                    ..column("error", "Last error", CellKind::Mono, Align::Left)
                },
                column("updated", "Updated", CellKind::Time, Align::Left),
            ],
            rows,
            Noun::new("job", "jobs"),
        ))
    }

    async fn skipped(&self) -> Result<PanelBody, Error> {
        let rows: Vec<(String, String, String)> = sqlx::query_as(SKIPPED_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        if rows.is_empty() {
            return Ok(empty(
                "No skipped products",
                "Every ERP product passed the store's checks.",
            ));
        }
        let rows = rows
            .into_iter()
            .map(|(reference, reason, seen)| {
                row(
                    vec![
                        text(CellKind::Mono, reference),
                        text(CellKind::Text, reason),
                        text(CellKind::Time, seen),
                    ],
                    None,
                    Vec::new(),
                )
            })
            .collect();
        Ok(table(
            vec![
                column("reference", "Reference", CellKind::Mono, Align::Left),
                Column {
                    wrap: true,
                    ..column("reason", "Reason", CellKind::Text, Align::Left)
                },
                column("seen", "Seen", CellKind::Time, Align::Left),
            ],
            rows,
            Noun::new("product", "products"),
        ))
    }

    fn fake_banner(&self) -> Result<Option<PanelBody>, Error> {
        Ok(match self.setup()?.kind {
            ProviderKind::Fake => None,
            ProviderKind::Odoo => Some(empty("No fake ERP", FAKE_ONLY)),
        })
    }

    async fn fake_products(&self) -> Result<PanelBody, Error> {
        if let Some(body) = self.fake_banner()? {
            return Ok(body);
        }
        let rows: Vec<ProductRow> = sqlx::query_as(FAKE_PRODUCTS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let rows = rows
            .into_iter()
            .map(product)
            .map(|p| {
                row(
                    vec![
                        text(CellKind::Mono, p.external_ref.clone()),
                        text(CellKind::Text, p.title.clone()),
                        text(CellKind::Text, money(p.price, &p.currency)),
                        if p.active {
                            toned(CellKind::Badge, "active", Some(Tone::Ok))
                        } else {
                            toned(CellKind::Badge, "inactive", Some(Tone::Warn))
                        },
                        text(CellKind::Number, p.level.to_string()),
                    ],
                    Some(p.external_ref),
                    vec![
                        EDIT_PRODUCT.to_string(),
                        SET_LEVEL.to_string(),
                        REMOVE_PRODUCT.to_string(),
                    ],
                )
            })
            .collect();
        Ok(table(
            vec![
                column("reference", "Reference", CellKind::Mono, Align::Left),
                column("title", "Title", CellKind::Text, Align::Left),
                column("price", "Price", CellKind::Text, Align::Right),
                column("active", "Active", CellKind::Badge, Align::Left),
                column("level", "Stock level", CellKind::Number, Align::Right),
            ],
            rows,
            Noun::new("product", "products"),
        ))
    }

    async fn fake_orders(&self) -> Result<PanelBody, Error> {
        if let Some(body) = self.fake_banner()? {
            return Ok(body);
        }
        let rows: Vec<SalesOrderRow> = sqlx::query_as(FAKE_ORDERS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let rows = rows
            .into_iter()
            .map(|(id, reference, customer, state, picking_done, tracking)| {
                let open = state == "sale" && !picking_done;
                let tone = match state.as_str() {
                    "sale" => Some(Tone::Ok),
                    "cancel" => Some(Tone::Err),
                    _ => None,
                };
                row(
                    vec![
                        text(CellKind::Mono, id),
                        text(CellKind::Mono, reference.clone()),
                        text(CellKind::Mono, customer),
                        toned(CellKind::Badge, state, tone),
                        if picking_done {
                            toned(CellKind::Badge, "done", Some(Tone::Ok))
                        } else {
                            toned(CellKind::Badge, "open", None)
                        },
                        opt(CellKind::Mono, Some(tracking)),
                    ],
                    Some(reference),
                    if open {
                        vec![COMPLETE_PICKING.to_string()]
                    } else {
                        Vec::new()
                    },
                )
            })
            .collect();
        Ok(table(
            vec![
                column("id", "Sales order", CellKind::Mono, Align::Left),
                column("reference", "Reference", CellKind::Mono, Align::Left),
                column("customer", "Customer", CellKind::Mono, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("picking", "Picking", CellKind::Badge, Align::Left),
                column("tracking", "Tracking", CellKind::Mono, Align::Left),
            ],
            rows,
            Noun::new("sales order", "sales orders"),
        ))
    }

    async fn fake_product(&self, reference: &str) -> Result<ErpProduct, Error> {
        let r: Option<ProductRow> = sqlx::query_as(FAKE_PRODUCT_SQL)
            .bind(reference)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        r.map(product)
            .ok_or_else(|| Error::not_found(format!("erp: no fake product {reference}")))
    }

    /// Marks the sync due and returns; the sync worker's next tick runs the pass under the sync
    /// lease. A pass outlives the portal's invoke deadline, so the request never owns one.
    async fn sync_now(&self) -> Result<InvokeOutcome, Error> {
        self.setup()?;
        let mut conn = self.svc.pool.acquire().await.map_err(internal)?;
        mark_due_on(&mut conn).await.map_err(internal)?;
        drop(conn);
        Ok(done(
            "Sync requested; the next pass starts within a few seconds — see the Sync panel",
        ))
    }

    async fn set_key(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let setup = self.setup()?;
        let Some(kek) = &setup.kek else {
            return Err(Error::unavailable(format!(
                "erp: {SECRETS_KEK_ENV} is not set, so the Odoo API key cannot be stored"
            )));
        };
        let value = req.input.get(FIELD_KEY).map(String::as_str).unwrap_or("");
        if value.trim().is_empty() {
            return Ok(field_error(FIELD_KEY, "Enter the API key"));
        }
        let replaced = self.key_updated().await?.is_some();
        secrets::store_secret(&self.svc.pool, kek, ODOO_API_KEY, value.trim())
            .await
            .map_err(internal)?;
        let effect = match &setup.odoo {
            Some(odoo) => {
                let stored = secrets::load_secret(&self.svc.pool, kek, ODOO_API_KEY)
                    .await
                    .map_err(internal)?
                    .ok_or_else(|| Error::internal("erp: the Odoo API key just stored is missing"))?;
                odoo.reload(stored);
                "erp uses it now".to_owned()
            }
            None => format!("erp uses it once it starts with {PROVIDER_ENV}={ODOO_PROVIDER}"),
        };
        Ok(done(format!(
            "Odoo API key {}; {effect}",
            if replaced { "replaced" } else { "set" }
        )))
    }

    async fn add_product(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = req.input.get(FIELD_REFERENCE).map(|s| s.trim()).unwrap_or("");
        if reference.is_empty() {
            return Ok(field_error(FIELD_REFERENCE, "Enter the reference"));
        }
        if self.fake_product(reference).await.is_ok() {
            return Ok(field_error(FIELD_REFERENCE, "The fake ERP already has this reference"));
        }
        let p = match product_input(reference.to_string(), &req.input) {
            Ok(p) => p,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        self.fake.put_product(&p).await.map_err(erp_error)?;
        Ok(done(format!(
            "{reference} added to the fake ERP; the next sync applies it"
        )))
    }

    async fn edit_product(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        self.fake_product(reference).await?;
        let p = match product_input(reference.to_string(), &req.input) {
            Ok(p) => p,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        self.fake.put_product(&p).await.map_err(erp_error)?;
        Ok(done(format!(
            "{reference} saved in the fake ERP; the next sync applies it"
        )))
    }

    async fn set_level(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        let mut errors = BTreeMap::new();
        let level = int(&req.input, FIELD_LEVEL, "The stock level", &mut errors);
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        if !self.fake.set_level(reference, level).await.map_err(erp_error)? {
            return Err(Error::not_found(format!("erp: no fake product {reference}")));
        }
        Ok(done(format!(
            "{reference} stock level set to {level}; the next sync applies it"
        )))
    }

    async fn remove_product(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        self.fake_product(reference).await?;
        self.fake.remove_product(reference).await.map_err(erp_error)?;
        Ok(done(format!("{reference} removed from the fake ERP")))
    }

    async fn complete_picking(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let reference = item(req.item.as_deref())?;
        let tracking = req.input.get(FIELD_TRACKING).map(|s| s.trim()).unwrap_or("");
        if tracking.is_empty() {
            return Ok(field_error(FIELD_TRACKING, "Enter the tracking number"));
        }
        if !self
            .fake
            .complete_picking(reference, tracking)
            .await
            .map_err(erp_error)?
        {
            return Err(Error::conflict(format!(
                "erp: the fake ERP has no confirmed sales order {reference}"
            )));
        }
        Ok(done(format!(
            "Picking of {reference} done; the next sync reports it shipped"
        )))
    }
}

#[async_trait]
impl Provider for ErpAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            CONNECTION => self.connection().await,
            API_KEY => self.api_key().await,
            SYNC => self.sync().await,
            NAV_ATTENTION => self.nav_counter().await.map(PanelBody::new),
            ATTENTION => self.attention().await,
            JOBS => self.jobs().await,
            SKIPPED => self.skipped().await,
            FAKE_PRODUCTS => self.fake_products().await,
            FAKE_ORDERS => self.fake_orders().await,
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
        match req.action.as_str() {
            SET_KEY => self.set_key(&req).await,
            SYNC_NOW => self.sync_now().await,
            ADD_PRODUCT => {
                self.fake_only()?;
                self.add_product(&req).await
            }
            EDIT_PRODUCT => {
                self.fake_only()?;
                self.edit_product(&req).await
            }
            SET_LEVEL => {
                self.fake_only()?;
                self.set_level(&req).await
            }
            REMOVE_PRODUCT => {
                self.fake_only()?;
                self.remove_product(&req).await
            }
            COMPLETE_PICKING => {
                self.fake_only()?;
                self.complete_picking(&req).await
            }
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            EDIT_PRODUCT => {
                self.fake_only()?;
                let p = self.fake_product(item(req.item.as_deref())?).await?;
                Ok(Then::Form(form(
                    product_fields(Some(&p)),
                    "Save",
                    &format!("Edit {}", p.external_ref),
                )))
            }
            REMOVE_PRODUCT => {
                self.fake_only()?;
                Ok(Then::Confirm(remove_confirm(item(req.item.as_deref())?)))
            }
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
