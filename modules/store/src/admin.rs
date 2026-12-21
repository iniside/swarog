//! The store control-plane provider: the Shop section's Products & offers, Orders and Payment
//! providers pages, with refunds by order or payment ref and the fake provider's sealed secret.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use controlplane::Emphasis;
use controlplane::{
    ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, ContributionDecl,
    DataTable, Delta, EntityRef, Field, FieldKind, FilterDef, FilterKind, FormSpec, InvokeCall, InvokeOutcome, KpiTile,
    Layout, Link, Manifest, NavEntry, NavSection, Noun, PageDecl, PageInfo, Palette, PanelBody, PanelQuery, Point,
    PrepareCall, Primitive, PropertyList, Provider, QueueItem, QueueState, ReasonReq, Role, Row, SearchHit,
    SearchQuery, Then, Tone, WorkQueue, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::{Error, Status};
use sealing::Kek;
use storeapi::SOURCE_OWN;

use crate::fake::{FakeProvider, FAKE};
use crate::providers::stripe::{StripeProvider, STRIPE};
use crate::secrets::{self, FAKE_WEBHOOK_SECRET, STRIPE_SECRET_KEY, STRIPE_WEBHOOK_SECRET};
use crate::service::{internal, Service};
use crate::webhooks::WEBHOOK_ROUTE;
use crate::{arm_fake, arm_stripe, SECRETS_KEK_ENV};

const MODULE: &str = "store";
const SECTION: &str = "shop";
const SECTION_ORDER: i32 = 35;

const PRODUCTS_PAGE: &str = "products";
const ORDERS_PAGE: &str = "orders";
const PROVIDERS_PAGE: &str = "providers";

const TILES: &str = "products.tiles";
const PRODUCTS: &str = "products.table";
const ORDERS: &str = "orders.queue";
const MISMATCHES: &str = "orders.mismatches";
const REFUNDS: &str = "orders.refunds";
const FAKE_PROVIDER: &str = "providers.fake";
const FAKE_SECRET: &str = "providers.fake.secret";
const STRIPE_PROVIDER: &str = "providers.stripe";

pub(crate) const REFUND: &str = "refund";
pub(crate) const REFUND_PAYMENT: &str = "refund-payment";
pub(crate) const REFUND_BY_REF: &str = "refund-by-ref";
pub(crate) const SET_SECRET: &str = "set-secret";
pub(crate) const SET_STRIPE_SECRETS: &str = "set-stripe-secrets";
const NEW_PRODUCT: &str = "new-product";
const EDIT_OFFER: &str = "edit-offer";
const SET_STOCK: &str = "set-stock";
const RETIRE: &str = "retire";

pub(crate) const FIELD_PROVIDER: &str = "provider";
pub(crate) const FIELD_PAYMENT_REF: &str = "payment_ref";
const FIELD_AMOUNT: &str = "amount";
pub(crate) const FIELD_SECRET: &str = "secret";
pub(crate) const FIELD_STRIPE_KEY: &str = "secret_key";
pub(crate) const FIELD_STRIPE_WEBHOOK: &str = "webhook_secret";

const FILTER_SOURCE: &str = "source";
const FILTER_OFFER: &str = "offer";
const OFFER_STATES: [&str; 3] = ["active", "inactive", "retired"];

const PAGE_SIZE: usize = 25;
const LIST_CAP: i64 = 100;

const WAIT_NOTE: &str = "Wait records nothing: the order stays in the queue until it is handled by hand (restocked, \
                         refunded by payment ref, or refunded automatically after STORE_AUTO_REFUND_AFTER).";
const ERP_NOTE: &str = "ERP products come from the sync and cannot be edited here; their price, active flag and stock \
                        level follow the ERP. Skipped invalid ERP products are listed on the ERP page.";
const SECRET_NOTE: &str =
    "HMAC key that signs the fake provider's webhooks. It is stored sealed and never shown back; \
                           enter a new value to replace it.";
const STRIPE_NOTE: &str =
    "Stripe test-mode keys, stored sealed and never shown back. The provider is registered once both \
                           are set; leave a field empty to keep its stored value.";

/// The tabs in mockup order, with their `QueueState::key` and label.
const TABS: [(&str, &str); 5] = [
    ("attention", "Needs attention"),
    ("pending", "Pending"),
    ("paid", "Paid"),
    ("fulfilled", "Fulfilled"),
    ("closed", "Refunded, chargeback, cancelled"),
];

pub(crate) struct StoreAdmin {
    svc: Arc<Service>,
    fake: Arc<FakeProvider>,
    stripe: Arc<StripeProvider>,
    kek: Option<Kek>,
}

impl StoreAdmin {
    pub(crate) fn new(
        svc: Arc<Service>,
        fake: Arc<FakeProvider>,
        stripe: Arc<StripeProvider>,
        kek: Option<Kek>,
    ) -> StoreAdmin {
        StoreAdmin { svc, fake, stripe, kek }
    }
}

/// The payment a refund of an order takes: the order's own payment while it is paid, else
/// its one mismatched payment.
struct RefundTarget {
    provider: String,
    payment_ref: String,
    amount: i64,
    currency: String,
    mismatch: bool,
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

fn money(amount: i64, currency: &str) -> String {
    let sign = if amount < 0 { "-" } else { "" };
    let abs = amount.unsigned_abs();
    format!("{sign}{}.{:02} {currency}", abs / 100, abs % 100)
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

fn search(req: &PanelQuery) -> Option<String> {
    req.search.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(like)
}

fn param<'a>(req: &'a PanelQuery, key: &str) -> Option<&'a str> {
    req.params.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

fn done(message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message: message.into(),
        reveal: None,
        redirect: None,
    }
}

fn order_tone(state: &str) -> Option<Tone> {
    match state {
        "pending" => Some(Tone::Info),
        "paid" | "fulfilled" => Some(Tone::Ok),
        "chargeback" => Some(Tone::Err),
        _ => None,
    }
}

fn reason_tone(reason: &str) -> Tone {
    if reason == "out_of_stock" {
        Tone::Warn
    } else {
        Tone::Err
    }
}

fn order_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|s| !s.is_empty())
        .ok_or_else(|| Error::invalid("store: this action needs an order"))
}

/// A mismatch row's item, `<provider>:<payment ref>`.
pub(crate) fn payment_item(item: Option<&str>) -> Result<(&str, &str), Error> {
    item.and_then(|s| s.split_once(':'))
        .filter(|(p, r)| !p.is_empty() && !r.is_empty())
        .ok_or_else(|| Error::invalid("store: this action needs a payment as provider:ref"))
}

fn contribution(id: &str, point: Point, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_string(),
        point,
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

fn string_field(key: &str, label: &str) -> Field {
    Field {
        key: key.to_string(),
        label: label.to_string(),
        kind: FieldKind::String,
        required: true,
        help: None,
        default: None,
        readonly: false,
        mono: true,
        placeholder: None,
    }
}

fn form(fields: Vec<Field>, submit_label: &str) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit_label.to_string(),
        note: None,
        revision: None,
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn refund_by_ref_form() -> FormSpec {
    form(
        vec![
            Field {
                default: Some(FAKE.to_string()),
                ..string_field(FIELD_PROVIDER, "Provider")
            },
            Field {
                help: Some("The payment to refund; it may belong to an order or sit in the mismatch list.".to_string()),
                ..string_field(FIELD_PAYMENT_REF, "Payment ref")
            },
            Field {
                required: false,
                readonly: true,
                mono: false,
                default: Some("full payment".to_string()),
                help: Some("The store refunds the whole payment.".to_string()),
                ..string_field(FIELD_AMOUNT, "Amount")
            },
        ],
        "Request refund",
    )
}

fn refund_confirm(t: &RefundTarget, order_id: &str) -> ConfirmSpec {
    let body = if t.mismatch {
        format!(
            "Refunds by payment ref, with the payment provider {}. After the provider verifies the refund, the \
             payment_mismatch reason on {order_id} is cleared and its mismatch row is removed. The refund stays in \
             the refund history.",
            t.provider
        )
    } else {
        format!(
            "Refunds by payment ref, with the payment provider {}. The store refunds the whole payment.",
            t.provider
        )
    };
    ConfirmSpec {
        title: format!("Refund payment {}?", t.payment_ref),
        body,
        tone: ConfirmTone::Danger,
        impact: vec![
            ("Provider".to_string(), text(CellKind::Mono, t.provider.clone())),
            ("Payment ref".to_string(), text(CellKind::Mono, t.payment_ref.clone())),
            ("Order".to_string(), text(CellKind::Mono, order_id)),
            ("Amount".to_string(), text(CellKind::Mono, money(t.amount, &t.currency))),
        ],
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Request refund".to_string(),
    }
}

pub(crate) fn manifest() -> Manifest {
    let placeholder = ConfirmSpec {
        title: "Refund this payment?".to_string(),
        body: "The store refunds the whole payment.".to_string(),
        tone: ConfirmTone::Danger,
        impact: Vec::new(),
        reason: ReasonReq::None,
        reason_hint: None,
        type_to_confirm: None,
        confirm_label: "Request refund".to_string(),
    };
    let entry = |id: &str, label: &str, icon: &str, order: i32| NavEntry {
        section: SECTION.to_string(),
        id: id.to_string(),
        label: label.to_string(),
        icon: icon.to_string(),
        order,
        page: id.to_string(),
        counter: None,
    };
    let page = |id: &str, title: &str, subtitle: &str, tiles: Vec<String>, panels: &[&str], params: &[&str]| PageDecl {
        id: id.to_string(),
        title: title.to_string(),
        subtitle: subtitle.to_string(),
        head_actions: Vec::new(),
        tiles,
        layout: Layout::Stack(panels.iter().map(|p| p.to_string()).collect()),
        params: params.iter().map(|p| p.to_string()).collect(),
    };
    let own_row = |id: &str, label: &str, icon: &str, order: i32| ActionDecl {
        implemented: false,
        emphasis: Emphasis::Ghost,
        ..action(
            id,
            ActionPoint::TableRow(PRODUCTS.to_string()),
            label,
            icon,
            order,
            Then::Invoke,
        )
    };
    Manifest {
        module: MODULE.to_string(),
        sections: vec![NavSection {
            id: SECTION.to_string(),
            label: "Shop".to_string(),
            order: SECTION_ORDER,
        }],
        entries: vec![
            entry(PRODUCTS_PAGE, "Products & offers", "box", 10),
            entry(ORDERS_PAGE, "Orders", "coins", 20),
            entry(PROVIDERS_PAGE, "Payment providers", "server", 30),
        ],
        pages: vec![
            page(
                PRODUCTS_PAGE,
                "Products & offers",
                "The store catalog: a product, its fiat offer and its stock level.",
                vec![TILES.to_string()],
                &[PRODUCTS],
                &[FILTER_SOURCE, FILTER_OFFER],
            ),
            page(
                ORDERS_PAGE,
                "Orders",
                "Orders, the attention queue and refunds by payment ref.",
                Vec::new(),
                &[ORDERS, MISMATCHES, REFUNDS],
                &[],
            ),
            page(
                PROVIDERS_PAGE,
                "Payment providers",
                "Registered payment providers and their write-only secrets.",
                Vec::new(),
                &[FAKE_PROVIDER, FAKE_SECRET, STRIPE_PROVIDER],
                &[],
            ),
        ],
        entity_kinds: Vec::new(),
        contributions: vec![
            contribution(TILES, Point::Page(PRODUCTS_PAGE.to_string()), 0, "Products"),
            contribution(
                PRODUCTS,
                Point::Page(PRODUCTS_PAGE.to_string()),
                10,
                "Products and offers",
            ),
            contribution(ORDERS, Point::Page(ORDERS_PAGE.to_string()), 10, "Orders"),
            contribution(
                MISMATCHES,
                Point::Page(ORDERS_PAGE.to_string()),
                20,
                "Payment mismatches",
            ),
            contribution(REFUNDS, Point::Page(ORDERS_PAGE.to_string()), 30, "Refund history"),
            contribution(
                FAKE_PROVIDER,
                Point::Page(PROVIDERS_PAGE.to_string()),
                10,
                "Fake payment provider",
            ),
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(
                    FAKE_SECRET,
                    Point::Page(PROVIDERS_PAGE.to_string()),
                    20,
                    "Webhook secret",
                )
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(
                    STRIPE_PROVIDER,
                    Point::Page(PROVIDERS_PAGE.to_string()),
                    30,
                    "Stripe (test mode)",
                )
            },
        ],
        actions: vec![
            ActionDecl {
                implemented: false,
                emphasis: Emphasis::Primary,
                when_empty: true,
                ..action(
                    NEW_PRODUCT,
                    ActionPoint::PanelTool(PRODUCTS.to_string()),
                    "New own product",
                    "plus",
                    10,
                    Then::Invoke,
                )
            },
            own_row(EDIT_OFFER, "Edit offer…", "edit", 10),
            own_row(SET_STOCK, "Set stock level…", "box", 20),
            ActionDecl {
                danger: true,
                ..own_row(RETIRE, "Retire product…", "ban", 30)
            },
            ActionDecl {
                danger: true,
                prepare: true,
                ..action(
                    REFUND,
                    ActionPoint::QueueRow(ORDERS.to_string()),
                    "Refund",
                    "coins",
                    10,
                    Then::Confirm(placeholder.clone()),
                )
            },
            ActionDecl {
                danger: true,
                prepare: true,
                ..action(
                    REFUND_PAYMENT,
                    ActionPoint::TableRow(MISMATCHES.to_string()),
                    "Refund this payment",
                    "coins",
                    10,
                    Then::Confirm(placeholder),
                )
            },
            ActionDecl {
                when_empty: true,
                ..action(
                    REFUND_BY_REF,
                    ActionPoint::PanelTool(REFUNDS.to_string()),
                    "Refund by payment ref…",
                    "coins",
                    10,
                    Then::Form(refund_by_ref_form()),
                )
            },
            ActionDecl {
                min_role: Role::Admin,
                ..action(
                    SET_SECRET,
                    ActionPoint::PanelForm(FAKE_SECRET.to_string()),
                    "Set secret",
                    "",
                    10,
                    Then::Invoke,
                )
            },
            ActionDecl {
                min_role: Role::Admin,
                ..action(
                    SET_STRIPE_SECRETS,
                    ActionPoint::PanelForm(STRIPE_PROVIDER.to_string()),
                    "Save keys",
                    "",
                    10,
                    Then::Invoke,
                )
            },
        ],
        search: Vec::new(),
        writes: true,
    }
}

const TILES_SQL: &str = "\
SELECT count(*), count(*) FILTER (WHERE p.retired_at IS NOT NULL), \
       count(*) FILTER (WHERE p.source <> $1), count(*) FILTER (WHERE p.source = $1), \
       count(*) FILTER (WHERE p.retired_at IS NULL AND COALESCE(s.level, 0) = 0) \
  FROM store.products p LEFT JOIN store.stock_levels s ON s.product_id = p.id";

const PRODUCTS_SQL: &str = "\
SELECT p.id, p.source, p.external_ref, p.kind, p.title, o.price, o.currency, o.active, \
       to_char(o.available_from AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(o.available_until AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       to_char(p.retired_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       COALESCE(s.level, 0), \
       COALESCE((SELECT sum(r.quantity) FROM store.reservations r \
                  WHERE r.product_id = p.id AND r.expires_at > now()), 0)::bigint \
  FROM store.products p JOIN store.offers o ON o.product_id = p.id \
  LEFT JOIN store.stock_levels s ON s.product_id = p.id \
 WHERE ($1::text IS NULL OR p.title ILIKE $1 OR p.external_ref ILIKE $1) \
   AND ($2::text IS NULL OR p.source = $2) \
   AND ($3::text IS NULL OR CASE WHEN p.retired_at IS NOT NULL THEN 'retired' \
                                 WHEN o.active THEN 'active' ELSE 'inactive' END = $3) \
   AND ($4::text IS NULL OR (p.external_ref, p.id) > \
        (SELECT c.external_ref, c.id FROM store.products c WHERE c.id = $4)) \
 ORDER BY p.external_ref, p.id LIMIT $5";

type ProductRow = (
    String,
    String,
    String,
    String,
    String,
    i64,
    String,
    bool,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
);

/// Exact counts: no index covers the attention rows by order nor orders by state, which the
/// store reads this way only here.
const ORDER_COUNTS_SQL: &str = "\
SELECT (SELECT count(DISTINCT order_id) FROM store.order_attention), \
       count(*) FILTER (WHERE state = 'pending'), count(*) FILTER (WHERE state = 'paid'), \
       count(*) FILTER (WHERE state = 'fulfilled'), \
       count(*) FILTER (WHERE state IN ('refunded', 'chargeback', 'cancelled')) \
  FROM store.orders";

const ORDERS_SQL: &str = "\
SELECT o.id, o.user_id, o.state, o.total, o.currency, o.paid_provider, o.payment_ref, \
       to_char(o.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
       ARRAY(SELECT a.reason FROM store.order_attention a WHERE a.order_id = o.id ORDER BY a.since, a.reason), \
       ARRAY(SELECT to_char(a.since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM store.order_attention a \
              WHERE a.order_id = o.id ORDER BY a.since, a.reason), \
       EXISTS (SELECT 1 FROM store.payment_mismatches m WHERE m.order_id = o.id) \
  FROM store.orders o \
 WHERE CASE $1 WHEN 'attention' THEN EXISTS (SELECT 1 FROM store.order_attention a WHERE a.order_id = o.id) \
               WHEN 'closed' THEN o.state IN ('refunded', 'chargeback', 'cancelled') \
               ELSE o.state = $1 END \
   AND ($2::text IS NULL OR o.id ILIKE $2 OR o.user_id ILIKE $2 OR o.payment_ref ILIKE $2 \
        OR EXISTS (SELECT 1 FROM store.payment_mismatches m WHERE m.order_id = o.id AND m.payment_ref ILIKE $2)) \
   AND ($3::text IS NULL OR (o.created_at, o.id) < \
        (SELECT c.created_at, c.id FROM store.orders c WHERE c.id = $3)) \
 ORDER BY o.created_at DESC, o.id DESC LIMIT $4";

type OrderRow = (
    String,
    String,
    String,
    i64,
    String,
    Option<String>,
    Option<String>,
    String,
    Vec<String>,
    Vec<String>,
    bool,
);

const MISMATCHES_SQL: &str = "\
SELECT m.provider, m.payment_ref, m.order_id, m.amount, m.currency, o.total, o.currency, \
       to_char(m.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), count(*) OVER () \
  FROM store.payment_mismatches m JOIN store.orders o ON o.id = m.order_id \
 ORDER BY m.created_at DESC, m.provider, m.payment_ref LIMIT $1";

type MismatchRow = (String, String, String, i64, String, i64, String, String, i64);

const MISMATCH_SQL: &str = "\
SELECT order_id, amount, currency FROM store.payment_mismatches WHERE provider = $1 AND payment_ref = $2";

const ORDER_MISMATCHES_SQL: &str = "\
SELECT provider, payment_ref, amount, currency FROM store.payment_mismatches WHERE order_id = $1 \
 ORDER BY provider, payment_ref";

const REFUND_ORDER_SQL: &str = "\
SELECT state, paid_provider, payment_ref, total, currency FROM store.orders WHERE id = $1";

type RefundOrderRow = (String, Option<String>, Option<String>, i64, String);

/// A done refund of a payment that is not its order's own paid payment was a mismatch
/// refund, whose verification cleared the mismatch row.
const REFUNDS_SQL: &str = "\
SELECT j.provider, j.ref, j.order_id, j.amount, j.currency, j.state, \
       to_char(j.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), j.last_error, \
       j.state = 'done' AND (o.paid_provider IS DISTINCT FROM j.provider OR o.payment_ref IS DISTINCT FROM j.ref), \
       count(*) OVER () \
  FROM store.payment_jobs j JOIN store.orders o ON o.id = j.order_id \
 WHERE j.kind = 'refund' \
 ORDER BY j.created_at DESC, j.id DESC LIMIT $1";

type RefundRow = (
    String,
    String,
    String,
    Option<i64>,
    Option<String>,
    String,
    String,
    Option<String>,
    bool,
    i64,
);

const PROVIDER_SQL: &str = "\
SELECT (SELECT count(*) FROM store.webhook_inbox WHERE provider = $1), \
       (SELECT to_char(max(received_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
          FROM store.webhook_inbox WHERE provider = $1), \
       (SELECT count(*) FROM store.payment_sessions WHERE provider = $1), \
       (SELECT to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM store.secrets WHERE name = $2)";

const SECRET_SET_SQL: &str = "SELECT EXISTS (SELECT 1 FROM store.secrets WHERE name = $1)";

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

impl StoreAdmin {
    async fn tiles(&self) -> Result<PanelBody, Error> {
        let (all, retired, feed, own, out): (i64, i64, i64, i64, i64) = sqlx::query_as(TILES_SQL)
            .bind(SOURCE_OWN)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(PanelBody::new(Primitive::KpiTiles(vec![
            tile("Products", all, &format!("{} retired", thousands(retired))),
            tile("From the ERP", feed, "synced, read-only here"),
            tile("Own", own, "created in the portal"),
            tile("Out of stock", out, "level 0"),
        ])))
    }

    async fn products(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let needle = search(req);
        let source = param(req, FILTER_SOURCE);
        let offer = param(req, FILTER_OFFER);
        if let Some(o) = offer.filter(|o| !OFFER_STATES.contains(o)) {
            return Err(Error::invalid(format!("store: unknown offer state {o:?}")));
        }
        let mut rows: Vec<ProductRow> = sqlx::query_as(PRODUCTS_SQL)
            .bind(needle.as_deref())
            .bind(source)
            .bind(offer)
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
        let narrowed = needle.is_some() || source.is_some() || offer.is_some();
        let total = if narrowed {
            None
        } else {
            let n: i64 = sqlx::query_scalar("SELECT count(*) FROM store.products")
                .fetch_one(&self.svc.pool)
                .await
                .map_err(internal)?;
            Some(n.max(0) as u64)
        };
        let table = DataTable {
            columns: vec![
                column("product", "Product", CellKind::Text, Align::Left),
                column("ref", "Reference", CellKind::Mono, Align::Left),
                column("source", "Source", CellKind::Badge, Align::Left),
                column("price", "Price", CellKind::Mono, Align::Right),
                column("offer", "Offer", CellKind::Badge, Align::Left),
                column("window", "Window", CellKind::Time, Align::Left),
                column("stock", "Stock", CellKind::Number, Align::Right),
                column("held", "Held", CellKind::Number, Align::Right),
            ],
            rows: rows.into_iter().map(product_row).collect(),
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total,
            },
            filters: vec![
                FilterDef {
                    key: FILTER_SOURCE.to_string(),
                    label: "Source".to_string(),
                    kind: FilterKind::Text,
                },
                FilterDef {
                    key: FILTER_OFFER.to_string(),
                    label: "State".to_string(),
                    kind: FilterKind::Select(OFFER_STATES.iter().map(|s| s.to_string()).collect()),
                },
            ],
            search_placeholder: Some("Title or reference".to_string()),
            selectable: false,
            list_columns_for: None,
            list_columns_at: 0,
            item_noun: Some(Noun::new("product", "products")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = Some(Banner {
            tone: Tone::Info,
            text: ERP_NOTE.to_string(),
        });
        Ok(body)
    }

    async fn orders(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let selected = match req.queue_state.as_deref() {
            None => 0,
            Some(key) => TABS
                .iter()
                .position(|(k, _)| *k == key)
                .ok_or_else(|| Error::invalid(format!("store: unknown order state {key:?}")))?,
        };
        let tab = TABS[selected].0;
        let needle = search(req);
        let counts: (i64, i64, i64, i64, i64) = sqlx::query_as(ORDER_COUNTS_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let counts = [counts.0, counts.1, counts.2, counts.3, counts.4];
        let mut rows: Vec<OrderRow> = sqlx::query_as(ORDERS_SQL)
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
            items: rows.into_iter().map(order_item_row).collect(),
            item_label: "Order".to_string(),
            item_noun: Noun::new("order", "orders"),
            columns: vec![
                column("user", "User", CellKind::User, Align::Left),
                column("state", "State", CellKind::Badge, Align::Left),
                column("attention", "Needs attention", CellKind::Badge, Align::Left),
                column("total", "Total", CellKind::Mono, Align::Right),
                column("payment", "Payment", CellKind::Ref, Align::Left),
                column("created", "Created", CellKind::Time, Align::Left),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: needle.is_none().then(|| counts[selected].max(0) as u64),
            },
            filters: Vec::new(),
            search_placeholder: Some("Order id, user or payment ref".to_string()),
            selectable: false,
        };
        let mut body = PanelBody::new(Primitive::WorkQueue(queue));
        body.meta = Some("attention queue".to_string());
        body.foot = Some(WAIT_NOTE.to_string());
        Ok(body)
    }

    async fn mismatches(&self) -> Result<PanelBody, Error> {
        let rows: Vec<MismatchRow> = sqlx::query_as(MISMATCHES_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.8);
        let table = DataTable {
            columns: vec![
                column("payment", "Payment", CellKind::Ref, Align::Left),
                column("order", "Order", CellKind::Mono, Align::Left),
                column("paid", "Paid", CellKind::Mono, Align::Right),
                column("why", "Why", CellKind::Text, Align::Left),
                column("seen", "Seen", CellKind::Time, Align::Left),
            ],
            rows: rows
                .into_iter()
                .map(
                    |(provider, payment_ref, order_id, amount, currency, total, order_currency, seen, _)| {
                        let why = if amount == total && currency == order_currency {
                            "the order was paid by another payment".to_string()
                        } else {
                            format!(
                                "amount {} paid, order total {}",
                                money(amount, &currency),
                                money(total, &order_currency)
                            )
                        };
                        Row {
                            entity: None,
                            cells: vec![
                                text(CellKind::Ref, format!("{provider}:{payment_ref}")),
                                text(CellKind::Mono, order_id),
                                text(CellKind::Mono, money(amount, &currency)),
                                text(CellKind::Text, why),
                                text(CellKind::Time, seen),
                            ],
                            highlight: false,
                            item: Some(format!("{provider}:{payment_ref}")),
                            actions: vec![REFUND_PAYMENT.to_string()],
                        }
                    },
                )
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
            item_noun: Some(Noun::new("payment", "payments")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.meta = Some(thousands(total));
        Ok(body)
    }

    async fn refunds(&self) -> Result<PanelBody, Error> {
        let rows: Vec<RefundRow> = sqlx::query_as(REFUNDS_SQL)
            .bind(LIST_CAP)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total = rows.first().map_or(0, |r| r.9);
        let table = DataTable {
            columns: vec![
                column("payment", "Payment", CellKind::Ref, Align::Left),
                column("order", "Order", CellKind::Mono, Align::Left),
                column("amount", "Amount", CellKind::Mono, Align::Right),
                column("state", "State", CellKind::Badge, Align::Left),
                column("requested", "Requested", CellKind::Time, Align::Left),
                Column {
                    wrap: true,
                    ..column("error", "Last error", CellKind::Mono, Align::Left)
                },
            ],
            rows: rows
                .into_iter()
                .map(
                    |(provider, payment_ref, order_id, amount, currency, state, at, last_error, cleared, _)| {
                        let amount = match (amount, currency) {
                            (Some(a), Some(c)) => text(CellKind::Mono, money(a, &c)),
                            _ => dash(),
                        };
                        let tone = match state.as_str() {
                            "done" => Tone::Ok,
                            "parked" => Tone::Err,
                            _ => Tone::Info,
                        };
                        let error = match last_error.filter(|e| !e.is_empty()) {
                            Some(e) => text(CellKind::Mono, e),
                            None if cleared => text(CellKind::Text, "mismatch cleared"),
                            None => dash(),
                        };
                        Row {
                            entity: None,
                            cells: vec![
                                text(CellKind::Ref, format!("{provider}:{payment_ref}")),
                                text(CellKind::Mono, order_id),
                                amount,
                                toned(CellKind::Badge, state, Some(tone)),
                                text(CellKind::Time, at),
                                error,
                            ],
                            highlight: false,
                            item: None,
                            actions: Vec::new(),
                        }
                    },
                )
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
            item_noun: Some(Noun::new("refund", "refunds")),
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.meta = Some("by payment ref".to_string());
        Ok(body)
    }

    async fn fake_provider(&self) -> Result<PanelBody, Error> {
        let (inbox, last, sessions, replaced): (i64, Option<String>, i64, Option<String>) =
            sqlx::query_as(PROVIDER_SQL)
                .bind(FAKE)
                .bind(FAKE_WEBHOOK_SECRET)
                .fetch_one(&self.svc.pool)
                .await
                .map_err(internal)?;
        let registered = self.svc.provider_names().iter().any(|n| n == FAKE);
        let events = if inbox == 1 { "event" } else { "events" };
        let secret = match replaced {
            Some(at) => Cell {
                more: vec![text(CellKind::Time, format!("replaced {at}"))],
                row: true,
                ..toned(CellKind::Badge, "set", Some(Tone::Ok))
            },
            None => toned(CellKind::Badge, "not set", Some(Tone::Warn)),
        };
        let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
            items: vec![
                ("Provider".to_string(), text(CellKind::Mono, FAKE)),
                (
                    "Webhook endpoint".to_string(),
                    text(CellKind::Mono, WEBHOOK_ROUTE.replace("{provider}", FAKE)),
                ),
                (
                    "Webhook inbox".to_string(),
                    text(
                        CellKind::Text,
                        format!(
                            "{} {events} · last {}",
                            thousands(inbox),
                            last.as_deref().unwrap_or("—")
                        ),
                    ),
                ),
                (
                    "Checkout sessions".to_string(),
                    text(CellKind::Number, thousands(sessions)),
                ),
                ("Webhook secret".to_string(), secret),
            ],
            columns: 1,
            item: None,
            code: None,
        }));
        body.tag = Some(if registered { "registered" } else { "not registered" }.to_string());
        Ok(body)
    }

    async fn secret_set(&self) -> Result<bool, Error> {
        self.is_stored(FAKE_WEBHOOK_SECRET).await
    }

    async fn is_stored(&self, name: &str) -> Result<bool, Error> {
        sqlx::query_scalar(SECRET_SET_SQL)
            .bind(name)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)
    }

    async fn fake_secret(&self) -> Result<PanelBody, Error> {
        let set = self.secret_set().await?;
        let help = if set {
            SECRET_NOTE.to_string()
        } else {
            format!("{SECRET_NOTE} Without it the provider stays unregistered and checkout cannot take payment.")
        };
        let field = Field {
            help: Some(help),
            placeholder: Some(
                if set {
                    "Replace the secret…"
                } else {
                    "Enter the secret…"
                }
                .to_string(),
            ),
            ..string_field(FIELD_SECRET, "Webhook secret")
        };
        let mut body = PanelBody::new(Primitive::Form(form(vec![field], if set { "Replace" } else { "Set" })));
        body.tag = Some(if set { "set" } else { "not set" }.to_string());
        if self.kek.is_none() {
            body.banner = Some(Banner {
                tone: Tone::Warn,
                text: format!(
                    "{SECRETS_KEK_ENV} is not set: no secret can be stored, so the provider stays unregistered."
                ),
            });
        }
        Ok(body)
    }

    async fn refund_target(&self, order_id: &str) -> Result<RefundTarget, Error> {
        let order: Option<RefundOrderRow> = sqlx::query_as(REFUND_ORDER_SQL)
            .bind(order_id)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let Some((state, provider, payment_ref, total, currency)) = order else {
            return Err(Error::not_found(format!("store: no order {order_id}")));
        };
        if let (true, Some(provider), Some(payment_ref)) =
            (state == "paid" || state == "fulfilled", provider, payment_ref)
        {
            return Ok(RefundTarget {
                provider,
                payment_ref,
                amount: total,
                currency,
                mismatch: false,
            });
        }
        let mut found: Vec<(String, String, i64, String)> = sqlx::query_as(ORDER_MISMATCHES_SQL)
            .bind(order_id)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        match (found.pop(), found.is_empty()) {
            (Some((provider, payment_ref, amount, currency)), true) => Ok(RefundTarget {
                provider,
                payment_ref,
                amount,
                currency,
                mismatch: true,
            }),
            _ => Err(Error::conflict(format!(
                "store: order {order_id} has no single payment to refund; refund by payment ref"
            ))),
        }
    }

    async fn mismatch_target(&self, provider: &str, payment_ref: &str) -> Result<(String, RefundTarget), Error> {
        let row: Option<(String, i64, String)> = sqlx::query_as(MISMATCH_SQL)
            .bind(provider)
            .bind(payment_ref)
            .fetch_optional(&self.svc.pool)
            .await
            .map_err(internal)?;
        let (order_id, amount, currency) =
            row.ok_or_else(|| Error::not_found(format!("store: no mismatched payment {provider}:{payment_ref}")))?;
        Ok((
            order_id,
            RefundTarget {
                provider: provider.to_string(),
                payment_ref: payment_ref.to_string(),
                amount,
                currency,
                mismatch: true,
            },
        ))
    }

    async fn refund(&self, order_id: &str) -> Result<InvokeOutcome, Error> {
        let target = self.refund_target(order_id).await?;
        if target.mismatch {
            self.svc
                .request_refund_payment(&target.provider, &target.payment_ref)
                .await?;
        } else {
            self.svc.request_refund(order_id).await?;
        }
        Ok(done(format!("Refund of {} requested", target.payment_ref)))
    }

    async fn refund_by_ref(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let value = |key: &str| req.input.get(key).map(|v| v.trim()).unwrap_or("");
        let (provider, payment_ref) = (value(FIELD_PROVIDER), value(FIELD_PAYMENT_REF));
        let mut errors = BTreeMap::new();
        if provider.is_empty() {
            errors.insert(FIELD_PROVIDER.to_string(), "Enter the payment provider".to_string());
        }
        if payment_ref.is_empty() {
            errors.insert(FIELD_PAYMENT_REF.to_string(), "Enter the payment ref".to_string());
        }
        if !errors.is_empty() {
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        match self.svc.request_refund_payment(provider, payment_ref).await {
            Ok(()) => Ok(done(format!("Refund of {payment_ref} requested"))),
            Err(e) if e.status == Status::NotFound => Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_PAYMENT_REF.to_string(),
                "No refundable payment with that reference".to_string(),
            )]))),
            Err(e) => Err(e),
        }
    }

    async fn set_secret(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let Some(kek) = &self.kek else {
            return Err(Error::unavailable(format!(
                "store: {SECRETS_KEK_ENV} is not set, so no secret can be stored"
            )));
        };
        let value = req.input.get(FIELD_SECRET).map(String::as_str).unwrap_or("");
        if value.trim().is_empty() {
            return Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_SECRET.to_string(),
                "Enter the secret".to_string(),
            )])));
        }
        let replaced = self.secret_set().await?;
        secrets::store_secret(&self.svc.pool, kek, FAKE_WEBHOOK_SECRET, value)
            .await
            .map_err(internal)?;
        if !arm_fake(&self.svc, &self.fake, kek).await {
            return Err(internal(
                "store: the secret is stored but the fake provider was not registered; see the log",
            ));
        }
        Ok(done(if replaced { "Secret replaced" } else { "Secret set" }))
    }

    async fn stripe_provider(&self) -> Result<PanelBody, Error> {
        let key_set = self.is_stored(STRIPE_SECRET_KEY).await?;
        let hook_set = self.is_stored(STRIPE_WEBHOOK_SECRET).await?;
        let field = |name: &str, label: &str, set: bool| Field {
            help: Some(if set { "set" } else { "not set" }.to_string()),
            placeholder: Some(if set { "Replace…" } else { "Enter…" }.to_string()),
            ..string_field(name, label)
        };
        let fields = vec![
            field(FIELD_STRIPE_KEY, "Secret key (sk_test_…)", key_set),
            field(FIELD_STRIPE_WEBHOOK, "Webhook signing secret (whsec_…)", hook_set),
        ];
        let mut body = PanelBody::new(Primitive::Form(form(fields, "Save")));
        body.meta = Some(format!(
            "{STRIPE_NOTE} Webhook endpoint: {}",
            WEBHOOK_ROUTE.replace("{provider}", STRIPE)
        ));
        let registered = self.svc.provider_names().iter().any(|n| n == STRIPE);
        body.tag = Some(if registered { "registered" } else { "not registered" }.to_string());
        if self.kek.is_none() {
            body.banner = Some(Banner {
                tone: Tone::Warn,
                text: format!(
                    "{SECRETS_KEK_ENV} is not set: no secret can be stored, so the provider stays unregistered."
                ),
            });
        }
        Ok(body)
    }

    async fn set_stripe_secrets(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let Some(kek) = &self.kek else {
            return Err(Error::unavailable(format!(
                "store: {SECRETS_KEK_ENV} is not set, so no secret can be stored"
            )));
        };
        let value = |field: &str| {
            req.input
                .get(field)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };
        let entered = [
            (STRIPE_SECRET_KEY, value(FIELD_STRIPE_KEY)),
            (STRIPE_WEBHOOK_SECRET, value(FIELD_STRIPE_WEBHOOK)),
        ];
        if entered.iter().all(|(_, v)| v.is_none()) {
            return Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                FIELD_STRIPE_KEY.to_string(),
                "Enter a key or a webhook secret".to_string(),
            )])));
        }
        for (name, v) in &entered {
            if let Some(v) = v {
                secrets::store_secret(&self.svc.pool, kek, name, v)
                    .await
                    .map_err(internal)?;
            }
        }
        if arm_stripe(&self.svc, &self.stripe, kek).await {
            return Ok(done("Stripe keys saved; the provider is registered"));
        }
        if self.is_stored(STRIPE_SECRET_KEY).await? && self.is_stored(STRIPE_WEBHOOK_SECRET).await? {
            return Err(internal(
                "store: the Stripe keys are stored but the provider was not registered; see the log",
            ));
        }
        Ok(done("Stripe key saved; the provider registers once both are set"))
    }
}

fn product_row(r: ProductRow) -> Row {
    let (id, source, external_ref, kind, title, price, currency, active, from, until, retired, level, held) = r;
    let offer = match retired {
        Some(at) => Cell {
            more: vec![text(CellKind::Time, at)],
            ..toned(CellKind::Badge, "retired", None)
        },
        None if active => toned(CellKind::Badge, "active", Some(Tone::Ok)),
        None => toned(CellKind::Badge, "inactive", Some(Tone::Warn)),
    };
    let window = if from.is_some() || until.is_some() {
        text(
            CellKind::Time,
            format!(
                "{} → {}",
                from.as_deref().unwrap_or("…"),
                until.as_deref().unwrap_or("…")
            ),
        )
    } else {
        dash()
    };
    let own = source == SOURCE_OWN;
    let actions = match (own, offer.value.as_str()) {
        (false, _) => Vec::new(),
        (true, "retired") => vec![EDIT_OFFER.to_string(), SET_STOCK.to_string()],
        (true, _) => vec![EDIT_OFFER.to_string(), SET_STOCK.to_string(), RETIRE.to_string()],
    };
    let source_tone = (!own).then_some(Tone::Info);
    Row {
        entity: None,
        cells: vec![
            Cell {
                more: vec![text(CellKind::Time, format!("{id} · {kind}"))],
                ..text(CellKind::Text, title)
            },
            text(CellKind::Mono, external_ref.clone()),
            toned(CellKind::Badge, source, source_tone),
            text(CellKind::Mono, money(price, &currency)),
            offer,
            window,
            toned(CellKind::Number, thousands(level), (level == 0).then_some(Tone::Err)),
            text(CellKind::Number, thousands(held)),
        ],
        highlight: false,
        item: Some(external_ref),
        actions,
    }
}

fn order_item_row(r: OrderRow) -> QueueItem {
    let (id, user_id, state, total, currency, provider, payment_ref, created, reasons, sinces, has_mismatch) = r;
    let attention = if reasons.is_empty() {
        dash()
    } else {
        let mut cells = reasons.iter().zip(&sinces).flat_map(|(reason, since)| {
            [
                toned(CellKind::Badge, reason.replace('_', " "), Some(reason_tone(reason))),
                text(CellKind::Time, format!("since {since}")),
            ]
        });
        let first = cells.next().unwrap_or_else(dash);
        Cell {
            more: cells.collect(),
            ..first
        }
    };
    let payment = match (&provider, &payment_ref) {
        (Some(p), Some(r)) => text(CellKind::Ref, format!("{p}:{r}")),
        _ if has_mismatch => text(CellKind::Text, "unpaid; mismatch payment below"),
        _ => text(CellKind::Text, "no payment"),
    };
    let refundable = !reasons.is_empty() && (payment_ref.is_some() || has_mismatch);
    QueueItem {
        id,
        entity: None,
        state: state.clone(),
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions: if refundable {
            vec![REFUND.to_string()]
        } else {
            Vec::new()
        },
        cells: vec![
            Cell {
                link: Some(Link::Entity(EntityRef {
                    kind: "user".to_string(),
                    id: user_id.clone(),
                })),
                ..text(CellKind::User, user_id)
            },
            toned(CellKind::Badge, state.clone(), order_tone(&state)),
            attention,
            text(CellKind::Mono, money(total, &currency)),
            payment,
            text(CellKind::Time, created),
        ],
    }
}

#[async_trait]
impl Provider for StoreAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            TILES => self.tiles().await,
            PRODUCTS => self.products(&req).await,
            ORDERS => self.orders(&req).await,
            MISMATCHES => self.mismatches().await,
            REFUNDS => self.refunds().await,
            FAKE_PROVIDER => self.fake_provider().await,
            FAKE_SECRET => self.fake_secret().await,
            STRIPE_PROVIDER => self.stripe_provider().await,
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
            REFUND => self.refund(order_item(req.item.as_deref())?).await,
            REFUND_PAYMENT => {
                let (provider, payment_ref) = payment_item(req.item.as_deref())?;
                self.svc.request_refund_payment(provider, payment_ref).await?;
                Ok(done(format!("Refund of {payment_ref} requested")))
            }
            REFUND_BY_REF => self.refund_by_ref(&req).await,
            SET_SECRET => self.set_secret(&req).await,
            SET_STRIPE_SECRETS => self.set_stripe_secrets(&req).await,
            NEW_PRODUCT | EDIT_OFFER | SET_STOCK | RETIRE => Err(Error::forbidden("not implemented yet")),
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            REFUND => {
                let order_id = order_item(req.item.as_deref())?;
                let target = self.refund_target(order_id).await?;
                Ok(Then::Confirm(refund_confirm(&target, order_id)))
            }
            REFUND_PAYMENT => {
                let (provider, payment_ref) = payment_item(req.item.as_deref())?;
                let (order_id, target) = self.mismatch_target(provider, payment_ref).await?;
                Ok(Then::Confirm(refund_confirm(&target, &order_id)))
            }
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
