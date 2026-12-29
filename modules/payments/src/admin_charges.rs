//! The control-plane page of the charges: which need the operator and what can be done to each, and the removals at a
//! provider that have not ended.
//!
//! A row names what the operator saw of a charge, and an action that decides something is refused when it is no longer so.

use controlplane::{
    Align, Cell, CellKind, Column, ConfirmSpec, ConfirmTone, DataTable, Noun, PageInfo, Row as TableRow,
};
use serde::Deserialize;

use super::*;
use crate::charges::acts::ByHand;
use crate::charges::Back;
use crate::given_up::{self, GivenUp, OpenRemoval};

const PAGE: &str = "payment-charges";
pub(crate) const CHARGES: &str = "charges.table";
pub(crate) const REMOVALS: &str = "charges.removals";
pub(crate) const LOOK_AGAIN: &str = "look-at-charge";
pub(crate) const CANCEL: &str = "cancel-charge";
pub(crate) const END: &str = "end-charge";
pub(crate) const TAKE_WORD: &str = "take-webhook-word";
pub(crate) const GIVE_UP: &str = "give-up-removal";

pub(super) const LIST_CAP: i64 = 100;
const MAX_REASON_BYTES: usize = 500;

const CHARGES_NOTE: &str =
    "First those that need you, then those with money that came after or beside their end: that money has to go \
                            back, and the module that asked for the charge is told. Then the newest.";
const REMOVALS_NOTE: &str =
    "Asked for again until the provider agrees. While one is open, the provider's account cannot be \
                             replaced by another one.";
const GIVE_UP_WARNING: &str = "The provider is not asked any more, so the card or the customer may remain there for good. Give \
                               it up only when the provider can never answer, and remove the data there by hand if you can. \
                               It cannot be taken back.";

/// The charges to show, `$2` at most: all that match `$1` when there is one.
const LIST_SQL: &str = "\
WITH parts AS ( \
  (SELECT id FROM payments.charges WHERE $1::text IS NULL AND attention IS NOT NULL \
    ORDER BY created_at LIMIT $2) \
  UNION ALL \
  (SELECT id FROM payments.charges WHERE $1::text IS NULL AND late_paid_at IS NOT NULL \
    ORDER BY late_paid_at DESC LIMIT $2) \
  UNION ALL \
  (SELECT c.id FROM payments.webhook_facts f JOIN payments.charges c ON c.id = f.fact #>> '{charge,charge_id}' \
    WHERE $1::text IS NULL AND f.done_at IS NULL AND f.fact #>> '{charge,state}' = 'succeeded' \
    ORDER BY f.received_at DESC LIMIT $2) \
  UNION ALL \
  (SELECT id FROM payments.charges WHERE $1::text IS NULL ORDER BY created_at DESC LIMIT $2) \
  UNION ALL \
  (SELECT id FROM payments.charges WHERE $1::text IS NOT NULL AND $1 IN (id, key, user_id, payment_ref) \
    ORDER BY created_at DESC LIMIT $2) \
), shown AS (SELECT DISTINCT id FROM parts) \
SELECT (to_jsonb(c) || jsonb_build_object( \
         'seen', payments.charge_seen(c), 'told', coalesce(t.told, '[]'), \
         'back', payments.charge_back(c), 'settled', payments.nothing_on_its_way(c), \
         'made', to_char(c.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
         'sent', to_char(c.first_sent_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
         'asked', to_char(c.cancel_asked_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI'), \
         'late', to_char(c.late_paid_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')))::text \
  FROM shown JOIN payments.charges c USING (id) \
  CROSS JOIN LATERAL (SELECT jsonb_agg(p ORDER BY p.told_ref) AS told FROM payments.told_payments(c) p) t \
 ORDER BY c.attention IS NULL, c.late_paid_at IS NULL AND t.told IS NULL, c.created_at DESC, c.id LIMIT $2";

/// A payment a webhook told as paid that the charge has not taken.
#[derive(Deserialize)]
struct ToldPayment {
    told_ref: String,
    told_amount: i64,
    told_currency: String,
    asked_for: bool,
}

/// A charge as the list shows it, its times as text in UTC.
#[derive(Deserialize)]
struct Shown {
    id: String,
    caller: String,
    key: String,
    user_id: String,
    method_id: String,
    amount: i64,
    currency: String,
    provider: String,
    account: String,
    mode: String,
    payment_ref: Option<String>,
    state: String,
    decline_reason: Option<String>,
    attention: Option<String>,
    tries: i32,
    last_error: Option<String>,
    ended_by: Option<String>,
    told: Vec<ToldPayment>,
    back: Back,
    /// The provider is set up for another account now, so nothing more is asked about it.
    #[serde(default)]
    old_account: bool,
    seen: String,
    settled: bool,
    made: String,
    sent: Option<String>,
    asked: Option<String>,
    late: Option<String>,
}

impl Shown {
    fn is_open(&self) -> bool {
        matches!(self.state.as_str(), "waiting" | "needs_customer")
    }

    fn is_paid(&self) -> bool {
        self.state == "succeeded" || self.late.is_some()
    }

    /// What is known of it, in sentences.
    fn known(&self) -> String {
        let mut known: Vec<String> = Vec::new();
        if let Some(attention) = &self.attention {
            known.push(attention_text(attention));
        }
        if self.method_id.is_empty() {
            known.push("Paid on a page of the provider.".into());
        }
        if self.state == "needs_customer" {
            known.push("The bank wants the customer. The module that charges has to cancel it.".into());
        }
        if let Some(late) = &self.late {
            known.push(match self.back.returned < self.amount {
                true => format!("Paid on {late}, after it had ended: the money has to go back."),
                false => format!("Paid on {late}, after it had ended, and given back."),
            });
        }
        for told in &self.told {
            let payment = format!("{} of {}", told.told_ref, money(told.told_amount, &told.told_currency));
            known.push(match (self.is_open(), told.asked_for) {
                (true, true) => format!(
                    "A webhook told that it was paid with {payment}: it ends as paid when a lookup is answered, or when you take that word while none is."
                ),
                (true, false) => {
                    format!("A webhook told of the payment {payment} under its mark, which is not what was asked for.")
                }
                (false, _) => {
                    format!("A webhook told of the payment {payment} beside its end: that money has to go back.")
                }
            });
        }
        known.extend(refunds_page::known(&self.back));
        if self.old_account && self.is_paid() {
            known.push(
                "The provider's account was replaced: it cannot be refunded here, and what becomes of its refunds and \
                 disputes is not known here any more. Look at the provider."
                    .into(),
            );
        }
        if let (true, Some(asked)) = (self.is_open(), &self.asked) {
            known.push(format!(
                "Its cancellation was asked for on {asked} and is not confirmed."
            ));
        }
        if let Some(by) = &self.ended_by {
            known.push(format!("Ended by {by}."));
        }
        if let (false, Some(reason)) = (self.is_open(), &self.decline_reason) {
            known.push(format!("Declined: {reason}."));
        }
        if let Some(error) = &self.last_error {
            known.push(format!("Last: {error}"));
        }
        known.join(" ")
    }

    fn actions(&self) -> Vec<String> {
        let mut actions = Vec::new();
        if self.is_open() {
            actions.push(LOOK_AGAIN);
            if self.asked.is_none() {
                actions.push(CANCEL);
            }
            let told_paid = self.told.iter().any(|t| t.asked_for);
            if told_paid && self.last_error.is_some() {
                actions.push(TAKE_WORD);
            }
            if self.attention.is_some() && self.settled && !told_paid {
                actions.push(END);
            }
        } else if self.is_paid() && !self.old_account {
            actions.push(LOOK_AGAIN);
        }
        actions.into_iter().map(str::to_owned).collect()
    }
}

fn attention_text(word: &str) -> String {
    match word {
        "unanswered" => {
            "It is not known whether the provider took the money: no answer came and no payment is found. It is \
                         not sent again."
        }
        "other_payment" => "The provider holds another payment under the mark of this charge.",
        "too_long" => "It has been open for three days.",
        "needs_customer" => "The bank wants the customer.",
        other => return format!("Needs attention: {other}."),
    }
    .to_owned()
}

pub(super) fn money(amount: i64, currency: &str) -> String {
    format!("{}.{:02} {currency}", amount / 100, amount % 100)
}

pub(super) fn text(kind: CellKind, value: impl Into<String>) -> Cell {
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

pub(super) fn or_dash(kind: CellKind, value: Option<String>) -> Cell {
    match value.filter(|v| !v.is_empty()) {
        Some(value) => text(kind, value),
        None => text(CellKind::Text, "—"),
    }
}

pub(super) fn with(first: Cell, more: Vec<Cell>) -> Cell {
    Cell { more, ..first }
}

pub(super) fn table(
    columns: &[(&str, &str, CellKind)],
    rows: Vec<TableRow>,
    total: Option<u64>,
    noun: Noun,
) -> DataTable {
    let columns = columns.iter().map(|(key, label, kind)| Column {
        key: (*key).to_owned(),
        label: (*label).to_owned(),
        kind: *kind,
        sortable: false,
        align: if *kind == CellKind::Number {
            Align::Right
        } else {
            Align::Left
        },
        sorted: None,
        wrap: matches!(*key, "known" | "error"),
    });
    DataTable {
        columns: columns.collect(),
        rows,
        page: PageInfo {
            next_cursor: None,
            size: LIST_CAP as u32,
            total,
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(noun),
    }
}

fn charge_row(charge: Shown) -> TableRow {
    let went_back = charge.back.returned > 0;
    let tone = match (
        charge.state.as_str(),
        charge.attention.is_some()
            || (charge.late.is_some() && charge.back.returned < charge.amount)
            || (!charge.is_open() && !charge.told.is_empty()),
    ) {
        (_, true) => Tone::Err,
        ("succeeded", _) if went_back => Tone::Warn,
        ("succeeded", _) => Tone::Ok,
        ("needs_customer", _) => Tone::Warn,
        _ => Tone::Info,
    };
    let state = Cell {
        tone: Some(tone),
        ..text(CellKind::Badge, charge.state.replace('_', " "))
    };
    let account = format!("{} {} {}", charge.provider, charge.account, charge.mode);
    TableRow {
        entity: None,
        highlight: charge.attention.is_some(),
        item: Some(format!("{}/{}", charge.id, charge.seen)),
        actions: charge.actions(),
        cells: vec![
            with(
                text(CellKind::Mono, format!("{} {}", charge.caller, charge.key)),
                vec![text(CellKind::MonoMuted, charge.id.clone())],
            ),
            state,
            or_dash(CellKind::Text, Some(charge.known())),
            text(CellKind::Number, money(charge.amount, &charge.currency)),
            text(CellKind::Mono, charge.user_id),
            with(
                or_dash(CellKind::Mono, charge.payment_ref),
                vec![text(CellKind::MonoMuted, account)],
            ),
            text(CellKind::Number, charge.tries.to_string()),
            text(CellKind::Time, charge.made),
            or_dash(CellKind::Time, charge.sent),
        ],
    }
}

fn removal_row(removal: OpenRemoval) -> TableRow {
    let first = removal.held_up.map(|first| format!("Waits for {first}."));
    TableRow {
        entity: None,
        highlight: false,
        actions: if first.is_none() {
            vec![GIVE_UP.to_owned()]
        } else {
            Vec::new()
        },
        item: Some(removal.id),
        cells: vec![
            text(CellKind::Text, removal.kind.replace('_', " ")),
            or_dash(CellKind::Mono, removal.reference),
            text(
                CellKind::Mono,
                format!("{} {} {}", removal.provider, removal.account, removal.mode),
            ),
            text(CellKind::Number, removal.tries.to_string()),
            or_dash(CellKind::Text, first.or(removal.last_error)),
            text(CellKind::Time, removal.since),
        ],
    }
}

pub(super) fn entry() -> NavEntry {
    NavEntry {
        section: SECTION.to_owned(),
        id: PAGE.to_owned(),
        label: "Charges".to_owned(),
        icon: "coins".to_owned(),
        order: 49,
        page: PAGE.to_owned(),
        counter: None,
    }
}

pub(super) fn page() -> PageDecl {
    PageDecl {
        id: PAGE.to_owned(),
        title: "Charges".to_owned(),
        subtitle:
            "What other modules charged saved payment methods with or had paid on a page, and what is still to be removed at a provider."
                .to_owned(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: Layout::Stack(
            [CHARGES, pages_page::PAGES, refunds_page::REFUNDS, REMOVALS]
                .map(str::to_owned)
                .to_vec(),
        ),
        params: Vec::new(),
    }
}

pub(super) fn contributions() -> [ContributionDecl; 4] {
    [
        (CHARGES, 0, "Charges"),
        (pages_page::PAGES, 1, "Payment pages"),
        (refunds_page::REFUNDS, 2, "Open refunds"),
        (REMOVALS, 3, "Open removals"),
    ]
    .map(|(id, order, title)| ContributionDecl {
        id: id.to_owned(),
        point: Point::Page(PAGE.to_owned()),
        order,
        title: title.to_owned(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    })
}

pub(super) fn actions() -> [ActionDecl; 7] {
    let action = |id: &str, panel: &str, label: &str, icon: &str, order: i32, danger: bool, then: Then| ActionDecl {
        id: id.to_owned(),
        point: ActionPoint::TableRow(panel.to_owned()),
        label: label.to_owned(),
        icon: icon.to_owned(),
        order,
        danger,
        multi: false,
        min_role: Role::Admin,
        then,
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: false,
    };
    let confirm = |title: &str, body: &str, reason: ReasonReq, label: &str| {
        Then::Confirm(ConfirmSpec {
            title: title.to_owned(),
            body: body.to_owned(),
            tone: ConfirmTone::Danger,
            impact: Vec::new(),
            reason_hint: (reason == ReasonReq::Required)
                .then(|| "Kept here and in the audit log. Write no personal details.".to_owned()),
            reason,
            type_to_confirm: None,
            confirm_label: label.to_owned(),
        })
    };
    [
        action(LOOK_AGAIN, CHARGES, "Look up at the provider", "refresh", 10, false, Then::Invoke),
        action(
            CANCEL,
            CHARGES,
            "Cancel…",
            "x",
            20,
            true,
            confirm(
                "Cancel this charge?",
                "One that was never sent ends at once. For any other the provider is asked, and until it confirms the \
                 charge can still be paid. The module that asked for it is told the end.",
                ReasonReq::None,
                "Cancel the charge",
            ),
        ),
        action(
            END,
            CHARGES,
            "End by hand…",
            "x",
            30,
            true,
            confirm(
                "End this charge as not made?",
                "The provider is asked once more. If it holds no payment, or cannot be asked and a day has passed, the \
                 charge ends as not made and the module that asked for it may charge again. Check at the provider first: \
                 a payment that was made after all has to be given back.",
                ReasonReq::Required,
                "End as not made",
            ),
        ),
        action(
            TAKE_WORD,
            CHARGES,
            "Take as paid…",
            "check",
            40,
            true,
            confirm(
                "Take this charge as paid?",
                "A signed webhook told of its payment, and the provider answers no lookup. The provider is asked once more; if \
                 it still does not answer, the charge ends as paid, on your name, and the module that asked for it is told.",
                ReasonReq::Required,
                "Take as paid",
            ),
        ),
        action(
            refunds_page::END_REFUND,
            refunds_page::REFUNDS,
            "End by hand…",
            "x",
            10,
            true,
            confirm(
                "End this refund as failed?",
                refunds_page::END_REFUND_WARNING,
                ReasonReq::Required,
                "End as failed",
            ),
        ),
        ActionDecl {
            min_role: Role::Operator,
            ..action(
                pages_page::SETTLE,
                pages_page::PAGES,
                "Settled…",
                "check",
                10,
                true,
                confirm(
                    "Was the money given back?",
                    pages_page::SETTLE_WARNING,
                    ReasonReq::None,
                    "Settled",
                ),
            )
        },
        action(
            GIVE_UP,
            REMOVALS,
            "Give up…",
            "x",
            10,
            true,
            confirm("Give up this removal?", GIVE_UP_WARNING, ReasonReq::Required, "Give up"),
        ),
    ]
}

pub(super) fn unchanged(message: impl Into<String>) -> InvokeOutcome {
    InvokeOutcome::NoOp {
        message: message.into(),
    }
}

pub(super) fn reason(req: &InvokeCall) -> Result<&str, Error> {
    let reason = req.reason.as_deref().unwrap_or("").trim();
    if reason.is_empty() || reason.len() > MAX_REASON_BYTES {
        return Err(Error::invalid(format!(
            "payments: a reason of 1 to {MAX_REASON_BYTES} bytes is needed"
        )));
    }
    Ok(reason)
}

impl PaymentsAdmin {
    /// The panels of this page; `None` for one of another page.
    pub(super) async fn charges_panel(&self, req: &PanelQuery) -> Result<Option<PanelBody>, Error> {
        match req.contribution.as_str() {
            CHARGES => self.charges_table(req).await.map(Some),
            pages_page::PAGES => self.pages_table().await.map(Some),
            refunds_page::REFUNDS => self.refunds_table().await.map(Some),
            REMOVALS => self.removals_table().await.map(Some),
            _ => Ok(None),
        }
    }

    async fn charges_table(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let rows: Vec<String> = sqlx::query_scalar(LIST_SQL)
            .bind(search)
            .bind(LIST_CAP)
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        let rows: Result<Vec<Shown>, _> = rows.iter().map(|row| serde_json::from_str(row)).collect();
        let mut rows = rows.map_err(internal)?;
        for kind in &self.registry.kinds {
            if !rows.iter().any(|c| c.provider == kind.name()) {
                continue;
            }
            let Some(armed) = self.registry.armed(kind.name()).await? else {
                continue;
            };
            let now = (armed.account.id.as_str(), armed.account.mode.word());
            for charge in rows.iter_mut().filter(|c| c.provider == kind.name()) {
                charge.old_account = (charge.account.as_str(), charge.mode.as_str()) != now;
            }
        }
        let columns = [
            ("charge", "Charge", CellKind::Mono),
            ("state", "State", CellKind::Badge),
            ("known", "What is known", CellKind::Text),
            ("amount", "Amount", CellKind::Number),
            ("person", "Person", CellKind::Mono),
            ("payment", "Payment", CellKind::Mono),
            ("tries", "Tries", CellKind::Number),
            ("made", "Made", CellKind::Time),
            ("sent", "First sent", CellKind::Time),
        ];
        let rows = rows.into_iter().map(charge_row).collect();
        let mut body = PanelBody::new(Primitive::DataTable(DataTable {
            search_placeholder: Some("Whole charge id, key, person or payment".to_owned()),
            ..table(&columns, rows, None, Noun::new("charge", "charges"))
        }));
        body.foot = Some(CHARGES_NOTE.to_owned());
        Ok(body)
    }

    async fn removals_table(&self) -> Result<PanelBody, Error> {
        let open = given_up::open(&self.registry.pool, LIST_CAP).await?;
        let total = open.first().map_or(0, |r| r.total.max(0) as u64);
        let columns = [
            ("kind", "What", CellKind::Text),
            ("reference", "Reference", CellKind::Mono),
            ("account", "Provider and account", CellKind::Mono),
            ("tries", "Tries", CellKind::Number),
            ("error", "Why it is open", CellKind::Text),
            ("since", "Since", CellKind::Time),
        ];
        let rows = open.into_iter().map(removal_row).collect();
        let noun = Noun::new("removal", "removals");
        let mut body = PanelBody::new(Primitive::DataTable(table(&columns, rows, Some(total), noun)));
        body.foot = Some(REMOVALS_NOTE.to_owned());
        Ok(body)
    }

    /// The actions of this page; `None` for one of another page.
    pub(super) async fn charges_action(&self, req: &InvokeCall) -> Result<Option<InvokeOutcome>, Error> {
        let action = req.action.as_str();
        let known = [
            LOOK_AGAIN,
            CANCEL,
            END,
            TAKE_WORD,
            refunds_page::END_REFUND,
            pages_page::SETTLE,
            GIVE_UP,
        ];
        if !known.contains(&action) {
            return Ok(None);
        }
        let item = req.item.as_deref().unwrap_or_default();
        if action == GIVE_UP {
            return self.give_up(item, req).await.map(Some);
        }
        if action == pages_page::SETTLE {
            return self.settle_page(item, req).await.map(Some);
        }
        if action == refunds_page::END_REFUND {
            return self.end_refund(item, req).await.map(Some);
        }
        let (id, seen) = item
            .split_once('/')
            .ok_or_else(|| Error::invalid("payments: this action needs a charge"))?;
        let changed = || unchanged("Nothing was done: the charge changed meanwhile. Look at it again");
        Ok(Some(match action {
            LOOK_AGAIN if self.charging.look_again(id).await? => done("It is looked up at the provider now".to_owned()),
            LOOK_AGAIN => changed(),
            CANCEL => match self.charging.cancel_seen(id, seen, &req.operator).await? {
                None => changed(),
                Some(charge) if charge.state == paymentsapi::ChargeState::Cancelled => {
                    done("The charge is cancelled".to_owned())
                }
                Some(_) => done(
                    "The provider is asked to cancel it. Until it confirms, the charge can still be paid".to_owned(),
                ),
            },
            TAKE_WORD => match self.charging.take_word(id, seen, &req.operator, reason(req)?).await? {
                ByHand::Done => done("The charge ended as paid".to_owned()),
                ByHand::Changed => changed(),
                ByHand::NotNow(why) => unchanged(format!("Nothing was done. {why}")),
            },
            _ => match self.charging.end_by_hand(id, seen, &req.operator, reason(req)?).await? {
                ByHand::Done => done("The charge ended as not made".to_owned()),
                ByHand::Changed => changed(),
                ByHand::NotNow(why) => unchanged(format!("Nothing was done. {why}")),
            },
        }))
    }

    async fn give_up(&self, id: &str, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        Ok(
            match given_up::give_up(&self.registry.pool, id, &req.operator, reason(req)?).await? {
                GivenUp::Done(kind, Some(saving)) if kind == "lost_customer" => done(format!(
                    "Given up. A customer may remain at the provider: look there for the one with the metadata \
                     payments_saving = {saving}"
                )),
                GivenUp::Done(kind, Some(reference)) => done(format!(
                    "Given up. The {kind} {reference} may remain at the provider: remove it there by hand"
                )),
                GivenUp::Done(kind, None) => done(format!("Given up. The provider never named this {kind}")),
                GivenUp::HeldUp(first) => unchanged(format!("Nothing was given up: {first} has to end first")),
                GivenUp::NotOpen => unchanged("This removal is not open any more"),
            },
        )
    }
}

#[cfg(test)]
#[path = "admin_charges_tests.rs"]
mod tests;
