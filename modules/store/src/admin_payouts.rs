//! The Payouts page: what the providers paid out, one payout with the order behind each line, the paid orders in no
//! payout, and the button of the pretended provider. It reads the store's copy and changes no order.

use controlplane::{EntityHeader, EntityKindDecl, PAGE_PARAM_QUEUE_STATE, PAGE_PARAM_SEARCH};

use super::orders::tab_of;
use super::*;
use crate::payout_checks::ask_check_on;

pub(crate) const PAYOUTS_PAGE: &str = "payouts";
pub(crate) const PAYOUTS: &str = "payouts.table";
pub(crate) const MISSING: &str = "payouts.missing";
pub(crate) const PRETENDED: &str = "payouts.pretended";
pub(crate) const NAV_PAYOUTS: &str = "payouts.open";
pub(crate) const PAYOUT_HEADER: &str = "payout.header";
pub(crate) const PAYOUT_FACTS: &str = "payout.facts";
pub(crate) const PAYOUT_LINES: &str = "payout.lines";

pub(crate) const PAYOUT_KIND: &str = "payout";
const TAB: &str = "overview";

pub(crate) const CHECK_PAYOUTS: &str = "check-payouts";
pub(crate) const PRETEND_PAYOUT: &str = "make-pretended-payout";
pub(crate) const FIELD_STRAY: &str = "stray";
const YES: &str = "yes";
const NO: &str = "no";

pub(crate) const FILTER_SHOW: &str = "show";
pub(crate) const ONLY_DIFFERENCES: &str = "only differences";

const LIST_NOTE: &str =
    "A payout is one transfer to the bank account, for many orders at once and less the provider's \
                         fees. It is complete when all its lines are here and add up to the transfer. Open one to see \
                         its orders.";
const MISSING_NOTE: &str =
    "Orders paid more than 14 days ago whose money no payout brought. With a provider that pays \
                            out once a month most orders are here until its next payout, and that is no fault. If one \
                            stays longer, look its payment up at the provider.";
const PRETENDED_NOTE: &str = "Puts the payments and refunds of the pretended checkout that are in no payout yet, the \
                              oldest first and at most 200 at once, into one payout per currency, together with the \
                              pretended charges. No money moves, and nothing is paid out twice.";

/// The payouts with their sums, the last to arrive first. The sums of one payout are all in its currency.
const PAYOUTS_SQL: &str = "\
SELECT p.id, p.provider, p.reference, p.currency, p.net, to_char(p.arrives_on, 'YYYY-MM-DD') AS arrives, p.state, \
       p.reason, p.detail, p.last_error, p.copied_at IS NOT NULL AS copied, s.lines, s.differences, s.payments, \
       s.refunds, s.fees, s.others \
  FROM (SELECT * FROM store.payouts p \
         WHERE ($1::text IS NULL OR p.id = $1) \
           AND ($2::text IS NULL OR (COALESCE(p.arrives_on, 'infinity'), p.id) < \
                (SELECT COALESCE(c.arrives_on, 'infinity'), c.id FROM store.payouts c WHERE c.id = $2)) \
           AND (NOT $3 OR EXISTS (SELECT 1 FROM store.payout_lines d WHERE d.payout_id = p.id AND d.difference IS NOT NULL)) \
         ORDER BY COALESCE(p.arrives_on, 'infinity') DESC, p.id DESC LIMIT $4) p \
 CROSS JOIN LATERAL ( \
       SELECT count(*) AS lines, count(l.difference) AS differences, \
              COALESCE(sum(l.amount) FILTER (WHERE l.kind = 'payment'), 0)::bigint AS payments, \
              COALESCE(sum(l.amount) FILTER (WHERE l.kind IN ('refund', 'refund_failed')), 0)::bigint AS refunds, \
              COALESCE(sum(CASE WHEN l.kind = 'fee' THEN l.net ELSE l.net - l.amount END), 0)::bigint AS fees, \
              COALESCE(sum(l.amount) FILTER (WHERE l.kind NOT IN ('payment', 'refund', 'refund_failed', 'fee')), 0)::bigint \
                AS others \
         FROM store.payout_lines l WHERE l.payout_id = p.id) s \
 ORDER BY COALESCE(p.arrives_on, 'infinity') DESC, p.id DESC";

#[derive(sqlx::FromRow)]
struct PayoutRow {
    id: String,
    provider: String,
    reference: Option<String>,
    currency: Option<String>,
    net: Option<i64>,
    arrives: Option<String>,
    state: Option<String>,
    reason: Option<String>,
    detail: Option<String>,
    last_error: Option<String>,
    copied: bool,
    lines: i64,
    differences: i64,
    payments: i64,
    refunds: i64,
    /// Negative: what the provider kept, on its own lines and on those of the payments.
    fees: i64,
    others: i64,
}

const LINES_SQL: &str = "\
SELECT l.idx, l.kind, l.provider_kind, l.amount, l.fee, l.net, l.own_amount, l.own_currency, l.payment_ref, l.refund_ref, \
       l.charge_caller, l.not_ours, l.difference, l.order_id, n.number, o.state AS order_state, \
       store.payment_amount(o.id, o.paid_provider) AS worth, \
       o.currency AS order_currency, to_char(l.made_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS made \
  FROM store.payout_lines l \
  LEFT JOIN store.orders o ON o.id = l.order_id \
  LEFT JOIN store.order_numbers n ON n.order_id = l.order_id \
 WHERE l.payout_id = $1 AND l.idx > $2 AND (NOT $3 OR l.difference IS NOT NULL) \
 ORDER BY l.idx LIMIT $4";

#[derive(sqlx::FromRow)]
struct LineRow {
    idx: i64,
    kind: String,
    provider_kind: String,
    amount: i64,
    fee: i64,
    net: i64,
    own_amount: Option<i64>,
    own_currency: Option<String>,
    payment_ref: Option<String>,
    refund_ref: Option<String>,
    charge_caller: Option<String>,
    not_ours: bool,
    difference: Option<String>,
    order_id: Option<String>,
    number: Option<String>,
    order_state: Option<String>,
    /// What the payment of the order is to be, without what a gift card paid.
    worth: Option<i64>,
    order_currency: Option<String>,
    made: String,
}

/// The longest waiting first. An order is never deleted, so the place holds when its row goes meanwhile.
pub(crate) const MISSING_SQL: &str = "\
SELECT m.order_id, n.number, o.state, m.provider, store.payment_amount(o.id, o.paid_provider) AS paid_amount, o.currency, \
       to_char(m.paid_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS paid, \
       floor(extract(epoch FROM now() - m.paid_at) / 86400)::bigint AS days, \
       EXISTS (SELECT 1 FROM store.payout_lines l \
                WHERE l.paid_provider = o.paid_provider AND l.paid_ref = o.payment_ref AND l.kind = 'payment') AS failed \
  FROM (SELECT m.order_id, m.provider, m.paid_at FROM store.payout_missing m \
         WHERE m.provider IS NOT NULL \
           AND ($1::text IS NULL OR (m.paid_at, m.order_id) > (SELECT c.paid_at, c.id FROM store.orders c WHERE c.id = $1)) \
         ORDER BY m.paid_at, m.order_id LIMIT $2) m \
  JOIN store.orders o ON o.id = m.order_id \
  LEFT JOIN store.order_numbers n ON n.order_id = m.order_id \
 ORDER BY m.paid_at, m.order_id";

#[derive(sqlx::FromRow)]
struct MissingRow {
    order_id: String,
    number: Option<String>,
    state: String,
    provider: String,
    paid_amount: i64,
    currency: String,
    paid: String,
    days: i64,
    /// Only a payout that failed carries it.
    failed: bool,
}

/// When the last walk ended, and whether one is under way.
const CHECKED_SQL: &str = "\
SELECT to_char(max(finished_at) AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), COALESCE(bool_or(due_at IS NOT NULL), false) \
  FROM store.payout_walks";

const MISSING_COUNT_SQL: &str = "SELECT count(*) FROM store.payout_missing WHERE provider IS NOT NULL";

/// Differences count as long as they are matched again.
const OPEN_SQL: &str = "\
SELECT (SELECT count(*) FROM store.payout_missing WHERE provider IS NOT NULL) \
     + (SELECT count(*) FROM store.payout_lines \
         WHERE difference IS NOT NULL AND created_at >= now() - interval '60 days')";

pub(super) fn payouts_nav() -> NavEntry {
    NavEntry {
        section: SECTION.to_string(),
        id: PAYOUTS_PAGE.to_string(),
        label: "Payouts".to_string(),
        icon: "coins".to_string(),
        order: 22,
        page: PAYOUTS_PAGE.to_string(),
        counter: Some(NAV_PAYOUTS.to_string()),
    }
}

pub(super) fn payouts_page() -> PageDecl {
    PageDecl {
        id: PAYOUTS_PAGE.to_string(),
        title: "Payouts".to_string(),
        subtitle: "What the payment providers sent to the bank account, and the orders it was for.".to_string(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: Layout::Stack([PAYOUTS, MISSING, PRETENDED].map(str::to_string).to_vec()),
        params: vec![FILTER_SHOW.to_string()],
    }
}

pub(super) fn payout_kind() -> EntityKindDecl {
    EntityKindDecl {
        kind: PAYOUT_KIND.to_string(),
        label: "Payout".to_string(),
        icon: "coins".to_string(),
    }
}

pub(super) fn payout_contributions() -> [ContributionDecl; 7] {
    let fresh = |id: &str, point: Point, order: i32, title: &str| ContributionDecl {
        cache_ttl_s: None,
        ..contribution(id, point, order, title)
    };
    let page = || Point::Page(PAYOUTS_PAGE.to_string());
    let tab = || Point::EntityTab {
        kind: PAYOUT_KIND.to_string(),
        tab: TAB.to_string(),
        tab_label: "Overview".to_string(),
        columns: 1,
        params: vec![FILTER_SHOW.to_string()],
    };
    [
        contribution(NAV_PAYOUTS, Point::NavCounter, 0, "Open in the payouts"),
        fresh(PAYOUTS, page(), 10, "Payouts"),
        fresh(MISSING, page(), 20, "Paid, but in no payout"),
        fresh(PRETENDED, page(), 30, "Pretended payout"),
        fresh(PAYOUT_HEADER, Point::EntityHeader(PAYOUT_KIND.to_string()), 0, "Payout"),
        fresh(PAYOUT_FACTS, tab(), 0, "What the transfer is made of"),
        fresh(PAYOUT_LINES, tab(), 10, "Lines"),
    ]
}

pub(super) fn payout_actions() -> [ActionDecl; 2] {
    [
        action(
            CHECK_PAYOUTS,
            ActionPoint::PanelTool(PAYOUTS.to_string()),
            "Check again",
            "refresh",
            10,
            Then::Invoke,
        ),
        action(
            PRETEND_PAYOUT,
            ActionPoint::PanelForm(PRETENDED.to_string()),
            "Make a pretended payout",
            "",
            10,
            Then::Invoke,
        ),
    ]
}

const FAILED_WORDS: &str = "The money did not arrive: the bank refused the transfer or the provider cancelled it. The \
                            provider normally sends this money again in another payout.";

/// Where the orders of a failed payout are to be found. The list of missing orders has only those of its walk.
fn failed_orders(p: &PayoutRow) -> &'static str {
    match (p.lines > 0, p.copied) {
        (true, true) => {
            "Its orders are among its lines. One that is still in no payout more than 14 days after it was paid appears \
             under \"Paid, but in no payout\"."
        }
        (true, false) => {
            "Not all its lines are here; the orders known so far are among them. One that is still in no payout more \
             than 14 days after it was paid appears under \"Paid, but in no payout\"."
        }
        (false, _) => {
            "Its lines are not here, so its orders are not known. If the money does not come again, look this payout up \
             at the provider."
        }
    }
}

/// How a payout stands: a word, its tone, and what it means for the operator when there is something to say.
fn standing(p: &PayoutRow) -> (&'static str, Option<Tone>, Option<String>) {
    let with = |words: &str, more: &Option<String>| match more.as_deref().filter(|m| !m.is_empty()) {
        Some(more) => Some(format!("{words} Last answer: {more}")),
        None => Some(words.to_string()),
    };
    match (p.state.as_deref(), p.copied) {
        (Some("failed"), _) => (
            "failed",
            Some(Tone::Err),
            Some(format!("{FAILED_WORDS} {}", failed_orders(p))),
        ),
        (Some("closed"), true) => ("complete", Some(Tone::Ok), None),
        (Some("closed"), false) => (
            "being copied",
            Some(Tone::Info),
            with(
                "Its lines are still coming in, so the sums are not final.",
                &p.last_error,
            ),
        ),
        (Some("reading"), _) => match p.reason.as_deref() {
            None => (
                "being read",
                Some(Tone::Info),
                Some("Its lines are being read at the provider.".to_string()),
            ),
            Some("no_key") => (
                "waits for a key",
                Some(Tone::Warn),
                with(
                    "The provider's account it belongs to has no key here. Enter one on Economy → Charging providers.",
                    &p.detail,
                ),
            ),
            Some("not_adding_up") => (
                "does not add up",
                Some(Tone::Warn),
                with(
                    "The provider's lines do not add up to the transfer yet. They are read again by themselves; if it \
                     stays so for days, ask the provider.",
                    &p.detail,
                ),
            ),
            Some(_) => (
                "not read yet",
                Some(Tone::Warn),
                with(
                    "The provider does not give its lines. It is asked again by itself.",
                    &p.detail,
                ),
            ),
        },
        (None, _) => (
            "announced",
            Some(Tone::Info),
            with("It was announced, and its sums are still to come.", &p.last_error),
        ),
        (Some(_), _) => (
            "unknown",
            Some(Tone::Warn),
            Some("The provider module reports a state this version does not know.".to_string()),
        ),
    }
}

fn sum(amount: i64, currency: Option<&str>) -> Cell {
    text(CellKind::Mono, money(amount, currency.unwrap_or("?")))
}

/// A sum over the lines of the payout; a dash while none is here.
fn line_sum(p: &PayoutRow, amount: i64) -> Cell {
    match p.lines {
        0 => dash(),
        _ => sum(amount, p.currency.as_deref()),
    }
}

fn payout_ref(id: &str) -> EntityRef {
    EntityRef {
        kind: PAYOUT_KIND.to_string(),
        id: id.to_string(),
    }
}

/// The order by its number, linked to the tab of the Orders page that lists it.
fn order_cell(id: &str, number: Option<&str>, state: &str) -> Cell {
    let shown = number.unwrap_or(id);
    let params = [(PAGE_PARAM_SEARCH, shown), (PAGE_PARAM_QUEUE_STATE, tab_of(state))];
    Cell {
        link: Some(Link::Page {
            module: MODULE.to_string(),
            page: ORDERS_PAGE.to_string(),
            params: params.map(|(k, v)| (k.to_string(), v.to_string())).into(),
        }),
        ..text(CellKind::Mono, shown)
    }
}

fn line_words(kind: &str) -> &'static str {
    match kind {
        "payment" => "Payment",
        "refund" => "Refund",
        "refund_failed" => "Refund that failed, back again",
        "dispute" => "Disputed payment, taken back",
        "dispute_returned" => "Dispute won, back again",
        "fee" => "Provider's fee",
        _ => "Other",
    }
}

/// What does not fit in a line and what to do about it, in words for somebody who keeps no books.
fn verdict(l: &LineRow) -> Vec<Cell> {
    let told = match (l.own_amount, &l.own_currency) {
        (Some(amount), Some(currency)) => Some(money(amount, currency)),
        _ => None,
    };
    let (label, tone, words) = match l.difference.as_deref() {
        None if l.not_ours => {
            let whose = l.charge_caller.as_deref().unwrap_or("another module");
            return vec![text(CellKind::Muted, format!("not of the shop: charged for {whose}"))];
        }
        None if l.order_id.is_none() => return vec![text(CellKind::Muted, "needs no order")],
        None => return vec![toned(CellKind::Badge, "fits", Some(Tone::Ok))],
        Some("no_order") => (
            "no order",
            Tone::Err,
            "Nobody here knows this payment. Look it up at the provider by its reference: it may be of another shop on \
             the same account."
                .to_string(),
        ),
        Some("amount") => {
            let words = match (l.kind.as_str(), told, l.worth, &l.order_currency) {
                ("payment", None, ..) => "The provider did not say how much this payment was. Compare the order with \
                                          the payment at the provider."
                    .to_string(),
                (_, None, ..) => "The provider did not say how much this refund was. Compare the refunds of the order \
                                  with those at the provider."
                    .to_string(),
                ("payment", Some(told), Some(worth), Some(currency)) => format!(
                    "The provider says {told}, but the payment of this order was to be {}. Compare the order with the \
                     payment at the provider.",
                    money(worth, currency)
                ),
                (_, Some(told), ..) => format!(
                    "The provider says {told}, and that is not what was given back here. Compare the refunds of the \
                     order with those at the provider."
                ),
            };
            ("other amount", Tone::Err, words)
        }
        Some("mismatch") => (
            "did not pay the order",
            Tone::Warn,
            "A wrong amount, or a second payment of the same order. If the money is still here, give it back under \
             Payment mismatches on the Orders page."
                .to_string(),
        ),
        Some("unknown_refund") => (
            "unknown refund",
            Tone::Err,
            "The provider gave money back that the shop knows nothing of, perhaps by hand at the provider. Check the \
             order and whether the customer was to get it."
                .to_string(),
        ),
        Some(_) => (
            "does not fit",
            Tone::Err,
            "This version does not know why. Compare the order with the provider.".to_string(),
        ),
    };
    vec![toned(CellKind::Badge, label, Some(tone)), text(CellKind::Text, words)]
}

fn show_filter() -> Vec<FilterDef> {
    vec![FilterDef {
        key: FILTER_SHOW.to_string(),
        label: "Show".to_string(),
        kind: FilterKind::Select(vec![ONLY_DIFFERENCES.to_string()]),
    }]
}

fn only_differences(req: &PanelQuery) -> Result<bool, Error> {
    match param(req, FILTER_SHOW) {
        None => Ok(false),
        Some(ONLY_DIFFERENCES) => Ok(true),
        Some(other) => Err(Error::invalid(format!("store: unknown filter {other:?}"))),
    }
}

/// The first page of `rows`, which hold one more when there is another, and its last row's `place`.
fn paged<T>(rows: &mut Vec<T>, place: impl Fn(&T) -> String) -> Option<String> {
    let more = rows.len() > PAGE_SIZE;
    rows.truncate(PAGE_SIZE);
    rows.last().filter(|_| more).map(place)
}

fn listed(columns: Vec<Column>, rows: Vec<Row>, next: Option<String>, total: Option<i64>, noun: Noun) -> DataTable {
    DataTable {
        columns,
        rows,
        page: PageInfo {
            next_cursor: next,
            size: PAGE_SIZE as u32,
            total: total.map(|n| n.max(0) as u64),
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }
}

fn wide(key: &str, label: &str, kind: CellKind) -> Column {
    Column {
        wrap: true,
        ..column(key, label, kind, Align::Left)
    }
}

fn payout_row(p: PayoutRow) -> Row {
    let (word, tone, words) = standing(&p);
    let mut state = toned(CellKind::Badge, word, tone);
    state.more.extend(words.map(|w| text(CellKind::Text, w)));
    let currency = p.currency.as_deref();
    Row {
        entity: Some(payout_ref(&p.id)),
        cells: vec![
            Cell {
                link: Some(Link::Entity(payout_ref(&p.id))),
                ..text(CellKind::Text, p.arrives.as_deref().unwrap_or("not told yet"))
            },
            text(CellKind::Mono, p.provider.clone()),
            p.net.map_or_else(dash, |net| sum(net, currency)),
            line_sum(&p, p.fees),
            match p.differences {
                0 => text(CellKind::Number, "0"),
                n => toned(CellKind::Badge, thousands(n), Some(Tone::Err)),
            },
            state,
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn line_row(l: LineRow, currency: Option<&str>) -> Row {
    let mut what = text(CellKind::Text, line_words(&l.kind));
    if line_words(&l.kind) == "Other" {
        what.more.push(text(CellKind::Muted, l.provider_kind.clone()));
    }
    let order = match (&l.order_id, &l.order_state) {
        (Some(id), Some(state)) => order_cell(id, l.number.as_deref(), state),
        _ => dash(),
    };
    let mut fits = verdict(&l);
    let mut verdict = fits.remove(0);
    verdict.more = fits;
    let mut reference = l.payment_ref.map_or_else(dash, |r| text(CellKind::MonoMuted, r));
    reference
        .more
        .extend(l.refund_ref.map(|r| text(CellKind::MonoMuted, format!("refund {r}"))));
    Row {
        entity: None,
        cells: vec![
            what,
            order,
            sum(l.amount, currency),
            sum(-l.fee, currency),
            sum(l.net, currency),
            verdict,
            reference,
            text(CellKind::Time, l.made),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn missing_row(m: MissingRow) -> Row {
    let why = if m.failed {
        toned(CellKind::Badge, "its payout failed", Some(Tone::Err))
    } else {
        text(CellKind::Text, "no payout has it")
    };
    Row {
        entity: None,
        cells: vec![
            order_cell(&m.order_id, m.number.as_deref(), &m.state),
            text(CellKind::Mono, m.provider),
            text(CellKind::Mono, money(m.paid_amount, &m.currency)),
            text(CellKind::Time, m.paid),
            text(CellKind::Number, thousands(m.days)),
            why,
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

impl StoreAdmin {
    async fn payouts_read(
        &self,
        id: Option<&str>,
        after: Option<&str>,
        differing: bool,
    ) -> Result<Vec<PayoutRow>, Error> {
        sqlx::query_as(PAYOUTS_SQL)
            .bind(id)
            .bind(after)
            .bind(differing)
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)
    }

    async fn shown_payout(&self, req: &PanelQuery) -> Result<PayoutRow, Error> {
        let id = match &req.entity {
            Some(e) if e.kind == PAYOUT_KIND => &e.id,
            _ => return Err(Error::invalid("store: this panel needs a payout")),
        };
        let found = self.payouts_read(Some(id), None, false).await?.pop();
        found.ok_or_else(|| Error::not_found("store: no such payout"))
    }

    pub(super) async fn payouts_open(&self) -> Result<PanelBody, Error> {
        let open: i64 = sqlx::query_scalar(OPEN_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(PanelBody::new(if open == 0 {
            Primitive::Empty {
                title: "Every payout fits".to_string(),
                detail: String::new(),
            }
        } else {
            Primitive::Cell(toned(CellKind::Badge, thousands(open), Some(Tone::Warn)))
        }))
    }

    pub(super) async fn payouts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let differing = only_differences(req)?;
        let (rows, banner) = tokio::join!(
            self.payouts_read(None, req.cursor.as_deref(), differing),
            self.payout_looks_banner()
        );
        let mut rows = rows?;
        if rows.is_empty() && req.cursor.is_none() && !differing {
            let mut body = PanelBody::new(Primitive::Empty {
                title: "No payout yet".to_string(),
                detail: "A payout comes here by itself once the payment provider says that its contents are final."
                    .to_string(),
            });
            body.banner = banner;
            return Ok(body);
        }
        let next = paged(&mut rows, |p| p.id.clone());
        let columns = vec![
            Column {
                sorted: Some(controlplane::SortDir::Desc),
                ..column("arrives", "Arrives", CellKind::Text, Align::Left)
            },
            column("provider", "Provider", CellKind::Mono, Align::Left),
            column("net", "To the bank", CellKind::Mono, Align::Right),
            column("fees", "Fees", CellKind::Mono, Align::Right),
            column("differences", "Differences", CellKind::Badge, Align::Right),
            wide("state", "State", CellKind::Badge),
        ];
        let rows = rows.into_iter().map(payout_row).collect();
        let table = DataTable {
            filters: show_filter(),
            ..listed(columns, rows, next, None, Noun::new("payout", "payouts"))
        };
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.banner = banner;
        body.meta = Some(self.last_check().await?);
        body.foot = Some(LIST_NOTE.to_string());
        Ok(body)
    }

    async fn last_check(&self) -> Result<String, Error> {
        let (finished, under_way): (Option<String>, bool) = sqlx::query_as(CHECKED_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        Ok(match (finished, under_way) {
            (_, true) => "being checked again now".to_string(),
            (Some(at), false) => format!("last checked again {at} UTC"),
            (None, false) => "not checked again yet".to_string(),
        })
    }

    pub(super) async fn missing_payouts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let mut rows: Vec<MissingRow> = sqlx::query_as(MISSING_SQL)
            .bind(req.cursor.as_deref())
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let total: i64 = sqlx::query_scalar(MISSING_COUNT_SQL)
            .fetch_one(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next = paged(&mut rows, |m| m.order_id.clone());
        let columns = vec![
            column("order", "Order", CellKind::Mono, Align::Left),
            column("provider", "Provider", CellKind::Mono, Align::Left),
            column("total", "Paid", CellKind::Mono, Align::Right),
            Column {
                sorted: Some(controlplane::SortDir::Asc),
                ..column("paid", "Paid at", CellKind::Time, Align::Left)
            },
            column("days", "Days ago", CellKind::Number, Align::Right),
            wide("why", "Why", CellKind::Text),
        ];
        let rows = rows.into_iter().map(missing_row).collect();
        let table = listed(columns, rows, next, Some(total), Noun::new("order", "orders"));
        let mut body = PanelBody::new(Primitive::DataTable(table));
        body.foot = Some(MISSING_NOTE.to_string());
        Ok(body)
    }

    pub(super) async fn payout_header(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let p = self.shown_payout(req).await?;
        let (word, tone, _) = standing(&p);
        let arrives = p.arrives.as_deref().unwrap_or("not told yet");
        let title = p.net.map_or_else(
            || "Payout".to_string(),
            |net| format!("Payout of {}", money(net, p.currency.as_deref().unwrap_or("?"))),
        );
        Ok(PanelBody::new(Primitive::EntityHeader(EntityHeader {
            title,
            crumb: Some(p.reference.clone().unwrap_or_else(|| p.id.clone())),
            subtitle: format!("{} · arrives {arrives}", p.provider),
            status: Some(toned(CellKind::Badge, word, tone)),
            badges: Vec::new(),
            avatar_seed: p.id,
        })))
    }

    pub(super) async fn payout_facts(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let p = self.shown_payout(req).await?;
        let currency = p.currency.as_deref();
        let mut items = vec![
            ("Payments", line_sum(&p, p.payments)),
            ("Refunds", line_sum(&p, p.refunds)),
            ("Fees of the provider", line_sum(&p, p.fees)),
        ];
        if p.others != 0 {
            items.push(("Disputes and other", sum(p.others, currency)));
        }
        items.extend([
            ("To the bank", p.net.map_or_else(dash, |net| sum(net, currency))),
            ("Lines", text(CellKind::Number, thousands(p.lines))),
            ("Differences", text(CellKind::Number, thousands(p.differences))),
            (
                "Reference at the provider",
                p.reference.clone().map_or_else(dash, |r| text(CellKind::Mono, r)),
            ),
        ]);
        let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
            items: items.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
            columns: 2,
            item: None,
            code: None,
        }));
        let (_, tone, words) = standing(&p);
        body.banner = words.map(|text| Banner {
            tone: tone.unwrap_or(Tone::Info),
            text,
        });
        Ok(body)
    }

    pub(super) async fn payout_lines(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let differing = only_differences(req)?;
        let after = req.cursor.as_deref().map_or(Ok(0), str::parse::<i64>);
        let after = after.map_err(|_| Error::invalid("store: no such page of the payout"))?;
        let p = self.shown_payout(req).await?;
        let mut rows: Vec<LineRow> = sqlx::query_as(LINES_SQL)
            .bind(&p.id)
            .bind(after)
            .bind(differing)
            .bind(PAGE_SIZE as i64 + 1)
            .fetch_all(&self.svc.pool)
            .await
            .map_err(internal)?;
        let next = paged(&mut rows, |l| l.idx.to_string());
        let columns = vec![
            wide("what", "What", CellKind::Text),
            column("order", "Order", CellKind::Mono, Align::Left),
            column("amount", "Amount", CellKind::Mono, Align::Right),
            column("fee", "Fee", CellKind::Mono, Align::Right),
            column("net", "To the bank", CellKind::Mono, Align::Right),
            wide("fits", "Does it fit", CellKind::Badge),
            wide("reference", "Payment at the provider", CellKind::MonoMuted),
            column("made", "Made", CellKind::Time, Align::Left),
        ];
        let rows = rows.into_iter().map(|l| line_row(l, p.currency.as_deref())).collect();
        let total = if differing { p.differences } else { p.lines };
        let table = DataTable {
            filters: show_filter(),
            ..listed(columns, rows, next, Some(total), Noun::new("line", "lines"))
        };
        Ok(PanelBody::new(Primitive::DataTable(table)))
    }

    /// The pretended checkout has payments to hand over only where the store's own pretended provider is registered.
    pub(super) async fn pretended_payout(&self) -> Result<PanelBody, Error> {
        if self.svc.provider(FAKE).is_none() {
            return Ok(PanelBody::new(Primitive::Empty {
                title: "The pretended provider is off".to_string(),
                detail: "This panel is for trying payouts out without real money.".to_string(),
            }));
        }
        let field = Field {
            kind: FieldKind::Enum(vec![NO.to_string(), YES.to_string()]),
            default: Some(NO.to_string()),
            mono: false,
            ..string_field(FIELD_STRAY, "Add a line that fits no order")
        };
        Ok(PanelBody::new(Primitive::Form(FormSpec {
            note: Some(PRETENDED_NOTE.to_string()),
            ..form(vec![field], "Make a pretended payout")
        })))
    }

    pub(super) async fn check_payouts(&self) -> Result<InvokeOutcome, Error> {
        ask_check_on(&self.svc.pool).await.map_err(internal)?;
        Ok(done(
            "The differences of the last 60 days and the paid orders are checked again; reload the page in a minute",
        ))
    }

    pub(super) async fn make_pretended_payout(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let stray = match req.input.get(FIELD_STRAY).map(String::as_str) {
            Some(YES) => true,
            Some(NO) | None => false,
            Some(_) => {
                return Ok(InvokeOutcome::FieldErrors(BTreeMap::from([(
                    FIELD_STRAY.to_string(),
                    "Choose yes or no".to_string(),
                )])))
            }
        };
        let nothing = |message: &str| {
            Ok(InvokeOutcome::NoOp {
                message: message.to_string(),
            })
        };
        if self.svc.provider(FAKE).is_none() {
            return nothing("The store's pretended provider is off, so no payout was made");
        }
        let payouts = match self.svc.pretend_payout(stray).await {
            Ok(payouts) => payouts,
            Err(e) if e.status == Status::Unavailable && e.msg.starts_with(paymentsapi::NO_PROVIDER) => return nothing(
                "No payout was made: the pretended provider has no secret yet. Set it on Economy → Charging providers",
            ),
            Err(e) if e.status == Status::NotFound => {
                return nothing("No payout was made: the payments process is of an older version that cannot make one")
            }
            Err(e) if e.status == Status::Unavailable => {
                return Err(Error::unavailable(format!(
                    "store: {}; press again, nothing is paid out twice",
                    e.msg
                )))
            }
            Err(e) => return Err(e),
        };
        if payouts.made == 0 {
            return nothing(
                "Nothing new to pay out, so no payout was made. What was paid out just now shows here in a moment",
            );
        }
        let made = Noun::new("pretended payout", "pretended payouts");
        let mut message = format!(
            "Made {} {}; reload the page in a moment to see what is in it",
            payouts.made,
            made.of(payouts.made as u64)
        );
        if payouts.full {
            message.push_str(". More may be left: press again once this one is complete");
        }
        Ok(done(message))
    }
}

#[cfg(test)]
#[path = "admin_payouts_tests.rs"]
mod tests;
