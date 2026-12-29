//! The provider of the admin, and its page Gift cards of the Shop section: whether cards are on, what is sold (`admin_selling`), the sales (`admin_sales`), the money of those taken back (`admin_sale`), the list of the cards and
//! the form that gives one away. The page of one card is in `admin_card`. No panel is cached, so the portal keeps nothing
//! of a deleted account.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use bus::Bus;
use controlplane::{
    decode_money, encode_field, ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ContributionDecl,
    Emphasis, EntityRef, Field, FieldKind, FieldValue, FormSpec, InvokeCall, InvokeOutcome, Layout, Link, Manifest,
    NavEntry, NavSection, Noun, PageDecl, PageInfo, PanelBody, PanelQuery, Point, PrepareCall, Primitive, PropertyList,
    Provider, QueueItem, QueueState, ReasonReq, Role, SearchHit, SearchQuery, SecretReveal, Then, Tone, WorkQueue,
    DEFAULT_PANEL_DEADLINE_MS,
};
use mailtext::money;
use opsapi::{Error, Status};
use sqlx::PgPool;
use url::Url;

use crate::adding::registered;
use crate::issuing::{issue, Issue, Issued, To, SHOP_BASE_URL_ENV};
use crate::reading::{can_be_a_card, decode_cursor, unavailable};
use crate::selling::CURRENCY;
use crate::ContactsSlot;

#[path = "admin_card.rs"]
mod card;
#[path = "admin_sale.rs"]
mod sale;
#[path = "admin_sales.rs"]
mod sales;
#[path = "admin_selling.rs"]
mod selling;

pub(crate) const MODULE: &str = "giftcards";
const PAGE: &str = "gift-cards";
const TITLE: &str = "Gift cards";
pub(crate) const SETTINGS: &str = "cards.settings";
pub(crate) const CARDS: &str = "cards.list";
pub(crate) const CHANGE: &str = "change-gift-card-settings";
pub(crate) const ISSUE: &str = "issue-gift-card";

pub(crate) const FIELD_ENABLED: &str = "enabled";
pub(crate) const FIELD_TO: &str = "to";
pub(crate) const FIELD_USER: &str = "user_id";
pub(crate) const FIELD_EMAIL: &str = "email";
pub(crate) const FIELD_LANGUAGE: &str = "language";
pub(crate) const FIELD_VALUE: &str = "value";
const FIELD_REQUEST_ID: &str = "request_id";
/// The portal's name of the reason's input.
pub(crate) const FIELD_REASON: &str = "_reason";

pub(crate) const TO_ACCOUNT: &str = "an account";
pub(crate) const TO_MAIL: &str = "an email address";
pub(crate) const TO_CODE: &str = "nobody yet, show me the code";
const POLISH: &str = "Polish";
const ENGLISH: &str = "English";

const PAGE_SIZE: usize = 50;
/// What one form can give or correct, 10 000.00, so that a slip of the hand stays small.
pub(crate) const MAX_AMOUNT: i64 = 1_000_000;
const MAX_REASON_CHARS: usize = 500;

const USER_KIND: &str = "user";
const ALL: &str = "all";
const TABS: [(&str, &str); 5] = [
    ("active", "Active"),
    ("waiting", "Not added yet"),
    ("blocked", "Blocked"),
    ("closed", "Closed"),
    (ALL, "All"),
];

const REASON_LABEL: &str =
    "Why, for the other operators. No personal data belongs here: no name, address or phone number";
const WHAT_THE_SWITCH_DOES: &str = "Switch gift cards on only when every store process runs this version: an older one \
    stops at refunds to cards and asks the payment provider for the whole total. Switched off, customers see no cards, add \
    none and pay with none; what was paid with a card stays paid, and money still goes back to cards.";
const WHAT_ISSUING_DOES: &str =
    "An account has the card at once, without a code. To an email address the code goes by \
    mail, and only there. Otherwise the code is shown to you once, right after this form, and nobody can see it again.";

pub(crate) struct GiftcardsAdmin {
    pub(crate) pool: PgPool,
    pub(crate) contacts: ContactsSlot,
    pub(crate) bus: Arc<Bus>,
    /// The shop the mails link to; without it no card is mailed.
    pub(crate) shop: Option<Url>,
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

fn badge(value: &str, tone: Option<Tone>) -> Cell {
    Cell {
        tone,
        ..text(CellKind::Badge, value)
    }
}

fn sum(amount: i64, currency: &str) -> Cell {
    text(CellKind::Mono, money(amount.into(), currency, false))
}

fn column(key: &str, label: &str, kind: CellKind) -> Column {
    Column {
        key: key.to_owned(),
        label: label.to_owned(),
        kind,
        sortable: false,
        align: Align::Left,
        sorted: None,
        wrap: false,
    }
}

fn properties(items: Vec<(&str, Cell)>) -> PanelBody {
    PanelBody::new(Primitive::PropertyList(PropertyList {
        items: items
            .into_iter()
            .map(|(label, cell)| (label.to_owned(), cell))
            .collect(),
        columns: 2,
        item: None,
        code: None,
    }))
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

/// An action whose form is prepared when it is opened.
fn form_action(id: &str, point: ActionPoint, label: &str, icon: &str, form: FormSpec) -> ActionDecl {
    ActionDecl {
        id: id.to_owned(),
        point,
        label: label.to_owned(),
        icon: icon.to_owned(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then: Then::Form(form),
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: true,
        prepare: true,
    }
}

fn field(key: &str, label: &str, kind: FieldKind, help: &str) -> Field {
    Field {
        key: key.to_owned(),
        label: label.to_owned(),
        required: true,
        readonly: false,
        kind,
        help: (!help.is_empty()).then(|| help.to_owned()),
        default: None,
        mono: false,
        placeholder: None,
    }
}

fn request_id_field() -> Field {
    Field {
        required: false,
        readonly: true,
        ..field(FIELD_REQUEST_ID, "Request id", FieldKind::RequestId, "")
    }
}

/// A form without a reason or a revision.
fn form(fields: Vec<Field>, submit_label: &str, note: &str) -> FormSpec {
    FormSpec {
        fields,
        hidden: BTreeMap::new(),
        submit_label: submit_label.to_owned(),
        note: Some(note.to_owned()),
        revision: None,
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

fn with_reason(form: FormSpec, hint: &str) -> FormSpec {
    FormSpec {
        reason: ReasonReq::Required,
        reason_label: Some(REASON_LABEL.to_owned()),
        reason_hint: Some(hint.to_owned()),
        ..form
    }
}

/// What is wrong, by field.
type FieldsWrong = BTreeMap<String, String>;

fn wrong(field: &str, why: impl Into<String>) -> FieldsWrong {
    BTreeMap::from([(field.to_owned(), why.into())])
}

fn refused(field: &str, why: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::FieldErrors(wrong(field, why))
}

fn done(message: String, redirect: Option<Link>) -> InvokeOutcome {
    InvokeOutcome::Ok {
        message,
        reveal: None,
        redirect,
    }
}

fn entered<'a>(req: &'a InvokeCall, key: &str) -> &'a str {
    req.input.get(key).map_or("", |v| v.trim())
}

fn seen(req: &InvokeCall) -> Result<i64, Error> {
    let seen = req.expected_revision.and_then(|r| i64::try_from(r).ok());
    seen.ok_or_else(|| Error::invalid("giftcards: the form carries no revision"))
}

fn request_id(req: &InvokeCall) -> Result<&str, Error> {
    let id = req.request_id.as_deref().filter(|id| !id.is_empty());
    id.ok_or_else(|| Error::invalid("giftcards: the form carries no request id"))
}

fn reason(req: &InvokeCall) -> Result<&str, FieldsWrong> {
    let reason = req.reason.as_deref().unwrap_or("").trim();
    if reason.is_empty() || reason.contains('\0') || reason.chars().count() > MAX_REASON_CHARS {
        let why = format!("must be given, in at most {MAX_REASON_CHARS} characters");
        return Err(wrong(FIELD_REASON, why));
    }
    Ok(reason)
}

/// An amount above zero as typed, in units with at most two decimals, as minor units.
fn minor_units(raw: &str) -> Option<i64> {
    let (whole, cents) = raw.trim().split_once('.').unwrap_or((raw.trim(), ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || !digits(whole) || !digits(cents) || cents.len() > 2 {
        return None;
    }
    let cents: i64 = format!("{cents:0<2}").parse().ok()?;
    let minor = whole.parse::<i64>().ok()?.checked_mul(100)?.checked_add(cents)?;
    (minor > 0).then_some(minor)
}

/// The amount of the form in minor units of `currency`.
fn amount(req: &InvokeCall, currency: &str) -> Result<i64, FieldsWrong> {
    let typed = decode_money(req.input.get(FIELD_VALUE).map_or("", String::as_str)).ok();
    let typed = typed.filter(|(_, given)| given == currency);
    let amount = typed.and_then(|(amount, _)| minor_units(&amount));
    amount.filter(|a| *a <= MAX_AMOUNT).ok_or_else(|| {
        let most = money(MAX_AMOUNT.into(), currency, false);
        let why = format!("must be above zero, at most {most}, with at most two decimals, such as 50.00");
        wrong(FIELD_VALUE, why)
    })
}

fn card_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: card::KIND.to_owned(),
        id: id.to_owned(),
    }
}

/// A card as the operators see it. The code is not to be had, as only its digest is kept.
#[derive(sqlx::FromRow)]
struct CardRow {
    id: String,
    number: String,
    origin: String,
    currency: String,
    value: i64,
    balance: i64,
    held: i64,
    state: String,
    user_id: Option<String>,
    created: String,
    owned: Option<String>,
    blocked: Option<String>,
    closed: Option<String>,
    /// The last change by an operator and the last line of the ledger, 0 for none.
    last_change: i64,
    last_movement: i64,
}

macro_rules! select_cards {
    ($which:literal) => {
        concat!(
            "SELECT c.id, c.number, c.origin, c.currency, c.value, c.balance, giftcards.card_state(c) AS state, c.user_id, \
                    (SELECT COALESCE(sum(h.amount), 0)::bigint FROM giftcards.holds h \
                      WHERE h.card_id = c.id AND h.state = 'held') AS held, \
                    to_char(c.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created, \
                    to_char(c.owned_since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS owned, \
                    to_char(c.blocked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS blocked, \
                    to_char(c.closed_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS closed, \
                    (SELECT COALESCE(max(o.id), 0) FROM giftcards.operator_changes o WHERE o.card_id = c.id) AS last_change, \
                    (SELECT COALESCE(max(m.id), 0) FROM giftcards.movements m WHERE m.card_id = c.id) AS last_movement \
               FROM giftcards.cards c WHERE ",
            $which
        )
    };
}

const LIST_SQL: &str = select_cards!(
    "($1 = 'all' OR giftcards.card_state(c) = $1) \
     AND ($2::text IS NULL OR c.id = $2 OR c.number = $2 OR c.user_id = $2) \
     AND ($3::text IS NULL OR (c.created_at, c.id) < (SELECT b.created_at, b.id FROM giftcards.cards b WHERE b.id = $3)) \
   ORDER BY c.created_at DESC, c.id DESC LIMIT $4"
);
const ONE_SQL: &str = select_cards!("c.id = $1");

const COUNTS_SQL: &str = "SELECT giftcards.card_state(c), count(*) FROM giftcards.cards c GROUP BY 1";

const SETTINGS_SQL: &str = "\
SELECT giftcards.switched_on(), COALESCE(s.version, 0), s.updated_by, \
       to_char(s.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') \
  FROM (SELECT 1) one LEFT JOIN giftcards.settings s ON s.name = 'cards'";

const FIRST_SETTING_SQL: &str = "\
INSERT INTO giftcards.settings (name, value, updated_by) \
SELECT 'cards', jsonb_build_object('enabled', $1::boolean), $2 WHERE $3 = 0::bigint ON CONFLICT (name) DO NOTHING";

/// Keeps what else is set.
const NEXT_SETTING_SQL: &str = "\
UPDATE giftcards.settings \
   SET value = CASE WHEN jsonb_typeof(value) = 'object' THEN value ELSE '{}' END || jsonb_build_object('enabled', $1::boolean), \
       updated_by = $2, version = version + 1, updated_at = now() \
 WHERE name = 'cards' AND version = $3";

type SettingsRow = (bool, i64, Option<String>, Option<String>);

impl CardRow {
    fn state_cell(&self) -> Cell {
        match self.state.as_str() {
            "active" => badge("active", Some(Tone::Ok)),
            "waiting" => badge("not added yet", Some(Tone::Info)),
            "blocked" => badge("blocked", Some(Tone::Err)),
            other => badge(other, None),
        }
    }

    fn owner_cell(&self) -> Cell {
        match &self.user_id {
            Some(user) => Cell {
                link: Some(Link::Entity(EntityRef {
                    kind: USER_KIND.to_owned(),
                    id: user.clone(),
                })),
                ..text(CellKind::User, user)
            },
            None => text(CellKind::Muted, "nobody"),
        }
    }

    /// What is on the card, with what orders hold beside it.
    fn balance_cell(&self) -> Cell {
        let held = (self.held > 0).then(|| {
            let held = money(self.held.into(), &self.currency, false);
            text(CellKind::Dim, format!("and {held} held by orders"))
        });
        Cell {
            more: held.into_iter().collect(),
            ..sum(self.balance, &self.currency)
        }
    }

    fn origin_words(&self) -> &str {
        match self.origin.as_str() {
            "issued" => "issued by an operator",
            "sold" => "sold",
            "points" => "for loyalty points",
            other => other,
        }
    }
}

fn queue_item(c: CardRow) -> QueueItem {
    QueueItem {
        entity: Some(card_ref(&c.id)),
        state: c.state.clone(),
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions: Vec::new(),
        cells: vec![
            Cell {
                link: Some(Link::Entity(card_ref(&c.id))),
                ..text(CellKind::Mono, c.number.clone())
            },
            c.state_cell(),
            c.balance_cell(),
            sum(c.value, &c.currency),
            c.owner_cell(),
            text(CellKind::Text, c.origin_words()),
            text(CellKind::Time, c.created),
        ],
        id: c.id,
    }
}

fn settings_form(on: bool, version: i64) -> FormSpec {
    let kind = FieldKind::Bool;
    let enabled = Field {
        required: false,
        default: Some(encode_field(&kind, &FieldValue::Bool(on))),
        ..field(FIELD_ENABLED, "Gift cards are on", kind, "")
    };
    FormSpec {
        revision: Some(version.max(0) as u64),
        ..form(vec![enabled], "Save settings", WHAT_THE_SWITCH_DOES)
    }
}

fn issue_form() -> FormSpec {
    let choice = |key: &str, label: &str, options: &[&str], help: &str| Field {
        default: Some(options[0].to_owned()),
        ..field(
            key,
            label,
            FieldKind::Enum(options.iter().map(|o| (*o).to_owned()).collect()),
            help,
        )
    };
    let optional = |key: &str, label: &str, help: &str| Field {
        required: false,
        ..field(key, label, FieldKind::String, help)
    };
    let fields = vec![
        choice(FIELD_TO, "Who gets it", &[TO_ACCOUNT, TO_MAIL, TO_CODE], ""),
        optional(
            FIELD_USER,
            "User id",
            "Only for an account. It must be one that can sign in, not a guest.",
        ),
        optional(
            FIELD_EMAIL,
            "Email",
            "Only for an email address. It is not kept with the card.",
        ),
        choice(FIELD_LANGUAGE, "Language of the mail", &[POLISH, ENGLISH], ""),
        field(
            FIELD_VALUE,
            "Value",
            FieldKind::Money(vec![CURRENCY.to_owned()]),
            "What is on the card at the start.",
        ),
        request_id_field(),
    ];
    let form = FormSpec {
        title: Some("Issue a gift card".to_owned()),
        ..form(fields, "Issue the card", WHAT_ISSUING_DOES)
    };
    with_reason(form, "For a parcel that came late")
}

impl GiftcardsAdmin {
    async fn stored(&self) -> Result<SettingsRow, Error> {
        sqlx::query_as(SETTINGS_SQL)
            .fetch_one(&self.pool)
            .await
            .map_err(unavailable)
    }

    async fn settings(&self) -> Result<PanelBody, Error> {
        let (on, _, by, at) = self.stored().await?;
        let changed = match (at, by) {
            (Some(at), Some(by)) => Cell {
                more: vec![text(CellKind::Text, by)],
                ..text(CellKind::Time, at)
            },
            _ => text(CellKind::Dim, "never"),
        };
        let state = if on {
            badge("on", Some(Tone::Ok))
        } else {
            badge("off", None)
        };
        let mut body = properties(vec![(TITLE, state), ("Changed (UTC)", changed)]);
        body.banner = self.shop.is_none().then(|| Banner {
            tone: Tone::Warn,
            text: format!("{SHOP_BASE_URL_ENV} is not set, so no gift card can be sent by mail."),
        });
        body.foot = Some(WHAT_THE_SWITCH_DOES.to_owned());
        Ok(body)
    }

    async fn save(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen(req)?;
        let on = match entered(req, FIELD_ENABLED) {
            "true" => true,
            "" | "false" => false,
            _ => return Ok(refused(FIELD_ENABLED, "must be true or false")),
        };
        let statement = if seen == 0 { FIRST_SETTING_SQL } else { NEXT_SETTING_SQL };
        let written = sqlx::query(statement)
            .bind(on)
            .bind(&req.operator)
            .bind(seen)
            .execute(&self.pool)
            .await
            .map_err(unavailable)?;
        if written.rows_affected() == 0 {
            let (_, version, ..) = self.stored().await?;
            return Ok(InvokeOutcome::Conflict {
                current_revision: version.max(0) as u64,
            });
        }
        let state = if on { "on" } else { "off" };
        Ok(done(format!("Settings saved, gift cards are {state}"), None))
    }

    /// A search without a chosen tab looks among all of them.
    async fn cards(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|q| !q.is_empty());
        // A tab in the address of the page reaches both of its queues.
        let asked = req.queue_state.as_deref().filter(|tab| !sales::has_tab(tab));
        let tab = match (asked, search) {
            (Some(tab), _) => tab,
            (None, Some(_)) => ALL,
            (None, None) => TABS[0].0,
        };
        if !TABS.iter().any(|(key, _)| *key == tab) {
            return Err(Error::invalid(format!("giftcards: unknown tab {tab:?}")));
        }
        let after = req.cursor.as_deref();
        if [search, after].into_iter().flatten().any(|v| v.contains('\0')) {
            return Err(Error::invalid("giftcards: a search has no NUL"));
        }
        let counts = sqlx::query_as::<_, (String, i64)>(COUNTS_SQL).fetch_all(&self.pool);
        let cards = sqlx::query_as::<_, CardRow>(LIST_SQL)
            .bind(tab)
            .bind(search)
            .bind(after)
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.pool);
        let (counts, mut cards) = tokio::try_join!(counts, cards).map_err(unavailable)?;
        let count = |tab: &str| -> u64 {
            let of = counts.iter().filter(|(state, _)| tab == ALL || state == tab);
            of.map(|(_, n)| n.max(&0).unsigned_abs()).sum()
        };
        let more = cards.len() > PAGE_SIZE;
        cards.truncate(PAGE_SIZE);
        let next_cursor = cards.last().filter(|_| more).map(|c| c.id.clone());
        Ok(PanelBody::new(Primitive::WorkQueue(WorkQueue {
            states: TABS
                .iter()
                .map(|(key, label)| QueueState {
                    key: (*key).to_owned(),
                    label: (*label).to_owned(),
                    count: count(key),
                    tone: None,
                })
                .collect(),
            selected: tab.to_owned(),
            items: cards.into_iter().map(queue_item).collect(),
            item_label: "Card".to_owned(),
            item_noun: Noun::new("card", "cards"),
            columns: vec![
                column("number", "Number", CellKind::Mono),
                column("state", "State", CellKind::Badge),
                column("left", "On the card", CellKind::Mono),
                column("value", "Made with", CellKind::Mono),
                column("owner", "Belongs to", CellKind::User),
                column("origin", "Comes from", CellKind::Text),
                column("created", "Made (UTC)", CellKind::Time),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: search.is_none().then(|| count(tab)),
            },
            filters: Vec::new(),
            search_placeholder: Some("Number of a card, or id of a card or user".to_owned()),
            selectable: false,
        })))
    }

    async fn one(&self, id: &str) -> Result<CardRow, Error> {
        let found = match can_be_a_card(id) {
            false => None,
            true => sqlx::query_as(ONE_SQL)
                .bind(id)
                .fetch_optional(&self.pool)
                .await
                .map_err(unavailable)?,
        };
        found.ok_or_else(|| Error::not_found("giftcards: no such card"))
    }

    async fn issue(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let request_id = request_id(req)?;
        let (value, reason) = match (amount(req, CURRENCY), reason(req)) {
            (Ok(value), Ok(reason)) => (value, reason),
            (Err(wrong), _) | (_, Err(wrong)) => return Ok(InvokeOutcome::FieldErrors(wrong)),
        };
        // As ids are stored: a card of another spelling would be nobody's.
        let user = entered(req, FIELD_USER).to_ascii_lowercase();
        let address = emailaddress::normalize(entered(req, FIELD_EMAIL));
        let to = match entered(req, FIELD_TO) {
            TO_ACCOUNT => {
                if !can_be_a_card(&user) {
                    return Ok(refused(FIELD_USER, "must be the id of a user"));
                }
                let contacts = self.contacts.get();
                let contacts = contacts.ok_or_else(|| Error::internal("giftcards: accounts are not wired"))?;
                match registered(contacts.as_ref(), &user).await {
                    Err(e) if e.status == Status::Forbidden => {
                        return Ok(refused(
                            FIELD_USER,
                            "is a guest, has no email address or does not exist",
                        ));
                    }
                    answer => drop(answer?),
                }
                To::Account(&user)
            }
            TO_MAIL => {
                if !emailaddress::is_email(&address) {
                    return Ok(refused(FIELD_EMAIL, "must be one email address"));
                }
                let Some(shop) = &self.shop else {
                    let why = format!("no mail can be sent: {SHOP_BASE_URL_ENV} is not set");
                    return Ok(refused(FIELD_TO, why));
                };
                To::Mail {
                    address: &address,
                    polish: entered(req, FIELD_LANGUAGE) != ENGLISH,
                    shop,
                }
            }
            TO_CODE => To::ShownCode,
            _ => return Ok(refused(FIELD_TO, "choose who gets the card")),
        };
        let mailed = matches!(to, To::Mail { .. });
        let asked = Issue {
            to,
            request_id,
            currency: CURRENCY,
            value,
            reason,
            made_by: &req.operator,
        };
        let issued = issue(&self.pool, &self.bus, &asked).await.map_err(|e| {
            tracing::error!(error = %e, "giftcards: a card was not issued");
            Error::unavailable("the card was not issued, try again in a moment")
        })?;
        Ok(match issued {
            Issued::Made { card_id, number, code } => {
                let worth = money(value.into(), CURRENCY, false);
                let how = if mailed { ", its code goes out by mail" } else { "" };
                InvokeOutcome::Ok {
                    message: format!("Card {number} worth {worth} issued{how}"),
                    reveal: code.map(|code| {
                        Box::new(SecretReveal {
                            label: format!("Code of the card {number}"),
                            value: code.text(),
                            hint: Some("Shown only now. Whoever has it can add the card to their account.".to_owned()),
                            expires_at: None,
                            extra: None,
                        })
                    }),
                    redirect: Some(Link::Entity(card_ref(&card_id))),
                }
            }
            Issued::Repeated { number } => InvokeOutcome::NoOp {
                message: format!(
                    "This form issued the card {number} before, so nothing new was made. A code is told only once: if it \
                     did not arrive, block that card and issue another one."
                ),
            },
            Issued::KeyTaken => {
                return Err(Error::conflict(
                    "this form has issued another card already; open it again",
                ))
            }
            Issued::AccountDeleted => refused(FIELD_USER, "this account was deleted"),
            Issued::Off => refused(FIELD_TO, "gift cards are switched off, so the code in the mail would not work"),
            Issued::NobodySends => refused(FIELD_TO, "no mail can be sent: the mail module does not run"),
        })
    }
}

fn manifest() -> Manifest {
    let on_page = || Point::Page(PAGE.to_owned());
    let mut contributions = vec![
        contribution(SETTINGS, on_page(), 0, "Settings"),
        contribution(selling::SELLING, on_page(), 5, "Selling"),
        contribution(sale::RETURNS, on_page(), 7, "Money to give back"),
        contribution(sales::SALES, on_page(), 8, "Sales"),
        contribution(CARDS, on_page(), 10, "Cards"),
    ];
    contributions.extend(card::contributions());
    let tool = |panel: &str| ActionPoint::PanelTool(panel.to_owned());
    let mut actions = vec![
        form_action(
            CHANGE,
            tool(SETTINGS),
            "Change settings…",
            "edit",
            settings_form(false, 0),
        ),
        ActionDecl {
            emphasis: Emphasis::Primary,
            ..form_action(ISSUE, tool(CARDS), "Issue a card…", "plus", issue_form())
        },
    ];
    actions.push(selling::action());
    actions.extend(card::actions());
    actions.extend(sale::actions());
    Manifest {
        module: MODULE.to_owned(),
        sections: vec![NavSection {
            id: "shop".to_owned(),
            label: "Shop".to_owned(),
            order: 35,
        }],
        entries: vec![NavEntry {
            section: "shop".to_owned(),
            id: PAGE.to_owned(),
            label: TITLE.to_owned(),
            icon: "coins".to_owned(),
            order: 34,
            page: PAGE.to_owned(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_owned(),
            title: TITLE.to_owned(),
            subtitle: "Cards customers pay with: what is on them, whose they are, and giving one away.".to_owned(),
            head_actions: Vec::new(),
            tiles: Vec::new(),
            layout: Layout::Stack(
                [SETTINGS, selling::SELLING, sale::RETURNS, sales::SALES, CARDS]
                    .map(str::to_owned)
                    .into(),
            ),
            params: Vec::new(),
        }],
        entity_kinds: vec![card::kind()],
        contributions,
        actions,
        search: Vec::new(),
        writes: true,
    }
}

#[async_trait]
impl Provider for GiftcardsAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            SETTINGS => self.settings().await,
            selling::SELLING => self.selling().await,
            sale::RETURNS => self.returns().await,
            sales::SALES => self.sales(&req).await,
            CARDS => self.cards(&req).await,
            _ => self.card_panel(&req).await,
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
            CHANGE => self.save(&req).await,
            selling::CHANGE_SELLING => self.save_selling(&req).await,
            ISSUE => self.issue(&req).await,
            sale::TAKE_BACK => self.take_sale_back(&req).await,
            sale::REPEAT => self.repeat_refund(&req).await,
            _ => self.change_card(&req).await,
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            CHANGE => {
                let (on, version, ..) = self.stored().await?;
                Ok(Then::Form(settings_form(on, version)))
            }
            selling::CHANGE_SELLING => self.selling_form().await.map(Then::Form),
            ISSUE => Ok(Then::Form(issue_form())),
            _ => match self.sale_form(&req).await? {
                Some(form) => Ok(Then::Form(form)),
                None => self.card_form(&req).await.map(Then::Form),
            },
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
