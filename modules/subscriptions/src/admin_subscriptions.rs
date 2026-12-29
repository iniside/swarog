//! The Subscriptions page: all of them with their state and next day, first those that need attention, and the same table on
//! the page of a user. The words of the states and reasons are here for the page of one too (`admin_subscription`).

use controlplane::{order, EntityRef, Link, QueueItem, QueueState, WorkQueue};
use serde::Deserialize;
use subscriptionsapi::{
    KeptSubscription, SubscriptionState, EMAIL_NOT_VERIFIED, METHOD_UNUSABLE, NOT_OFFERED, NO_ADDRESS, NO_DELIVERY,
    TAKE_UP_DAYS, TOTAL_TOO_SMALL,
};

use super::subscription::subscription_ref;
use super::*;
use crate::periods::{NOT_CHARGEABLE, OUT_OF_STOCK};
use crate::starting::DAYS_AHEAD;

pub(crate) const SUBSCRIPTIONS_PAGE: &str = "subscriptions";
pub(crate) const SUBSCRIPTIONS: &str = "subscriptions.list";
pub(crate) const NAV_ATTENTION: &str = "subscriptions.attention";
pub(crate) const OF_USER: &str = "user.subscriptions";

const USER_KIND: &str = "user";
const ATTENTION: &str = "attention";
const ALL: &str = "all";
const TABS: [(&str, &str); 6] = [
    (ATTENTION, "Needs attention"),
    ("active", "Active"),
    ("paused", "Paused"),
    ("ended", "Ended"),
    ("starting", "Starting"),
    (ALL, "All"),
];

const LIST_NOTE: &str = "Most of what needs attention is tried again by itself, and the customer is mailed. Open a \
                         subscription to see its deliveries, orders and mails, and to pause, end or resume it.";

const NO_MAILS: &str =
    "SUBSCRIPTIONS_SHOP_BASE_URL is not set, so no mail about a subscription goes out and nothing after a \
                        first delivery is charged.";

const COUNTS_SQL: &str = "\
SELECT (SELECT count(DISTINCT a.subscription_id) FROM subscriptions.what_needs_attention() a), \
       count(*) FILTER (WHERE state = 'active'), count(*) FILTER (WHERE state = 'paused'), \
       count(*) FILTER (WHERE state = 'ended'), count(*) FILTER (WHERE state = 'starting'), count(*) \
  FROM subscriptions.subscriptions";

const ATTENTION_COUNT_SQL: &str =
    "SELECT count(DISTINCT a.subscription_id) FROM subscriptions.what_needs_attention() a";

/// The subscriptions `$which` picks by `$6`, the latest first: at most `$5` after the one `$4`, found by `$3`.
macro_rules! select_subscriptions {
    ($which:literal) => {
        concat!(
            "SELECT s.id, s.user_id, s.state_by, s.schedule_ref, s.schedule_asks, s.last_error, s.consent_version, \
                    to_char(s.schedule_ask_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS ask_at, \
                    EXISTS (SELECT 1 FROM subscriptions.purged_users g WHERE g.user_id = s.user_id) AS deleted, \
                    subscriptions.kept_subscription(s, $1, $2)::text AS kept, \
                    (SELECT COALESCE(jsonb_agg(jsonb_build_object('reason', a.reason, 'detail', a.detail, \
                            'since', to_char(a.since AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')) \
                            ORDER BY a.since, a.reason), '[]')::text \
                       FROM subscriptions.what_needs_attention() a WHERE a.subscription_id = s.id) AS attention \
               FROM (SELECT s.id FROM subscriptions.subscriptions s WHERE ",
            $which,
            " AND ($3::text IS NULL OR s.id IN ( \
                    SELECT f.id FROM subscriptions.subscriptions f WHERE f.id = $3 \
                    UNION SELECT f.id FROM subscriptions.subscriptions f WHERE f.user_id = $3 \
                    UNION SELECT o.subscription_id FROM subscriptions.orders o WHERE o.order_id = $3)) \
              AND ($4::text IS NULL OR (s.created_at, s.id) < \
                   (SELECT c.created_at, c.id FROM subscriptions.subscriptions c WHERE c.id = $4)) \
              ORDER BY s.created_at DESC, s.id DESC LIMIT $5) page \
               JOIN subscriptions.subscriptions s ON s.id = page.id ORDER BY s.created_at DESC, s.id DESC"
        )
    };
}

const WITH_ATTENTION_SQL: &str = select_subscriptions!(
    "$6::text IS NULL AND s.id IN (SELECT a.subscription_id FROM subscriptions.what_needs_attention() a)"
);
const IN_STATE_SQL: &str = select_subscriptions!("s.state = $6");
const ALL_SQL: &str = select_subscriptions!("$6::text IS NULL");
const OF_USER_SQL: &str = select_subscriptions!("s.user_id = $6");
const ONE_SQL: &str = select_subscriptions!("s.id = $6");

#[derive(sqlx::FromRow)]
struct Stored {
    id: String,
    user_id: String,
    state_by: Option<String>,
    schedule_ref: String,
    schedule_asks: i32,
    last_error: Option<String>,
    consent_version: String,
    ask_at: Option<String>,
    deleted: bool,
    kept: String,
    attention: String,
}

/// Why a subscription needs somebody to look, in a word of `what_needs_attention`.
#[derive(Deserialize)]
pub(super) struct Attention {
    reason: String,
    since: Option<String>,
    detail: Option<String>,
}

pub(super) struct Shown {
    pub(super) id: String,
    pub(super) user_id: String,
    pub(super) state_by: Option<String>,
    pub(super) schedule_ref: String,
    pub(super) schedule_asks: i32,
    pub(super) last_error: Option<String>,
    pub(super) consent_version: String,
    /// When `payments` is told next.
    pub(super) ask_at: Option<String>,
    /// The account is deleted.
    pub(super) deleted: bool,
    pub(super) kept: KeptSubscription,
    pub(super) attention: Vec<Attention>,
}

impl TryFrom<Stored> for Shown {
    type Error = Error;

    fn try_from(s: Stored) -> Result<Shown, Error> {
        Ok(Shown {
            kept: serde_json::from_str(&s.kept).map_err(internal)?,
            attention: serde_json::from_str(&s.attention).map_err(internal)?,
            id: s.id,
            user_id: s.user_id,
            state_by: s.state_by,
            schedule_ref: s.schedule_ref,
            schedule_asks: s.schedule_asks,
            last_error: s.last_error,
            consent_version: s.consent_version,
            ask_at: s.ask_at,
            deleted: s.deleted,
        })
    }
}

/// The badge of an obstacle or another reason, and what it means for the operator.
pub(super) fn reason_words(reason: &str) -> Option<(&'static str, Tone, &'static str)> {
    Some(match reason {
        "starting" => (
            "not started yet",
            Tone::Warn,
            "The payments module has not confirmed the start. It is asked again by itself; if this stays so, see whether that \
             module runs.",
        ),
        "clock" => (
            "payments not told",
            Tone::Err,
            "The payments module does not take the last change of this subscription. It is told again by itself, at least once \
             an hour.",
        ),
        "overdue" => (
            "delivery not begun",
            Tone::Err,
            "The day of the next delivery has passed and the delivery was not begun. See whether the payments module runs and \
             what it says of the schedule.",
        ),
        "step_failed" => (
            "last step failed",
            Tone::Warn,
            "The steps of the open delivery have failed for more than an hour. They are repeated by themselves.",
        ),
        "order_stands" => (
            "order not settled",
            Tone::Err,
            "The order of a delivery has waited for its charge for more than a day. Look at the order, and at its charge on the \
             page of the charges.",
        ),
        "mail_waits" => (
            "mail not sent",
            Tone::Warn,
            "A mail to the customer does not go out. A delivery is not charged before its mail went.",
        ),
        "paused_charge_failed" => (
            "paused, not paid",
            Tone::Err,
            "Three tries to charge a delivery failed. It goes on when the customer resumes it, with another card if need be.",
        ),
        "paused_not_delivered" => (
            "paused, not delivered",
            Tone::Err,
            "Two deliveries in a row could not be made. See their reasons below, and resume it when they are gone.",
        ),
        METHOD_UNUSABLE => (
            "card cannot be charged",
            Tone::Warn,
            "The card was removed or has expired. Only the customer can choose another one.",
        ),
        OUT_OF_STOCK => (
            "out of stock",
            Tone::Warn,
            "The shop has too few pieces. The delivery is made once there are enough.",
        ),
        NOT_OFFERED => (
            "not on sale",
            Tone::Warn,
            "The product is not on sale. The delivery is made once it is.",
        ),
        NO_DELIVERY => (
            "no delivery method",
            Tone::Warn,
            "The chosen delivery method is switched off or gone. Switch it on, or have the customer choose another one.",
        ),
        TOTAL_TOO_SMALL => (
            "total too small",
            Tone::Warn,
            "The delivery costs less than the shop can charge. The customer can order more pieces.",
        ),
        NO_ADDRESS => (
            "no address",
            Tone::Warn,
            "The address is gone or no longer good. The customer has to choose another one.",
        ),
        EMAIL_NOT_VERIFIED => (
            "email not verified",
            Tone::Warn,
            "The customer has no verified email address, so no mail can go and nothing is charged.",
        ),
        NOT_CHARGEABLE => (
            "cannot be charged",
            Tone::Err,
            "The payments module cannot charge with this provider now. See the page Charging providers.",
        ),
        "charge_declined" => (
            "charge failed",
            Tone::Warn,
            "The bank declined the card or the order was not paid. It is tried again by itself, three times in all.",
        ),
        "customer_needed" => (
            "customer has to pay",
            Tone::Warn,
            "The bank wants the customer to confirm. The order waits to be paid by hand, and the customer was mailed.",
        ),
        _ => return None,
    })
}

impl Attention {
    fn label(&self) -> (&str, Tone) {
        reason_words(&self.reason).map_or((&self.reason, Tone::Warn), |(label, tone, _)| (label, tone))
    }

    fn cell(&self) -> Cell {
        let (label, tone) = self.label();
        let since = self.since.as_ref().map(|at| format!("since {at}"));
        let more = since.into_iter().chain(self.detail.clone());
        Cell {
            tone: Some(tone),
            more: more.map(|m| text(CellKind::Dim, m)).collect(),
            ..text(CellKind::Badge, label)
        }
    }

    /// The badge's word with what it means, on one line.
    pub(super) fn sentence(&self) -> String {
        match reason_words(&self.reason) {
            Some((label, _, meaning)) => format!("{label}: {meaning}"),
            None => format!("{}: this version does not know the reason", self.reason),
        }
    }

    pub(super) fn is_error(&self) -> bool {
        self.label().1 == Tone::Err
    }
}

pub(super) fn state_word(state: SubscriptionState) -> (&'static str, Option<Tone>) {
    match state {
        SubscriptionState::Starting => ("starting", Some(Tone::Info)),
        SubscriptionState::Active => ("active", Some(Tone::Ok)),
        SubscriptionState::Paused => ("paused", Some(Tone::Warn)),
        SubscriptionState::Ended => ("ended", None),
    }
}

impl Shown {
    /// Who gave it its state, or why it has it.
    pub(super) fn because(&self) -> Option<String> {
        let reason = self.kept.state_reason.as_deref()?;
        Some(match (reason, &self.state_by) {
            ("customer", Some(operator)) => format!("by {operator}, as the customer asked"),
            ("customer", None) => "by the customer".to_owned(),
            ("charge_failed", _) => "three tries to charge failed".to_owned(),
            ("not_delivered", _) => "two deliveries in a row could not be made".to_owned(),
            ("account_deleted" | "start_account_deleted", _) => "the account was deleted".to_owned(),
            ("start_method_unusable", _) => "the card could not be used at the start".to_owned(),
            ("start_failed", _) => "the payments module refused the start".to_owned(),
            (other, _) => other.to_owned(),
        })
    }

    pub(super) fn state_cell(&self) -> Cell {
        let (word, tone) = state_word(self.kept.subscription.state);
        badge(word, tone, self.because().as_deref())
    }

    pub(super) fn wish(&self) -> String {
        let s = &self.kept.subscription;
        format!("{} pcs, {}", s.quantity, rhythm_label(s.rhythm_months))
    }

    pub(super) fn user_cell(&self) -> Cell {
        user_cell(&self.user_id, self.deleted)
    }

    fn product_cell(&self, names: &HashMap<String, ProductCheck>) -> Cell {
        let id = &self.kept.subscription.product_id;
        Cell {
            more: vec![text(CellKind::Dim, self.wish())],
            ..match names.get(id) {
                Some(product) => text(CellKind::Text, product.title.clone()),
                None => text(CellKind::Mono, id.clone()),
            }
        }
    }

    /// The day of the next delivery: of the open one, if there is one.
    pub(super) fn next_cell(&self) -> Cell {
        if self.kept.subscription.state == SubscriptionState::Ended {
            return text(CellKind::Muted, "—");
        }
        if let Some(open) = &self.kept.open {
            let (word, tone) = match (open.skipped, open.charging, open.told) {
                (true, ..) => ("skipped by the customer", None),
                (_, true, _) => ("being charged", Some(Tone::Info)),
                (_, _, true) => ("mailed", None),
                _ => ("not mailed yet", None),
            };
            return Cell {
                more: vec![Cell {
                    tone,
                    ..text(CellKind::Label, word)
                }],
                ..text(CellKind::Text, open.day.clone())
            };
        }
        let day = self.kept.subscription.next_delivery.clone();
        let day = text(CellKind::Text, day.unwrap_or_else(|| "—".to_owned()));
        let note = match (self.kept.subscription.state, self.kept.next_skipped) {
            (SubscriptionState::Paused, _) => Some("if it goes on today"),
            (_, true) => Some("to be skipped"),
            _ => None,
        };
        Cell {
            more: note.map(|n| text(CellKind::Dim, n)).into_iter().collect(),
            ..day
        }
    }
}

/// A link to the user, or the bare id of one who is deleted.
fn user_cell(user_id: &str, deleted: bool) -> Cell {
    if deleted {
        return Cell {
            more: vec![badge("account deleted", Some(Tone::Err), None)],
            ..text(CellKind::MonoMuted, user_id)
        };
    }
    let user = EntityRef {
        kind: USER_KIND.to_owned(),
        id: user_id.to_owned(),
    };
    Cell {
        link: Some(Link::Entity(user)),
        ..text(CellKind::User, user_id)
    }
}

/// A moment of the contract, `2027-01-31T10:00:00Z`, as the pages write it.
pub(super) fn moment(at: &str) -> String {
    at.get(..16).unwrap_or(at).replace('T', " ")
}

fn attention_cell(s: &Shown) -> Cell {
    let mut cells = s.attention.iter().map(Attention::cell);
    let Some(mut first) = cells.next() else {
        return text(CellKind::Muted, "—");
    };
    first.more.extend(cells.flat_map(|mut cell| {
        let more = std::mem::take(&mut cell.more);
        std::iter::once(cell).chain(more)
    }));
    first
}

fn queue_item(s: Shown, names: &HashMap<String, ProductCheck>) -> QueueItem {
    let (state, _) = state_word(s.kept.subscription.state);
    QueueItem {
        entity: Some(subscription_ref(&s.id)),
        state: state.to_owned(),
        attempts: 0,
        max_attempts: 0,
        next_attempt_at: None,
        last_error: None,
        payload_preview: None,
        actions: Vec::new(),
        cells: vec![
            Cell {
                link: Some(Link::Entity(subscription_ref(&s.id))),
                ..s.product_cell(names)
            },
            s.user_cell(),
            s.state_cell(),
            s.next_cell(),
            attention_cell(&s),
            text(CellKind::Time, moment(&s.kept.created_at)),
        ],
        id: s.id,
    }
}

fn wide(key: &str, label: &str) -> Column {
    Column {
        wrap: true,
        ..column(key, label, CellKind::Badge)
    }
}

pub(super) fn subscriptions_nav() -> NavEntry {
    NavEntry {
        section: "shop".to_owned(),
        id: SUBSCRIPTIONS_PAGE.to_owned(),
        label: "Subscriptions".to_owned(),
        icon: "refresh".to_owned(),
        order: 31,
        page: SUBSCRIPTIONS_PAGE.to_owned(),
        counter: Some(NAV_ATTENTION.to_owned()),
    }
}

pub(super) fn subscriptions_page() -> PageDecl {
    PageDecl {
        id: SUBSCRIPTIONS_PAGE.to_owned(),
        title: "Subscriptions".to_owned(),
        subtitle: "What customers have delivered again and again, and which of it needs somebody to look.".to_owned(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: Layout::Stack(vec![SUBSCRIPTIONS.to_owned()]),
        params: Vec::new(),
    }
}

pub(super) fn list_contributions() -> [ContributionDecl; 3] {
    let of_user = Point::EntityTab {
        kind: USER_KIND.to_owned(),
        tab: "subscriptions".to_owned(),
        tab_label: "Subscriptions".to_owned(),
        columns: 1,
        params: Vec::new(),
    };
    [
        ContributionDecl {
            cache_ttl_s: Some(30),
            ..contribution(NAV_ATTENTION, Point::NavCounter, 0, "Subscriptions that need attention")
        },
        contribution(
            SUBSCRIPTIONS,
            Point::Page(SUBSCRIPTIONS_PAGE.to_owned()),
            0,
            "Subscriptions",
        ),
        contribution(OF_USER, of_user, order::user_tab::SUBSCRIPTIONS, "Subscriptions"),
    ]
}

impl SubscriptionsAdmin {
    async fn read(
        &self,
        sql: &'static str,
        by: Option<&str>,
        search: Option<&str>,
        after: Option<&str>,
    ) -> Result<Vec<Shown>, Error> {
        let rows: Vec<Stored> = sqlx::query_as(sql)
            .bind(DAYS_AHEAD)
            .bind(TAKE_UP_DAYS as i32)
            .bind(search)
            .bind(after)
            .bind(PAGE_SIZE as i64 + 1)
            .bind(by)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        rows.into_iter().map(Shown::try_from).collect()
    }

    pub(super) async fn one(&self, id: &str) -> Result<Shown, Error> {
        let found = match id.contains('\0') {
            true => None,
            false => self.read(ONE_SQL, Some(id), None, None).await?.pop(),
        };
        found.ok_or_else(|| Error::not_found("subscriptions: no such subscription"))
    }

    /// The names of the products as far as `store` tells them in time, and what to say when it does not.
    async fn names(&self, shown: &[Shown]) -> (HashMap<String, ProductCheck>, Option<String>) {
        let mut ids: Vec<String> = shown.iter().map(|s| s.kept.subscription.product_id.clone()).collect();
        ids.sort();
        ids.dedup();
        match self.svc.products(&ids, TELL_TIMEOUT).await {
            Ok(names) => (names, None),
            Err(_) => (
                HashMap::new(),
                Some("The store did not answer, so products are shown by their ids.".to_owned()),
            ),
        }
    }

    pub(super) async fn attention_count(&self) -> Result<PanelBody, Error> {
        let count: i64 = sqlx::query_scalar(ATTENTION_COUNT_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(PanelBody::new(if count == 0 {
            Primitive::Empty {
                title: "No subscription needs attention".to_owned(),
                detail: String::new(),
            }
        } else {
            Primitive::Cell(badge(&count.to_string(), Some(Tone::Warn), None))
        }))
    }

    /// A search without a chosen tab looks among all of them.
    pub(super) async fn subscriptions(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|q| !q.is_empty());
        let tab = match (req.queue_state.as_deref(), search) {
            (Some(tab), _) => tab,
            (None, Some(_)) => ALL,
            (None, None) => ATTENTION,
        };
        let selected = TABS.iter().position(|(key, _)| *key == tab);
        let selected = selected.ok_or_else(|| Error::invalid(format!("subscriptions: unknown tab {tab:?}")))?;
        if [search, req.cursor.as_deref()]
            .into_iter()
            .flatten()
            .any(|v| v.contains('\0'))
        {
            return Err(Error::invalid("subscriptions: a search has no NUL"));
        }
        let (sql, by) = match tab {
            ATTENTION => (WITH_ATTENTION_SQL, None),
            ALL => (ALL_SQL, None),
            state => (IN_STATE_SQL, Some(state)),
        };
        let counts = sqlx::query_as::<_, (i64, i64, i64, i64, i64, i64)>(COUNTS_SQL).fetch_one(&self.svc.pool);
        let counts = async { counts.await.map_err(internal) };
        let ((attention, active, paused, ended, starting, all), mut shown) =
            tokio::try_join!(counts, self.read(sql, by, search, req.cursor.as_deref()))?;
        let counts = [attention, active, paused, ended, starting, all].map(|n| n.max(0) as u64);
        let more = shown.len() > PAGE_SIZE;
        shown.truncate(PAGE_SIZE);
        let next_cursor = shown.last().filter(|_| more).map(|s| s.id.clone());
        let (names, note) = self.names(&shown).await;
        let queue = WorkQueue {
            states: TABS
                .iter()
                .zip(counts)
                .map(|((key, label), count)| QueueState {
                    key: (*key).to_owned(),
                    label: (*label).to_owned(),
                    count,
                    tone: (*key == ATTENTION && count > 0).then_some(Tone::Warn),
                })
                .collect(),
            selected: tab.to_owned(),
            items: shown.into_iter().map(|s| queue_item(s, &names)).collect(),
            item_label: "Subscription".to_owned(),
            item_noun: Noun::new("subscription", "subscriptions"),
            columns: vec![
                column("product", "Product", CellKind::Text),
                column("customer", "Customer", CellKind::User),
                wide("state", "State"),
                column("next", "Next delivery", CellKind::Text),
                wide("attention", "Needs attention (UTC)"),
                column("created", "Started (UTC)", CellKind::Time),
            ],
            page: PageInfo {
                next_cursor,
                size: PAGE_SIZE as u32,
                total: search.is_none().then_some(counts[selected]),
            },
            filters: Vec::new(),
            search_placeholder: Some("Id of a subscription, customer or order".to_owned()),
            selectable: false,
        };
        let mut body = PanelBody::new(Primitive::WorkQueue(queue));
        let no_mails = self.svc.shop.is_none().then(|| NO_MAILS.to_owned());
        let notes: Vec<String> = no_mails.into_iter().chain(note).collect();
        body.note = (!notes.is_empty()).then(|| notes.join(" "));
        body.foot = Some(LIST_NOTE.to_owned());
        Ok(body)
    }

    /// The subscriptions of the user whose page it is.
    pub(super) async fn of_user(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let user = match &req.entity {
            Some(e) if e.kind == USER_KIND && !e.id.contains('\0') => &e.id,
            _ => return Err(Error::invalid("subscriptions: this panel needs a user")),
        };
        let mut shown = self.read(OF_USER_SQL, Some(user), None, req.cursor.as_deref()).await?;
        if shown.is_empty() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "No subscriptions".to_owned(),
                detail: "This customer has nothing delivered again and again.".to_owned(),
            }));
        }
        let more = shown.len() > PAGE_SIZE;
        shown.truncate(PAGE_SIZE);
        let next_cursor = shown.last().filter(|_| more).map(|s| s.id.clone());
        let (names, note) = self.names(&shown).await;
        let rows = shown.iter().map(|s| Row {
            entity: Some(subscription_ref(&s.id)),
            cells: vec![
                Cell {
                    link: Some(Link::Entity(subscription_ref(&s.id))),
                    ..s.product_cell(&names)
                },
                s.state_cell(),
                s.next_cell(),
                attention_cell(s),
                text(CellKind::Time, moment(&s.kept.created_at)),
            ],
            highlight: false,
            item: None,
            actions: Vec::new(),
        });
        let columns = vec![
            column("product", "Product", CellKind::Text),
            wide("state", "State"),
            column("next", "Next delivery", CellKind::Text),
            wide("attention", "Needs attention (UTC)"),
            column("created", "Started (UTC)", CellKind::Time),
        ];
        let page = PageInfo {
            next_cursor,
            size: PAGE_SIZE as u32,
            total: None,
        };
        let noun = Noun::new("subscription", "subscriptions");
        let mut body = PanelBody::new(Primitive::DataTable(table(columns, rows.collect(), page, noun)));
        body.note = note;
        Ok(body)
    }
}

#[cfg(test)]
#[path = "admin_subscriptions_tests.rs"]
mod tests;
