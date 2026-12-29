//! The page of one subscription: its state with the moves an operator can make, what is delivered, its deliveries, orders and
//! mails, its schedule in `payments`, and why operators changed it. No panel is cached, so the portal keeps nothing of a
//! deleted account.

use controlplane::{EntityHeader, EntityKindDecl, EntityRef, Link, PropertyList, PAGE_PARAM_SEARCH};
use mailtext::money;
use paymentsapi::{HeldMethod, HeldMethodState, Schedule, ScheduleState};
use subscriptionsapi::SubscriptionState;

use super::subscriptions::{moment, reason_words, state_word, Shown};
use super::*;
use crate::keeping::{OperatorChange, OperatorOutcome};
use crate::service::wired;
use crate::starting::CALLER;

/// Not `subscription`: that kind is of the event plane.
pub(crate) const KIND: &str = "shop_subscription";
const TAB: &str = "overview";
pub(crate) const HEADER: &str = "subscription.header";
pub(crate) const STATE: &str = "subscription.state";
pub(crate) const FACTS: &str = "subscription.facts";
pub(crate) const PERIODS: &str = "subscription.periods";
pub(crate) const ORDERS: &str = "subscription.orders";
pub(crate) const MAILS: &str = "subscription.mails";
pub(crate) const SCHEDULE: &str = "subscription.schedule";
pub(crate) const CHANGES: &str = "subscription.changes";

pub(crate) const PAUSE: &str = "pause-subscription";
pub(crate) const RESUME: &str = "resume-subscription";
pub(crate) const END: &str = "end-subscription";

/// The portal's name of the reason's input.
const FIELD_REASON: &str = "_reason";
const MAX_REASON_CHARS: usize = 500;

/// Rows of one table, the latest first; older ones are left out.
const LATEST: i64 = 50;

const DELETED: &str = "subscriptions: the account was deleted, so its subscription cannot be changed";
const REASON_LABEL: &str =
    "Why, for the other operators. No personal data belongs here: no name, address or phone number";
const REASON_HINT: &str = "Asked by phone";

const PERIODS_SQL: &str = "\
SELECT number, day::text AS day, state, state_reason, quantity, delivery_method, told_total, currency, attempt, last_error, \
       charge_from IS NOT NULL AS told, obstacle, \
       to_char(obstacle_since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS obstacle_since, \
       CASE WHEN closed_at IS NULL AND isfinite(next_at) \
            THEN to_char(next_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') END AS next_at \
  FROM subscriptions.periods WHERE subscription_id = $1 ORDER BY number DESC LIMIT $2";

#[derive(sqlx::FromRow)]
struct PeriodRow {
    number: i64,
    day: String,
    state: String,
    state_reason: Option<String>,
    quantity: i64,
    delivery_method: String,
    told_total: Option<i64>,
    currency: Option<String>,
    attempt: i64,
    last_error: Option<String>,
    told: bool,
    obstacle: Option<String>,
    obstacle_since: Option<String>,
    next_at: Option<String>,
}

const ORDERS_SQL: &str = "\
SELECT number, attempt, order_id, total, currency, outcome, give_up, \
       to_char(charging_since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS charging_since, \
       to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created, \
       to_char(ended_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS ended \
  FROM subscriptions.orders WHERE subscription_id = $1 ORDER BY number DESC, attempt DESC LIMIT $2";

#[derive(sqlx::FromRow)]
struct OrderRow {
    number: i64,
    attempt: i64,
    order_id: String,
    total: i64,
    currency: String,
    outcome: Option<String>,
    give_up: Option<String>,
    charging_since: Option<String>,
    created: String,
    ended: Option<String>,
}

const MAILS_SQL: &str = "\
SELECT kind, NULLIF(period, 0) AS period, tries, last_error, to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS written, \
       to_char(sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS sent, \
       to_char(dropped_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS dropped, \
       to_char(next_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS next \
  FROM subscriptions.mails WHERE subscription_id = $1 ORDER BY mails.created_at DESC, id LIMIT $2";

#[derive(sqlx::FromRow)]
struct MailRow {
    kind: String,
    period: Option<i64>,
    tries: i32,
    last_error: Option<String>,
    written: String,
    sent: Option<String>,
    dropped: Option<String>,
    next: String,
}

const CHANGES_SQL: &str = "\
SELECT state, operator, reason, to_char(made_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS made \
  FROM subscriptions.operator_changes WHERE subscription_id = $1 ORDER BY version DESC LIMIT $2";

#[derive(sqlx::FromRow)]
struct ChangeRow {
    state: String,
    operator: String,
    reason: String,
    made: String,
}

pub(super) fn subscription_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: KIND.to_owned(),
        id: id.to_owned(),
    }
}

pub(super) fn subscription_kind() -> EntityKindDecl {
    EntityKindDecl {
        kind: KIND.to_owned(),
        label: "Subscription".to_owned(),
        icon: "refresh".to_owned(),
    }
}

pub(super) fn page_contributions() -> [ContributionDecl; 8] {
    let tab = |id: &str, order: i32, title: &str| {
        let tab = Point::EntityTab {
            kind: KIND.to_owned(),
            tab: TAB.to_owned(),
            tab_label: "Overview".to_owned(),
            columns: 1,
            params: Vec::new(),
        };
        contribution(id, tab, order, title)
    };
    [
        contribution(HEADER, Point::EntityHeader(KIND.to_owned()), 0, "Subscription"),
        tab(STATE, 0, "State"),
        tab(FACTS, 10, "What is delivered"),
        tab(PERIODS, 20, "Deliveries"),
        tab(ORDERS, 30, "Orders"),
        tab(MAILS, 40, "Mails"),
        tab(SCHEDULE, 50, "Schedule and card"),
        tab(CHANGES, 60, "Changes by operators"),
    ]
}

/// What an operator can do to a subscription.
struct Move {
    action: &'static str,
    label: &'static str,
    icon: &'static str,
    state: &'static str,
    done: &'static str,
    note: &'static str,
}

const MOVES: [Move; 3] = [
    Move {
        action: PAUSE,
        label: "Pause…",
        icon: "clock",
        state: "paused",
        done: "Paused",
        note: "Nothing is delivered or charged until it is resumed. A charge that is on its way is not stopped. The customer gets \
               a mail.",
    },
    Move {
        action: RESUME,
        label: "Resume…",
        icon: "refresh",
        state: "active",
        done: "Resumed",
        note: "Deliveries go on with the card, the address and the price discount it had. The next one is at least three days \
               away, and the customer is mailed before it is charged.",
    },
    Move {
        action: END,
        label: "End…",
        icon: "x",
        state: "ended",
        done: "Ended",
        note: "Nothing more is delivered or charged. A charge that is on its way is not stopped. The customer gets a mail, and it \
               can be taken up again within 30 days.",
    },
];
const _: () = assert!(subscriptionsapi::TAKE_UP_DAYS == 30 && crate::starting::DAYS_AHEAD == 3);

fn move_of(action: &str) -> Result<&'static Move, Error> {
    let found = MOVES.iter().find(|m| m.action == action);
    found.ok_or_else(|| Error::not_found(format!("{MODULE} has no action {action:?}")))
}

fn move_form(of: &Move, version: i64) -> FormSpec {
    FormSpec {
        fields: Vec::new(),
        hidden: BTreeMap::new(),
        submit_label: of.label.trim_end_matches('…').to_owned(),
        note: Some(of.note.to_owned()),
        revision: Some(version.max(0) as u64),
        title: Some(format!("{} the subscription", of.label.trim_end_matches('…'))),
        modes: Vec::new(),
        reason: ReasonReq::Required,
        reason_label: Some(REASON_LABEL.to_owned()),
        reason_hint: Some(REASON_HINT.to_owned()),
    }
}

pub(super) fn move_actions() -> [ActionDecl; 3] {
    MOVES.each_ref().map(|of| ActionDecl {
        icon: of.icon.to_owned(),
        danger: of.action == END,
        then: Then::Form(move_form(of, 0)),
        ..row_action(of.action, STATE, of.label)
    })
}

fn moves_from(s: &Shown) -> Vec<String> {
    let moves: &[&str] = match s.kept.subscription.state {
        _ if s.deleted => &[],
        SubscriptionState::Starting => &[],
        SubscriptionState::Active => &[PAUSE, END],
        SubscriptionState::Paused => &[RESUME, END],
        SubscriptionState::Ended if s.kept.take_up_until.is_some() => &[RESUME],
        SubscriptionState::Ended => &[],
    };
    moves.iter().map(|m| (*m).to_owned()).collect()
}

fn dash() -> Cell {
    text(CellKind::Muted, "—")
}

fn or_dash(kind: CellKind, value: Option<String>) -> Cell {
    value.map_or_else(dash, |v| text(kind, v))
}

/// A word of the database for a reader.
fn words(word: &str) -> String {
    word.replace('_', " ")
}

/// Why a period or an order has its state.
fn why(reason: &str) -> String {
    match reason {
        "customer" => "by the customer".to_owned(),
        "earlier_open" => "the delivery before was still open".to_owned(),
        "stopped" => "the subscription was stopped before the charge".to_owned(),
        "told_anew" => "it cost more than was mailed, so it is mailed again".to_owned(),
        "declined_no_funds" => "declined: no funds".to_owned(),
        "declined_expired" => "declined: the card has expired".to_owned(),
        "declined_refused" => "declined by the bank".to_owned(),
        "unpaid_by_hand" => "the customer did not pay it by hand".to_owned(),
        other => reason_words(other).map_or_else(|| words(other), |(label, ..)| label.to_owned()),
    }
}

fn sum(amount: i64, currency: &str) -> Cell {
    text(CellKind::Mono, money(amount.into(), currency, false))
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

fn period_row(p: PeriodRow) -> Row {
    let (word, tone) = match p.state.as_str() {
        "open" => ("open", Some(Tone::Info)),
        "charging" => ("being charged", Some(Tone::Info)),
        "paid" => ("paid", Some(Tone::Ok)),
        "skipped" => ("skipped", Some(Tone::Warn)),
        other => (other, None),
    };
    let state = badge(word, tone, p.state_reason.as_deref().map(why).as_deref());
    let obstacle = match &p.obstacle {
        Some(obstacle) => {
            let (label, tone) =
                reason_words(obstacle).map_or((&**obstacle, Tone::Warn), |(label, tone, _)| (label, tone));
            let since = p.obstacle_since.map(|at| format!("since {at}"));
            badge(label, Some(tone), since.as_deref())
        }
        None => dash(),
    };
    let told = match (p.told_total, &p.currency) {
        (Some(total), Some(currency)) if p.told || p.state != "open" => sum(total, currency),
        _ => text(CellKind::Muted, "not mailed yet"),
    };
    plain_row(vec![
        text(CellKind::Number, p.number.to_string()),
        text(CellKind::Text, p.day),
        state,
        text(CellKind::Text, format!("{} pcs, {}", p.quantity, p.delivery_method)),
        told,
        obstacle,
        text(CellKind::Number, p.attempt.to_string()),
        or_dash(CellKind::Time, p.next_at),
        or_dash(CellKind::Text, p.last_error),
    ])
}

/// The order on the Orders page of the store, found by its id.
fn order_link(id: &str) -> Cell {
    Cell {
        link: Some(Link::Page {
            module: "store".to_owned(),
            page: "orders".to_owned(),
            params: BTreeMap::from([(PAGE_PARAM_SEARCH.to_owned(), id.to_owned())]),
        }),
        ..text(CellKind::Mono, id)
    }
}

fn order_row(o: OrderRow) -> Row {
    let result = match (o.outcome.as_deref(), &o.give_up, &o.charging_since) {
        (Some("paid"), ..) => badge("paid", Some(Tone::Ok), None),
        (Some(outcome), ..) => badge("not paid", Some(Tone::Warn), Some(&why(outcome))),
        (None, Some(reason), _) => badge("being given up", Some(Tone::Info), Some(&why(reason))),
        (None, None, Some(since)) => badge("being charged", Some(Tone::Info), Some(&format!("since {since}"))),
        (None, None, None) => badge("open", Some(Tone::Info), None),
    };
    plain_row(vec![
        text(CellKind::Number, o.number.to_string()),
        text(CellKind::Number, o.attempt.to_string()),
        order_link(&o.order_id),
        sum(o.total, &o.currency),
        result,
        text(CellKind::Time, o.created),
        or_dash(CellKind::Time, o.ended),
    ])
}

fn mail_words(kind: &str) -> String {
    match kind {
        "started" => "The subscription started",
        "coming" => "A delivery is coming, with its price",
        "skipped" => "A day is passed over",
        "charge_failed" => "The charge failed",
        "customer_needed" => "An order has to be paid by hand",
        "cannot_deliver" => "Something is in the way of a delivery",
        "card_unusable" => "The card cannot be charged",
        "not_delivered" => "A delivery was not made",
        "paused" => "The subscription is paused",
        "ended" => "The subscription ended",
        other => return words(other),
    }
    .to_owned()
}

fn mail_row(m: MailRow) -> Row {
    let state = match (&m.sent, &m.dropped) {
        (Some(at), _) => badge("sent", Some(Tone::Ok), Some(at)),
        (None, Some(at)) => badge("not sent", None, Some(&format!("no longer true or too old, {at}"))),
        (None, None) => badge("waiting", Some(Tone::Info), Some(&format!("next try {}", m.next))),
    };
    plain_row(vec![
        text(CellKind::Text, mail_words(&m.kind)),
        or_dash(CellKind::Number, m.period.map(|n| n.to_string())),
        state,
        text(CellKind::Number, m.tries.to_string()),
        or_dash(CellKind::Text, m.last_error),
        text(CellKind::Time, m.written),
    ])
}

fn change_row(c: ChangeRow) -> Row {
    plain_row(vec![
        text(CellKind::Time, c.made),
        text(CellKind::Text, c.operator),
        badge(if c.state == "active" { "resumed" } else { &c.state }, None, None),
        match c.reason.is_empty() {
            true => text(CellKind::Muted, "gone with the account"),
            false => text(CellKind::Text, c.reason),
        },
    ])
}

fn wide(key: &str, label: &str, kind: CellKind) -> Column {
    Column {
        wrap: true,
        ..column(key, label, kind)
    }
}

/// The latest rows, or `nothing`.
fn latest(columns: Vec<Column>, rows: Vec<Row>, noun: Noun, nothing: &str) -> PanelBody {
    if rows.is_empty() {
        return PanelBody::new(Primitive::Empty {
            title: nothing.to_owned(),
            detail: String::new(),
        });
    }
    let whole = (rows.len() as i64) < LATEST;
    let page = PageInfo {
        next_cursor: None,
        size: LATEST as u32,
        total: whole.then_some(rows.len() as u64),
    };
    let mut body = PanelBody::new(Primitive::DataTable(table(columns, rows, page, noun)));
    body.note = (!whole).then(|| format!("The latest {LATEST}"));
    body
}

fn properties(items: Vec<(&str, Cell)>) -> PanelBody {
    PanelBody::new(Primitive::PropertyList(PropertyList {
        items: items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        columns: 2,
        item: None,
        code: None,
    }))
}

fn card_cell(state: HeldMethodState, held: Option<&HeldMethod>) -> Cell {
    let name = match held.map(|h| (&h.brand, &h.last_four)) {
        Some((Some(brand), Some(last_four))) => format!("{brand} {last_four}"),
        _ => "saved card".to_owned(),
    };
    let (word, tone) = match state {
        HeldMethodState::Active => ("can be charged", Tone::Ok),
        HeldMethodState::Expired => ("has expired", Tone::Err),
        HeldMethodState::Removed => ("was removed", Tone::Err),
    };
    Cell {
        more: vec![badge(word, Some(tone), None)],
        ..text(CellKind::Text, name)
    }
}

fn schedule_cells(schedule: &Schedule) -> [(&'static str, Cell); 2] {
    let (word, tone) = match schedule.state {
        ScheduleState::Active => ("active", Some(Tone::Ok)),
        ScheduleState::Paused => ("paused", Some(Tone::Warn)),
        ScheduleState::Ended => ("ended", None),
    };
    let next = match schedule.state {
        ScheduleState::Active => schedule.next_day.clone(),
        _ => None,
    };
    [
        ("Clock in payments", badge(word, tone, None)),
        ("It tells the next delivery on", or_dash(CellKind::Text, next)),
    ]
}

impl SubscriptionsAdmin {
    async fn shown(&self, req: &PanelQuery) -> Result<Shown, Error> {
        match &req.entity {
            Some(e) if e.kind == KIND => self.one(&e.id).await,
            _ => Err(Error::invalid("subscriptions: this panel needs a subscription")),
        }
    }

    /// The latest rows of one subscription.
    async fn rows_of<T>(&self, sql: &'static str, req: &PanelQuery) -> Result<Vec<T>, Error>
    where
        T: for<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow> + Send + Unpin,
    {
        let id = match &req.entity {
            Some(e) if e.kind == KIND && !e.id.contains('\0') => &e.id,
            _ => return Err(Error::invalid("subscriptions: this panel needs a subscription")),
        };
        let rows = sqlx::query_as(sql).bind(id).bind(LATEST);
        rows.fetch_all(&self.svc.pool).await.map_err(internal)
    }

    pub(super) async fn header(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown(req).await?;
        let (word, tone) = state_word(s.kept.subscription.state);
        let attention = (!s.attention.is_empty()).then(|| badge("needs attention", Some(Tone::Warn), None));
        let deleted = s.deleted.then(|| badge("account deleted", Some(Tone::Err), None));
        Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
            title: "Subscription".to_owned(),
            crumb: Some(s.id.clone()),
            subtitle: format!("{} · started {} UTC", s.wish(), moment(&s.kept.created_at)),
            status: Some(badge(word, tone, None)),
            badges: attention.into_iter().chain(deleted).collect(),
            avatar_seed: s.id,
        })))
    }

    pub(super) async fn state_and_moves(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown(req).await?;
        let row = Row {
            item: Some(s.id.clone()),
            actions: moves_from(&s),
            ..plain_row(vec![
                s.state_cell(),
                text(CellKind::Time, moment(&s.kept.state_since)),
                s.next_cell(),
                or_dash(CellKind::Time, s.kept.take_up_until.as_deref().map(moment)),
            ])
        };
        let columns = vec![
            wide("state", "State", CellKind::Badge),
            column("since", "Since (UTC)", CellKind::Time),
            column("next", "Next delivery", CellKind::Text),
            column("take_up", "Can be taken up until (UTC)", CellKind::Time),
        ];
        let page = PageInfo {
            next_cursor: None,
            size: 1,
            total: Some(1),
        };
        let noun = Noun::new("subscription", "subscriptions");
        let mut body = PanelBody::new(Primitive::DataTable(table(columns, vec![row], page, noun)));
        body.banner = (!s.attention.is_empty()).then(|| Banner {
            tone: match s.attention.iter().any(|a| a.is_error()) {
                true => Tone::Err,
                false => Tone::Warn,
            },
            text: s.attention.iter().map(|a| a.sentence()).collect::<Vec<_>>().join(" "),
        });
        body.note = s
            .deleted
            .then(|| "The account was deleted; nothing can be changed.".to_owned());
        Ok(body)
    }

    pub(super) async fn facts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown(req).await?;
        let wish = &s.kept.subscription;
        let products = self
            .svc
            .products(std::slice::from_ref(&wish.product_id), TELL_TIMEOUT)
            .await;
        let silent = products.is_err();
        let name = products
            .ok()
            .and_then(|mut p| p.remove(&wish.product_id))
            .map(|p| p.title);
        let id = text(CellKind::MonoMuted, wish.product_id.clone());
        let product = match name {
            Some(name) => Cell {
                more: vec![id],
                ..text(CellKind::Text, name)
            },
            None => id,
        };
        let mut body = properties(vec![
            ("Product", product),
            ("Customer", s.user_cell()),
            ("Each delivery", text(CellKind::Text, s.wish())),
            ("Discount", text(CellKind::Text, format!("{}%", wish.discount_percent))),
            ("Last price mailed", sum(wish.told_total, &wish.currency)),
            ("Delivery method", text(CellKind::Mono, wish.delivery_method.clone())),
            ("Passed over", text(CellKind::Number, s.kept.skipped.to_string())),
            ("Terms agreed to", text(CellKind::Mono, s.consent_version.clone())),
        ]);
        body.note = silent.then(|| "The store did not answer, so the product is shown by its id.".to_owned());
        Ok(body)
    }

    pub(super) async fn periods(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let rows = self.rows_of(PERIODS_SQL, req).await?;
        let columns = vec![
            column("number", "No.", CellKind::Number),
            column("day", "Day", CellKind::Text),
            wide("state", "State", CellKind::Badge),
            column("contents", "Contents", CellKind::Text),
            column("price", "Price mailed", CellKind::Mono),
            wide("obstacle", "In the way (UTC)", CellKind::Badge),
            column("tries", "Try", CellKind::Number),
            column("next", "Next step (UTC)", CellKind::Time),
            wide("error", "Last error", CellKind::Text),
        ];
        let rows = rows.into_iter().map(period_row).collect();
        Ok(latest(
            columns,
            rows,
            Noun::new("delivery", "deliveries"),
            "No delivery yet",
        ))
    }

    pub(super) async fn orders(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let rows = self.rows_of(ORDERS_SQL, req).await?;
        let columns = vec![
            column("number", "Delivery", CellKind::Number),
            column("attempt", "Try", CellKind::Number),
            column("order", "Order", CellKind::Mono),
            column("total", "Total", CellKind::Mono),
            wide("result", "Result", CellKind::Badge),
            column("made", "Made (UTC)", CellKind::Time),
            column("ended", "Settled (UTC)", CellKind::Time),
        ];
        let rows = rows.into_iter().map(order_row).collect();
        Ok(latest(columns, rows, Noun::new("order", "orders"), "No order yet"))
    }

    pub(super) async fn mails(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let rows = self.rows_of(MAILS_SQL, req).await?;
        let columns = vec![
            wide("mail", "Mail", CellKind::Text),
            column("delivery", "Delivery", CellKind::Number),
            wide("state", "State (UTC)", CellKind::Badge),
            column("tries", "Tries", CellKind::Number),
            wide("error", "Last error", CellKind::Text),
            column("written", "Written (UTC)", CellKind::Time),
        ];
        let rows = rows.into_iter().map(mail_row).collect();
        Ok(latest(columns, rows, Noun::new("mail", "mails"), "No mail yet"))
    }

    pub(super) async fn changes(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let rows = self.rows_of(CHANGES_SQL, req).await?;
        let columns = vec![
            column("at", "When (UTC)", CellKind::Time),
            column("operator", "Operator", CellKind::Text),
            column("change", "Change", CellKind::Badge),
            wide("reason", "Why", CellKind::Text),
        ];
        let rows = rows.into_iter().map(change_row).collect();
        let nothing = "No operator has changed it";
        Ok(latest(columns, rows, Noun::new("change", "changes"), nothing))
    }

    /// What `payments` says of the schedule and the card, beside what it was told from here.
    pub(super) async fn schedule(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let s = self.shown(req).await?;
        let asked = async {
            let method = async {
                match s.kept.subscription.method_id.clone() {
                    Some(id) => wired(&self.svc.saved_methods, "payments")?.saved_method(id).await,
                    None => Ok(None),
                }
            };
            let schedules = wired(&self.svc.schedules, "payments")?;
            tokio::try_join!(schedules.schedule(CALLER.to_owned(), s.schedule_ref.clone()), method)
        };
        let told = answer("payments", TELL_TIMEOUT, asked).await;
        let link = Cell {
            link: Some(Link::Page {
                module: "payments".to_owned(),
                page: "payment-schedules".to_owned(),
                params: BTreeMap::from([(PAGE_PARAM_SEARCH.to_owned(), s.schedule_ref.clone())]),
            }),
            ..text(CellKind::Mono, s.schedule_ref.clone())
        };
        let mut items = vec![("Schedule", link)];
        let mut banner = None;
        match &told {
            Ok((schedule, held)) => {
                match schedule {
                    Some(schedule) => items.extend(schedule_cells(schedule)),
                    None => items.push(("Clock in payments", text(CellKind::Muted, "none yet"))),
                }
                items.push(("Card", held.as_ref().map_or_else(dash, |h| card_cell(h.state, Some(h)))));
            }
            Err(_) => {
                banner = Some(Banner {
                    tone: Tone::Warn,
                    text: "The payments module did not answer, so its schedule and the card are not shown.".to_owned(),
                });
            }
        }
        items.push(match &s.ask_at {
            Some(at) => ("Payments is told next (UTC)", text(CellKind::Time, at.clone())),
            None => ("Payments is told next", text(CellKind::Muted, "nothing to tell")),
        });
        if let Some(error) = &s.last_error {
            let tries = text(CellKind::Dim, format!("after {} tries", s.schedule_asks));
            items.push((
                "Last error",
                Cell {
                    more: vec![tries],
                    ..text(CellKind::Text, error.clone())
                },
            ));
        }
        let mut body = properties(items);
        body.banner = banner;
        Ok(body)
    }

    pub(super) async fn prepare_move(&self, req: &PrepareCall) -> Result<Then, Error> {
        let of = move_of(&req.action)?;
        let s = self.one(moved_item(req.item.as_deref())?).await?;
        if s.deleted {
            return Err(Error::not_found(DELETED));
        }
        Ok(Then::Form(move_form(of, s.kept.version)))
    }

    pub(super) async fn make_move(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let of = move_of(&req.action)?;
        let id = moved_item(req.item.as_deref())?;
        let seen = req.expected_revision.and_then(|r| i64::try_from(r).ok());
        let seen_version = seen.ok_or_else(|| Error::invalid("subscriptions: the form carries no revision"))?;
        let reason = req.reason.as_deref().unwrap_or("").trim();
        if reason.is_empty() || reason.contains('\0') || reason.chars().count() > MAX_REASON_CHARS {
            let why = format!("must be given, in at most {MAX_REASON_CHARS} characters");
            return refused(FIELD_REASON, &why);
        }
        let change = OperatorChange {
            id,
            seen_version,
            state: of.state,
            operator: &req.operator,
            reason,
        };
        Ok(match self.svc.set_state_by_operator(change).await? {
            OperatorOutcome::Changed => InvokeOutcome::Ok {
                message: of.done.to_owned(),
                reveal: None,
                redirect: None,
            },
            OperatorOutcome::Already => InvokeOutcome::NoOp {
                message: format!("It is {} already", of.state),
            },
            OperatorOutcome::ChangedMeanwhile { version } => InvokeOutcome::Conflict {
                current_revision: version.max(0) as u64,
            },
        })
    }
}

fn moved_item(item: Option<&str>) -> Result<&str, Error> {
    item.filter(|id| !id.is_empty())
        .ok_or_else(|| Error::invalid("subscriptions: this action needs a subscription"))
}

#[cfg(test)]
#[path = "admin_subscription_tests.rs"]
pub(crate) mod tests;
