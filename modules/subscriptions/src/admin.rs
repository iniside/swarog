//! What the module shows in the admin's Shop section. The Subscription offers page is here: the offers there are, and the
//! products on sale, searched by name, to give one to. The list of the subscriptions is in `admin_subscriptions` and the page
//! of one in `admin_subscription`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use controlplane::{
    decode_field, encode_field, ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ContributionDecl,
    DataTable, Emphasis, Field, FieldKind, FieldValue, FormSpec, InvokeCall, InvokeOutcome, Layout, Manifest, NavEntry,
    NavSection, Noun, PageDecl, PageInfo, PanelBody, PanelQuery, Point, PrepareCall, Primitive, Provider, ReasonReq,
    Role, Row, SearchHit, SearchQuery, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;
use storeapi::{CardVariant, FamilyCard, ProductCheck, MAX_CART_LINES};
use subscriptionsapi::{MAX_DISCOUNT_PERCENT, RHYTHM_MONTHS};

use crate::offers::{offers_of, page_of_offers, save_offer, StoredOffer, Terms};
use crate::service::{answer, internal, Service, ASK_TIMEOUT};

#[path = "admin_subscription.rs"]
mod subscription;
#[path = "admin_subscriptions.rs"]
mod subscriptions;

pub(crate) const MODULE: &str = "subscriptions";
const PAGE: &str = "subscription-offers";
const TITLE: &str = "Subscription offers";
pub(crate) const OFFERS: &str = "offers.table";
pub(crate) const PRODUCTS: &str = "offers.products";
/// The same form from the two tables: an action has one place.
pub(crate) const SET_OFFER: &str = "set-subscription-offer";
pub(crate) const EDIT_OFFER: &str = "edit-subscription-offer";

pub(crate) const FIELD_ACTIVE: &str = "active";
pub(crate) const FIELD_DISCOUNT: &str = "discount_percent";
pub(crate) const FIELD_RHYTHMS: &str = "rhythms";

const PAGE_SIZE: usize = 50;
const _: () = assert!(PAGE_SIZE <= MAX_CART_LINES);
const FAMILIES_PER_PAGE: i64 = 20;
/// Below the panel's deadline: a silent module costs what it would have told, not the list.
const TELL_TIMEOUT: Duration = Duration::from_millis(500);
/// Without `store` there is no product to pick.
const LISTING_TIMEOUT: Duration = Duration::from_millis(1_500);

const NO_SHOP_ADDRESS: &str =
    "SUBSCRIPTIONS_SHOP_BASE_URL is not set, so no mail about a subscription can go out and customers see none of the offers \
     and can start none.";
const NOT_ARMED: &str =
    "No payment provider is armed, so customers see none of the offers. Set one up on the page Charging providers.";
const ARMED_UNKNOWN: &str =
    "The payments module did not answer, so it is not known whether customers see the offers now.";

pub(crate) struct SubscriptionsAdmin {
    svc: Arc<Service>,
}

fn rhythm_label(months: i64) -> String {
    match months {
        1 => "every month".to_owned(),
        n => format!("every {n} months"),
    }
}

fn rhythms_text(rhythms: &[i64]) -> String {
    let labels: Vec<String> = rhythms.iter().map(|m| rhythm_label(*m)).collect();
    labels.join(", ")
}

fn rhythms_kind() -> FieldKind {
    FieldKind::Multi(RHYTHM_MONTHS.map(rhythm_label).to_vec())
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

fn badge(value: &str, tone: Option<Tone>, why: Option<&str>) -> Cell {
    Cell {
        tone,
        more: why.map(|why| text(CellKind::Dim, why)).into_iter().collect(),
        ..text(CellKind::Badge, value)
    }
}

fn column(key: &str, label: &str, kind: CellKind) -> Column {
    Column {
        key: key.to_owned(),
        label: label.to_owned(),
        kind,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: kind == CellKind::Text,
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

fn row(product_id: String, action: &str, cells: Vec<Cell>) -> Row {
    Row {
        entity: None,
        cells,
        highlight: false,
        item: Some(product_id),
        actions: vec![action.to_owned()],
    }
}

/// How an offer stands. `products` is `None` when `store` did not answer.
fn state(offer: &StoredOffer, products: Option<&HashMap<String, ProductCheck>>) -> Cell {
    if !offer.active {
        return badge("off", None, None);
    }
    match products.map(|p| p.get(&offer.product_id)) {
        None => badge("on", None, Some("the store did not say whether the product is on sale")),
        Some(None) => badge(
            "on, not shown",
            Some(Tone::Warn),
            Some("the store does not know the product"),
        ),
        Some(Some(p)) if !p.on_sale => badge("on, not shown", Some(Tone::Warn), Some("the product is off sale")),
        Some(Some(_)) => badge("on", Some(Tone::Ok), None),
    }
}

fn offer_row(offer: StoredOffer, products: Option<&HashMap<String, ProductCheck>>) -> Row {
    let id = text(CellKind::Mono, offer.product_id.clone());
    let product = match products.and_then(|p| p.get(&offer.product_id)) {
        Some(known) => Cell {
            more: vec![id],
            ..text(CellKind::Text, known.title.clone())
        },
        None => id,
    };
    let cells = vec![
        product,
        state(&offer, products),
        text(CellKind::Text, format!("{}%", offer.discount_percent)),
        text(CellKind::Text, rhythms_text(&offer.rhythms)),
        Cell {
            more: vec![text(CellKind::Text, offer.updated_by)],
            ..text(CellKind::Time, offer.updated_at)
        },
    ];
    row(offer.product_id, EDIT_OFFER, cells)
}

fn product_row(card: &FamilyCard, variant: CardVariant, offer: Option<&StoredOffer>) -> Row {
    let axes: Vec<String> = variant.axes.iter().map(|a| a.value.clone()).collect();
    let mut under = vec![card.name.clone()];
    under.extend((!axes.is_empty()).then(|| axes.join(", ")));
    let name = variant.title.unwrap_or_else(|| card.name.clone());
    let cells = vec![
        Cell {
            more: vec![text(CellKind::Dim, under.join(" · "))],
            ..text(CellKind::Text, name)
        },
        text(CellKind::Mono, variant.code.unwrap_or_default()),
        match offer {
            None => badge("none", None, None),
            Some(o) => {
                let terms = format!("{}%, {}", o.discount_percent, rhythms_text(&o.rhythms));
                let (word, tone) = if o.active {
                    ("on", Some(Tone::Ok))
                } else {
                    ("off", None)
                };
                badge(word, tone, Some(&terms))
            }
        },
    ];
    row(variant.product_id, SET_OFFER, cells)
}

/// The form of one product's offer; without a stored one it proposes to switch it on.
fn offer_form(product: Option<String>, offer: Option<&StoredOffer>) -> FormSpec {
    let field = |key: &str, label: &str, kind: FieldKind, value: Option<FieldValue>, help: String| Field {
        key: key.to_owned(),
        label: label.to_owned(),
        required: kind != FieldKind::Bool,
        help: Some(help),
        default: value.map(|v| encode_field(&kind, &v)),
        kind,
        readonly: false,
        mono: false,
        placeholder: None,
    };
    let rhythms = offer.map_or(&RHYTHM_MONTHS[..], |o| &o.rhythms);
    FormSpec {
        fields: vec![
            field(
                FIELD_ACTIVE,
                "Offered",
                FieldKind::Bool,
                Some(FieldValue::Bool(offer.is_none_or(|o| o.active))),
                "Customers see it only while the product is on sale and a payment provider is armed.".to_owned(),
            ),
            field(
                FIELD_DISCOUNT,
                "Discount in percent",
                FieldKind::Int,
                offer.map(|o| FieldValue::Int(o.discount_percent)),
                format!("Taken off the unit price of each delivery, 0 to {MAX_DISCOUNT_PERCENT}."),
            ),
            field(
                FIELD_RHYTHMS,
                "Rhythms to choose from",
                rhythms_kind(),
                Some(FieldValue::Multi(rhythms.iter().map(|m| rhythm_label(*m)).collect())),
                "How often it can be delivered, at least one.".to_owned(),
            ),
        ],
        hidden: BTreeMap::new(),
        submit_label: "Save offer".to_owned(),
        note: Some("An offer is never deleted: switch it off.".to_owned()),
        revision: Some(offer.map_or(0, |o| o.version.max(0) as u64)),
        title: product.map(|name| format!("Subscription offer: {name}")),
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// The submitted terms, or what is wrong with each field.
fn terms_of(input: &BTreeMap<String, String>) -> Result<Terms, BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let entered = |key: &str| input.get(key).map_or("", |v| v.trim());
    let active = match entered(FIELD_ACTIVE) {
        "true" => true,
        "" | "false" => false,
        _ => {
            errors.insert(FIELD_ACTIVE.to_owned(), "must be true or false".to_owned());
            false
        }
    };
    let discount = entered(FIELD_DISCOUNT).parse::<i64>().ok();
    let discount = discount.filter(|d| (0..=MAX_DISCOUNT_PERCENT).contains(d));
    if discount.is_none() {
        let why = format!("must be a whole number from 0 to {MAX_DISCOUNT_PERCENT}");
        errors.insert(FIELD_DISCOUNT.to_owned(), why);
    }
    let picked = match entered(FIELD_RHYTHMS) {
        "" => Vec::new(),
        raw => match decode_field(&rhythms_kind(), raw) {
            Ok(FieldValue::Multi(picked)) => picked,
            _ => Vec::new(),
        },
    };
    let rhythms: Vec<i64> = RHYTHM_MONTHS
        .into_iter()
        .filter(|m| picked.contains(&rhythm_label(*m)))
        .collect();
    if rhythms.is_empty() {
        errors.insert(
            FIELD_RHYTHMS.to_owned(),
            "choose at least one of the rhythms".to_owned(),
        );
    }
    match discount {
        Some(discount_percent) if errors.is_empty() => Ok(Terms {
            active,
            discount_percent,
            rhythms,
        }),
        _ => Err(errors),
    }
}

fn product_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|id| !id.is_empty())
        .ok_or_else(|| Error::invalid("subscriptions: this action needs a product"))
}

fn refused(field: &str, why: &str) -> Result<InvokeOutcome, Error> {
    let errors = BTreeMap::from([(field.to_owned(), why.to_owned())]);
    Ok(InvokeOutcome::FieldErrors(errors))
}

impl SubscriptionsAdmin {
    pub(crate) fn new(svc: Arc<Service>) -> SubscriptionsAdmin {
        SubscriptionsAdmin { svc }
    }

    /// Why customers see none of the offers now, or that it is not known.
    async fn hidden_because(&self) -> Option<&'static str> {
        if self.svc.shop.is_none() {
            return Some(NO_SHOP_ADDRESS);
        }
        match self.svc.armed(TELL_TIMEOUT).await {
            Ok(true) => None,
            Ok(false) => Some(NOT_ARMED),
            Err(_) => Some(ARMED_UNKNOWN),
        }
    }

    async fn offers(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let after = req.cursor.as_deref();
        let page = page_of_offers(&self.svc.pool, after, PAGE_SIZE + 1);
        let mut offers = page.await.map_err(internal)?;
        let next_cursor = if offers.len() > PAGE_SIZE {
            offers.truncate(PAGE_SIZE);
            offers.last().map(|o| o.product_id.clone())
        } else {
            None
        };
        if offers.is_empty() && after.is_none() {
            let detail = "Pick a product below to offer it.";
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No product is offered yet".to_owned(),
                detail: match self.hidden_because().await {
                    Some(why) => format!("{detail} {why}"),
                    None => detail.to_owned(),
                },
            }));
        }
        let ids: Vec<String> = offers.iter().map(|o| o.product_id.clone()).collect();
        let (hidden, products) = tokio::join!(self.hidden_because(), self.svc.products(&ids, TELL_TIMEOUT));
        let products = products.ok();
        let rows = offers.into_iter().map(|o| offer_row(o, products.as_ref())).collect();
        let mut body = PanelBody::new(Primitive::DataTable(table(
            vec![
                column("product", "Product", CellKind::Text),
                column("state", "State", CellKind::Badge),
                column("discount", "Discount", CellKind::Text),
                column("rhythms", "Rhythms", CellKind::Text),
                column("changed", "Changed (UTC)", CellKind::Time),
            ],
            rows,
            PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: None,
            },
            Noun::new("offer", "offers"),
        )));
        body.banner = hidden.map(|why| Banner {
            tone: Tone::Warn,
            text: why.to_owned(),
        });
        Ok(body)
    }

    async fn products(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let query = req.search.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let cursor = req.cursor.clone().unwrap_or_default();
        let asked = async {
            let store = self.svc.storefront()?;
            store
                .list_families(cursor, FAMILIES_PER_PAGE, None, None, query.map(str::to_owned), None)
                .await
        };
        let page = answer("store", LISTING_TIMEOUT, asked).await?;
        let variants = page.items.iter().flat_map(|card| &card.variants);
        let ids: Vec<String> = variants.map(|v| v.product_id.clone()).collect();
        let offers = offers_of(&self.svc.pool, &ids).await.map_err(internal)?;
        let mut rows = Vec::with_capacity(ids.len());
        for mut card in page.items {
            for variant in std::mem::take(&mut card.variants) {
                if !variant.filtered_out {
                    let offer = offers.get(&variant.product_id);
                    rows.push(product_row(&card, variant, offer));
                }
            }
        }
        let table = DataTable {
            search_placeholder: Some("Name of the product".to_owned()),
            ..table(
                vec![
                    column("product", "Product", CellKind::Text),
                    column("code", "Reference", CellKind::Mono),
                    column("offer", "Subscription", CellKind::Badge),
                ],
                rows,
                PageInfo {
                    next_cursor: Some(page.next_cursor).filter(|c| !c.is_empty()),
                    size: FAMILIES_PER_PAGE as u32,
                    total: None,
                },
                Noun::new("product", "products"),
            )
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.note = Some("Only products on sale can be offered.".to_owned());
        Ok(body)
    }

    async fn stored(&self, product_id: &str) -> Result<Option<StoredOffer>, Error> {
        let offers = offers_of(&self.svc.pool, &[product_id.to_owned()]).await;
        Ok(offers.map_err(internal)?.remove(product_id))
    }

    async fn form(&self, product_id: &str) -> Result<FormSpec, Error> {
        let ids = [product_id.to_owned()];
        let (offer, products) = tokio::join!(self.stored(product_id), self.svc.products(&ids, TELL_TIMEOUT));
        // Without its name the form still switches an offer off.
        let name = products.ok().and_then(|mut p| p.remove(product_id)).map(|p| p.title);
        Ok(offer_form(name, offer?.as_ref()))
    }

    async fn save(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let product_id = product_item(req.item.as_deref())?;
        let seen = req.expected_revision.and_then(|r| i64::try_from(r).ok());
        let seen = seen.ok_or_else(|| Error::invalid("subscriptions: the form carries no revision"))?;
        let seen = (seen != 0).then_some(seen);
        let terms = match terms_of(&req.input) {
            Ok(terms) => terms,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        // An offer is switched off without asking, so that a store that does not answer cannot keep it on.
        if terms.active || seen.is_none() {
            let ids = [product_id.to_owned()];
            let known = self.svc.products(&ids, ASK_TIMEOUT).await?;
            let Some(product) = known.get(product_id) else {
                return refused(FIELD_ACTIVE, "The store does not know this product");
            };
            if terms.active && !product.on_sale {
                return refused(FIELD_ACTIVE, "The product is off sale: save the offer switched off");
            }
            self.svc.is_physical(product_id).await?;
        }
        let pool = &self.svc.pool;
        if save_offer(pool, product_id, &terms, seen, &req.operator)
            .await
            .map_err(internal)?
        {
            let state = if terms.active { "on" } else { "off" };
            return Ok(InvokeOutcome::Ok {
                message: format!(
                    "Offer saved, {state}: {}% off, {}",
                    terms.discount_percent,
                    rhythms_text(&terms.rhythms)
                ),
                reveal: None,
                redirect: None,
            });
        }
        let now = self.stored(product_id).await?;
        Ok(InvokeOutcome::Conflict {
            current_revision: now.map_or(0, |o| o.version.max(0) as u64),
        })
    }
}

fn contribution(id: &str, point: Point, order: i32, title: &str) -> ContributionDecl {
    ContributionDecl {
        id: id.to_owned(),
        point,
        order,
        title: title.to_owned(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    }
}

/// A form of an operator on a row of `table`, prepared for the row.
fn row_action(id: &str, table: &str, label: &str) -> ActionDecl {
    ActionDecl {
        id: id.to_owned(),
        point: ActionPoint::TableRow(table.to_owned()),
        label: label.to_owned(),
        icon: "edit".to_owned(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then: Then::Form(offer_form(None, None)),
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    }
}

fn manifest() -> Manifest {
    let on_page = || Point::Page(PAGE.to_owned());
    let mut contributions = vec![
        contribution(OFFERS, on_page(), 0, "Offers"),
        contribution(PRODUCTS, on_page(), 10, "Products on sale"),
    ];
    contributions.extend(subscriptions::list_contributions());
    contributions.extend(subscription::page_contributions());
    let mut actions = vec![
        row_action(EDIT_OFFER, OFFERS, "Edit offer…"),
        row_action(SET_OFFER, PRODUCTS, "Set offer…"),
    ];
    actions.extend(subscription::move_actions());
    Manifest {
        module: MODULE.to_owned(),
        sections: vec![NavSection {
            id: "shop".to_owned(),
            label: "Shop".to_owned(),
            order: 35,
        }],
        entries: vec![
            subscriptions::subscriptions_nav(),
            NavEntry {
                section: "shop".to_owned(),
                id: PAGE.to_owned(),
                label: TITLE.to_owned(),
                icon: "coins".to_owned(),
                order: 32,
                page: PAGE.to_owned(),
                counter: None,
            },
        ],
        pages: vec![
            subscriptions::subscriptions_page(),
            PageDecl {
                id: PAGE.to_owned(),
                title: TITLE.to_owned(),
                subtitle:
                    "Which products a customer can have delivered again and again, how often and how much cheaper."
                        .to_owned(),
                head_actions: Vec::new(),
                tiles: Vec::new(),
                layout: Layout::Stack(vec![OFFERS.to_owned(), PRODUCTS.to_owned()]),
                params: Vec::new(),
            },
        ],
        entity_kinds: vec![subscription::subscription_kind()],
        contributions,
        actions,
        search: Vec::new(),
        writes: true,
    }
}

#[async_trait]
impl Provider for SubscriptionsAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            OFFERS => self.offers(&req).await,
            PRODUCTS => self.products(&req).await,
            subscriptions::NAV_ATTENTION => self.attention_count().await,
            subscriptions::SUBSCRIPTIONS => self.subscriptions(&req).await,
            subscriptions::OF_USER => self.of_user(&req).await,
            subscription::HEADER => self.header(&req).await,
            subscription::STATE => self.state_and_moves(&req).await,
            subscription::FACTS => self.facts(&req).await,
            subscription::PERIODS => self.periods(&req).await,
            subscription::ORDERS => self.orders(&req).await,
            subscription::MAILS => self.mails(&req).await,
            subscription::SCHEDULE => self.schedule(&req).await,
            subscription::CHANGES => self.changes(&req).await,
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
            SET_OFFER | EDIT_OFFER => self.save(&req).await,
            _ => self.make_move(&req).await,
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            SET_OFFER | EDIT_OFFER => {
                let product_id = product_item(req.item.as_deref())?;
                Ok(Then::Form(self.form(product_id).await?))
            }
            _ => self.prepare_move(&req).await,
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
