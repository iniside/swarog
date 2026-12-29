//! The store control-plane provider: the Shop section's Products & offers, Orders, Delivery methods, Extras,
//! Payouts, Promo codes, Product sets, Price lists and Payment providers pages, with refunds by order or payment ref the card or BLIK switch and the fake provider's sealed secret.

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

use crate::code_with_sets::SettingSaved;
use crate::fake::{FakeProvider, FAKE};
use crate::payment_methods::Method;
use crate::providers::stripe::{StripeProvider, STRIPE};
use crate::secrets::{self, FAKE_WEBHOOK_SECRET, STRIPE_SECRET_KEY, STRIPE_WEBHOOK_SECRET};
use crate::service::{internal, Service};
use crate::webhooks::WEBHOOK_ROUTE;
use crate::{arm_fake, arm_stripe, SECRETS_KEK_ENV};

#[path = "admin_delivery.rs"]
mod delivery;
#[path = "admin_extras.rs"]
mod extras;
#[path = "admin_families.rs"]
mod families;
#[path = "admin_methods.rs"]
mod methods;
#[path = "admin_order_cards.rs"]
mod order_cards;
#[path = "admin_orders.rs"]
mod orders;
#[path = "admin_payout_looks.rs"]
mod payout_looks;
#[path = "admin_payouts.rs"]
mod payouts;
#[path = "admin_price_lists.rs"]
mod price_lists;
#[path = "admin_products.rs"]
mod products;
#[path = "admin_promo.rs"]
mod promo;
#[path = "admin_refund_extras.rs"]
mod refund_extras;
#[path = "admin_refunds.rs"]
mod refunds;
#[path = "admin_sets.rs"]
mod sets;
use delivery::{delivery_actions, DELIVERY, DELIVERY_PAGE, EDIT_DELIVERY, NEW_DELIVERY};
use extras::{extra_actions, extras_contribution, extras_nav, extras_page, EDIT_EXTRA, EXTRAS, NEW_EXTRA};
use families::edit_texts_action;
pub(crate) use families::EDIT_TEXTS;
use methods::{method_actions, method_label, CHANGE_METHOD_CHOICE, METHOD_CHOICES};
use order_cards::{card_action, RETURN_CARD};
use orders::{order_item, payment_item, refund_by_ref_form, refund_confirm};
use payouts::{
    payout_actions, payout_contributions, payout_kind, payouts_nav, payouts_page, CHECK_PAYOUTS, MISSING, NAV_PAYOUTS,
    PAYOUTS, PAYOUT_FACTS, PAYOUT_HEADER, PAYOUT_LINES, PRETENDED, PRETEND_PAYOUT,
};
use price_lists::{price_list_actions, ASSIGNED, CHANGE_LIST, GIVE_LIST, LISTS, PRICE_LISTS_PAGE};
use promo::{promo_actions, EDIT_PROMO, NEW_PROMO, PROMO, PROMO_PAGE};
use refund_extras::REFUND_ORDER_AMOUNT;
use refunds::{refund_actions, LOOK_UP_REFUND, PARTIALS, REFUND_AMOUNT, SETTLE_PROBLEMS};
use sets::{set_actions, CHANGE_SETTING, EDIT_SET, NEW_SET, SETS, SETS_PAGE, SET_SETTING};

const MODULE: &str = "store";
const SECTION: &str = "shop";
const SECTION_ORDER: i32 = 35;

const PRODUCTS_PAGE: &str = "products";
const ORDERS_PAGE: &str = "orders";
const PROVIDERS_PAGE: &str = "providers";

const TILES: &str = "products.tiles";
const PRODUCTS: &str = "products.table";
const FAMILIES: &str = "products.families";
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
const FILTER_CUSTOMER: &str = "customer";
const CUSTOMER_WAITS: &str = "waits";
const OFFER_STATES: [&str; 3] = ["active", "inactive", "retired"];

const PAGE_SIZE: usize = 25;
const LIST_CAP: i64 = 100;

const WAIT_NOTE: &str =
    "An order marked out of stock stays in the queue until its money is refunded in full. A customer \
                         who asks for the money back is refunded without an operator. A customer's choice to wait is \
                         shown on the order, and the automatic refund after STORE_AUTO_REFUND_AFTER skips it.";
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
            payouts_nav(),
            entry(DELIVERY_PAGE, "Delivery methods", "box", 25),
            extras_nav(),
            entry(PROMO_PAGE, "Promo codes", "coins", 27),
            entry(SETS_PAGE, "Product sets", "box", 28),
            entry(PRICE_LISTS_PAGE, "Price lists", "coins", 29),
            entry(PROVIDERS_PAGE, "Payment providers", "server", 30),
        ],
        pages: vec![
            page(
                PRODUCTS_PAGE,
                "Products & offers",
                "The store catalog: a product, its fiat offer and its stock level.",
                vec![TILES.to_string()],
                &[PRODUCTS, FAMILIES],
                &[FILTER_SOURCE, FILTER_OFFER],
            ),
            page(
                ORDERS_PAGE,
                "Orders",
                "Orders, the attention queue and refunds by payment ref.",
                Vec::new(),
                &[ORDERS, PARTIALS, MISMATCHES, REFUNDS],
                &[FILTER_CUSTOMER],
            ),
            payouts_page(),
            page(
                DELIVERY_PAGE,
                "Delivery methods",
                "What an order can be delivered by, its price and from what amount it is free.",
                Vec::new(),
                &[DELIVERY],
                &[],
            ),
            extras_page(),
            page(
                PROMO_PAGE,
                "Promo codes",
                "Codes that take a percentage off the products of a cart, their dates and limits.",
                Vec::new(),
                &[PROMO],
                &[],
            ),
            page(
                SETS_PAGE,
                "Product sets",
                "Products that cost less together, and what a promo code does beside a set.",
                Vec::new(),
                &[SETS, SET_SETTING],
                &[],
            ),
            page(
                PRICE_LISTS_PAGE,
                "Price lists",
                "The price lists the ERP feeds and the company each one is given to.",
                Vec::new(),
                &[ASSIGNED, LISTS],
                &[],
            ),
            page(
                PROVIDERS_PAGE,
                "Payment providers",
                "Registered payment providers and their write-only secrets.",
                Vec::new(),
                &[FAKE_PROVIDER, FAKE_SECRET, STRIPE_PROVIDER, METHOD_CHOICES],
                &[],
            ),
        ],
        entity_kinds: vec![payout_kind()],
        contributions: vec![
            contribution(TILES, Point::Page(PRODUCTS_PAGE.to_string()), 0, "Products"),
            contribution(
                PRODUCTS,
                Point::Page(PRODUCTS_PAGE.to_string()),
                10,
                "Products and offers",
            ),
            contribution(
                FAMILIES,
                Point::Page(PRODUCTS_PAGE.to_string()),
                20,
                "Families and shop texts",
            ),
            contribution(ORDERS, Point::Page(ORDERS_PAGE.to_string()), 10, "Orders"),
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(PARTIALS, Point::Page(ORDERS_PAGE.to_string()), 15, "Partial refunds")
            },
            contribution(
                MISMATCHES,
                Point::Page(ORDERS_PAGE.to_string()),
                20,
                "Payment mismatches",
            ),
            contribution(REFUNDS, Point::Page(ORDERS_PAGE.to_string()), 30, "Refund history"),
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(DELIVERY, Point::Page(DELIVERY_PAGE.to_string()), 10, "Delivery methods")
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(PROMO, Point::Page(PROMO_PAGE.to_string()), 10, "Promo codes")
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(SETS, Point::Page(SETS_PAGE.to_string()), 10, "Product sets")
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(
                    SET_SETTING,
                    Point::Page(SETS_PAGE.to_string()),
                    20,
                    "A promo code beside a set",
                )
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(
                    ASSIGNED,
                    Point::Page(PRICE_LISTS_PAGE.to_string()),
                    10,
                    "Companies with a price list",
                )
            },
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(LISTS, Point::Page(PRICE_LISTS_PAGE.to_string()), 20, "Price lists")
            },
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
            ContributionDecl {
                cache_ttl_s: None,
                ..contribution(
                    METHOD_CHOICES,
                    Point::Page(PROVIDERS_PAGE.to_string()),
                    40,
                    "Card or BLIK",
                )
            },
        ]
        .into_iter()
        .chain(payout_contributions())
        .chain([extras_contribution()])
        .collect(),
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
            edit_texts_action(),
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
        ]
        .into_iter()
        .chain(delivery_actions())
        .chain(extra_actions())
        .chain(promo_actions())
        .chain(set_actions())
        .chain(method_actions())
        .chain(price_list_actions())
        .chain(refund_actions())
        .chain([card_action()])
        .chain(payout_actions())
        .collect(),
        search: Vec::new(),
        writes: true,
    }
}

const PROVIDER_SQL: &str = "\
SELECT (SELECT count(*) FROM store.webhook_inbox WHERE provider = $1), \
       (SELECT to_char(max(received_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
          FROM store.webhook_inbox WHERE provider = $1), \
       (SELECT count(*) FROM store.payment_sessions WHERE provider = $1), \
       (SELECT to_char(updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM store.secrets WHERE name = $2)";

const SECRET_SET_SQL: &str = "SELECT EXISTS (SELECT 1 FROM store.secrets WHERE name = $1)";

impl StoreAdmin {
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

#[async_trait]
impl Provider for StoreAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            TILES => self.tiles().await,
            PRODUCTS => self.products(&req).await,
            FAMILIES => self.families(&req).await,
            ORDERS => self.orders(&req).await,
            PARTIALS => self.partial_refunds(&req).await,
            MISMATCHES => self.mismatches().await,
            REFUNDS => self.refunds().await,
            DELIVERY => self.delivery_methods().await,
            EXTRAS => self.extras().await,
            PROMO => self.promo_codes(&req).await,
            SETS => self.product_sets(&req).await,
            SET_SETTING => self.set_setting().await,
            FAKE_PROVIDER => self.fake_provider().await,
            FAKE_SECRET => self.fake_secret().await,
            STRIPE_PROVIDER => self.stripe_provider().await,
            METHOD_CHOICES => self.method_choices().await,
            ASSIGNED => self.assigned_lists(&req).await,
            LISTS => self.price_lists().await,
            NAV_PAYOUTS => self.payouts_open().await,
            PAYOUTS => self.payouts(&req).await,
            MISSING => self.missing_payouts(&req).await,
            PRETENDED => self.pretended_payout().await,
            PAYOUT_HEADER => self.payout_header(&req).await,
            PAYOUT_FACTS => self.payout_facts(&req).await,
            PAYOUT_LINES => self.payout_lines(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no contribution {other:?}"))),
        }
    }

    async fn search(&self, _req: SearchQuery) -> Result<Vec<SearchHit>, Error> {
        Ok(Vec::new())
    }

    async fn invoke(&self, req: InvokeCall) -> Result<InvokeOutcome, Error> {
        // Its caps are at most the general one, and it names the field that is over.
        if req.action == EDIT_TEXTS {
            return self.edit_texts(&req).await;
        }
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
            REFUND_AMOUNT | REFUND_ORDER_AMOUNT => self.refund_amount(&req).await,
            LOOK_UP_REFUND => self.look_up_refund(req.item.as_deref()).await,
            SETTLE_PROBLEMS => self.settle_problems(&req).await,
            RETURN_CARD => self.return_card(&req).await,
            NEW_DELIVERY => self.new_delivery(&req).await,
            EDIT_DELIVERY => self.edit_delivery(&req).await,
            NEW_EXTRA => self.new_extra(&req).await,
            EDIT_EXTRA => self.edit_extra(&req).await,
            NEW_PROMO => self.new_promo(&req).await,
            EDIT_PROMO => self.edit_promo(&req).await,
            NEW_SET => self.new_set(&req).await,
            EDIT_SET => self.edit_set(&req).await,
            CHANGE_SETTING => self.change_setting(&req).await,
            CHANGE_METHOD_CHOICE => self.change_method_choice(&req).await,
            GIVE_LIST => self.give_list(&req).await,
            CHANGE_LIST => self.change_list(&req).await,
            CHECK_PAYOUTS => self.check_payouts().await,
            PRETEND_PAYOUT => self.make_pretended_payout(&req).await,
            SET_SECRET => self.set_secret(&req).await,
            SET_STRIPE_SECRETS => self.set_stripe_secrets(&req).await,
            NEW_PRODUCT | EDIT_OFFER | SET_STOCK | RETIRE => Err(Error::forbidden("not implemented yet")),
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            GIVE_LIST => self.give_list_form().await.map(Then::Form),
            CHANGE_LIST => self.change_list_form(req.item.as_deref()).await.map(Then::Form),
            EDIT_TEXTS => self.texts_form(req.item.as_deref()).await.map(Then::Form),
            EDIT_DELIVERY => self.delivery_form(req.item.as_deref()).await.map(Then::Form),
            EDIT_EXTRA => self.edit_extra_form(req.item.as_deref()).await.map(Then::Form),
            EDIT_PROMO => self.promo_form(req.item.as_deref()).await.map(Then::Form),
            EDIT_SET => self.set_edit_form(req.item.as_deref()).await.map(Then::Form),
            CHANGE_SETTING => self.setting_change_form(req.item.as_deref()).await.map(Then::Form),
            CHANGE_METHOD_CHOICE => self.method_choice_form(req.item.as_deref()).await.map(Then::Form),
            by @ (REFUND_AMOUNT | REFUND_ORDER_AMOUNT) => {
                self.refund_amount_form(by, req.item.as_deref()).await.map(Then::Form)
            }
            SETTLE_PROBLEMS => self
                .settle_problems_form(order_item(req.item.as_deref())?)
                .await
                .map(Then::Form),
            RETURN_CARD => {
                let order_id = order_item(req.item.as_deref())?;
                self.return_card_form(order_id).await.map(Then::Form)
            }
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
pub(crate) mod tests;
