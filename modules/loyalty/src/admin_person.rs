//! The Points tab of a user's page in the admin: how the person stands, every movement, and the correction.

use std::collections::BTreeMap;

use controlplane::{
    order, ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ContributionDecl, DataTable, Emphasis,
    EntityRef, Field, FieldKind, FormSpec, InvokeCall, InvokeOutcome, Link, Noun, PageInfo, PanelBody, PanelQuery,
    Point, Primitive, PropertyList, ReasonReq, Role, Row, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use opsapi::Error;

use crate::admin::{badge, text, LoyaltyAdmin};
use crate::corrections::{self, Correction, Entry, Outcome, MAX_POINTS, MAX_REASON_CHARS};
use crate::reading::{self, Person};
use crate::settings;

/// The entity kind of a person; `accounts` declares it.
const KIND: &str = "user";
/// The entity kind of an order; `store` declares it.
const ORDER_KIND: &str = "order";
const TAB: &str = "points";
pub(crate) const STANDING: &str = "points.person";
pub(crate) const MOVEMENTS: &str = "points.movements";
pub(crate) const CORRECT: &str = "correct-points";

pub(crate) const FIELD_POINTS: &str = "points";
pub(crate) const FIELD_REASON: &str = "reason";
const FIELD_REQUEST_ID: &str = "request_id";

pub(crate) const PAGE_SIZE: i64 = 50;

const DELETED: &str = "This account was deleted, and its points with it. Nothing can be added to it.";
const NEVER: &str = "none, this person never had points";
const OFF: &str = "Points are switched off, so the person sees none of this. Corrections are kept all the same.";
const WHAT_A_CORRECTION_IS: &str =
    "A correction can be used at once and does not count towards a level. The person sees it \
    in the history, without the reason. It cannot be changed: a wrong one is put right by another one.";

fn person_of(entity: Option<&EntityRef>) -> Result<&str, Error> {
    match entity {
        Some(entity) if entity.kind == KIND => Ok(&entity.id),
        _ => Err(Error::invalid("loyalty: this needs a user")),
    }
}

/// What the operator reads before taking points.
fn below_zero(balance: i64) -> String {
    let how = match balance {
        1.. => format!("Taking more than {balance}"),
        _ => "Taking any".to_owned(),
    };
    format!("{how} leaves the balance below zero, and nothing can be spent until it is above zero again.")
}

fn standing(person: Person) -> PanelBody {
    if person.deleted {
        return PanelBody::new(Primitive::Empty {
            title: "Account deleted".to_owned(),
            detail: DELETED.to_owned(),
        });
    }
    let settings = settings::parse(person.settings.as_deref());
    let balance = Cell {
        tone: (person.balance < 0).then_some(Tone::Err),
        ..text(CellKind::Strong, person.balance.to_string())
    };
    let mut waiting = person.waiting.iter().map(|w| match &w.usable_from {
        Some(day) => text(CellKind::Text, format!("{} until {day}", w.points)),
        None => text(CellKind::Text, format!("{} until the delivery", w.points)),
    });
    let waiting = match waiting.next() {
        Some(first) => Cell {
            more: waiting.collect(),
            ..first
        },
        None => text(CellKind::Dim, "none"),
    };
    let level = match &settings {
        Ok(settings) => {
            let name = &settings.level(person.year_points).name;
            text(CellKind::Text, format!("{} / {}", name.pl, name.en))
        }
        Err(_) => badge("the stored settings make no sense", Some(Tone::Err)),
    };
    let movements = match person.movements {
        0 => text(CellKind::Dim, NEVER),
        n => text(CellKind::Text, n.to_string()),
    };
    let items = [
        ("Balance", balance),
        ("Waiting (UTC days)", waiting),
        ("Level", level),
        (
            "Earned in 12 months",
            text(CellKind::Text, person.year_points.to_string()),
        ),
        ("Movements", movements),
    ];
    let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
        items: items.map(|(label, cell)| (label.to_owned(), cell)).into(),
        columns: 1,
        item: None,
        code: None,
    }));
    body.banner = settings.is_ok_and(|s| !s.enabled).then(|| Banner {
        tone: Tone::Info,
        text: OFF.to_owned(),
    });
    body
}

fn kind_label(kind: &str) -> &str {
    match kind {
        "earned" => "earned",
        "taken_back" => "taken back",
        "given_back" => "given back",
        "correction" => "correction",
        "spent" => "spent",
        "spending_returned" => "spending returned",
        other => other,
    }
}

fn movement_row(entry: Entry) -> Row {
    let or_none = |kind, value: Option<String>| value.map_or(text(CellKind::Dim, "—"), |v| text(kind, v));
    let order = Cell {
        link: entry.order_id.clone().map(|id| {
            Link::Entity(EntityRef {
                kind: ORDER_KIND.to_owned(),
                id,
            })
        }),
        ..or_none(CellKind::Mono, entry.order_id)
    };
    Row {
        entity: None,
        cells: vec![
            text(CellKind::Time, entry.at),
            text(CellKind::Label, kind_label(&entry.kind)),
            text(CellKind::Number, format!("{:+}", entry.points)),
            order,
            or_none(CellKind::Text, entry.reason),
            or_none(CellKind::Text, entry.made_by),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    }
}

fn movements_table(mut entries: Vec<Entry>) -> PanelBody {
    let column = |key: &str, label: &str, kind: CellKind| Column {
        key: key.to_owned(),
        label: label.to_owned(),
        kind,
        sortable: false,
        align: if kind == CellKind::Number {
            Align::Right
        } else {
            Align::Left
        },
        sorted: None,
        wrap: key == FIELD_REASON,
    };
    let more = entries.len() as i64 > PAGE_SIZE;
    entries.truncate(PAGE_SIZE as usize);
    PanelBody::new(Primitive::DataTable(DataTable {
        columns: vec![
            column("at", "When (UTC)", CellKind::Time),
            column("kind", "Kind", CellKind::Label),
            column("points", "Points", CellKind::Number),
            column("order", "Order", CellKind::Mono),
            column(FIELD_REASON, "Reason", CellKind::Text),
            column("by", "Made by", CellKind::Text),
        ],
        page: PageInfo {
            next_cursor: entries.last().filter(|_| more).map(|last| last.id.to_string()),
            size: entries.len() as u32,
            total: None,
        },
        rows: entries.into_iter().map(movement_row).collect(),
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("movement", "movements")),
    }))
}

/// The form for a person with `balance` points and `movements` movements.
fn form(balance: i64, movements: i64) -> FormSpec {
    let field = |key: &str, label: &str, kind: FieldKind, help: Option<String>| Field {
        key: key.to_owned(),
        label: label.to_owned(),
        required: kind != FieldKind::RequestId,
        readonly: kind == FieldKind::RequestId,
        kind,
        help,
        default: None,
        mono: false,
        placeholder: None,
    };
    FormSpec {
        fields: vec![
            field(
                FIELD_POINTS,
                "Points",
                FieldKind::Int,
                Some(format!(
                    "Whole points to add, or with a minus to take. The balance is {balance}. {}",
                    below_zero(balance)
                )),
            ),
            field(
                FIELD_REASON,
                "Reason",
                FieldKind::Text,
                Some(format!(
                    "For the operators, up to {MAX_REASON_CHARS} characters; the person does not see it."
                )),
            ),
            field(FIELD_REQUEST_ID, "Request id", FieldKind::RequestId, None),
        ],
        hidden: BTreeMap::new(),
        submit_label: "Correct points".to_owned(),
        note: Some(WHAT_A_CORRECTION_IS.to_owned()),
        revision: Some(movements.max(0) as u64),
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// The points and the reason of the form, or what is wrong with each field.
fn entered(input: &BTreeMap<String, String>) -> Result<(i64, &str), BTreeMap<String, String>> {
    let raw = |key: &str| input.get(key).map_or("", |v| v.trim());
    let mut errors = BTreeMap::new();
    let points = raw(FIELD_POINTS).parse::<i64>().unwrap_or(0);
    if points == 0 || !(-MAX_POINTS..=MAX_POINTS).contains(&points) {
        let why = format!("must be a whole number from -{MAX_POINTS} to {MAX_POINTS}, and not 0");
        errors.insert(FIELD_POINTS.to_owned(), why);
    }
    let reason = raw(FIELD_REASON);
    if reason.is_empty() || reason.contains('\0') || reason.chars().count() > MAX_REASON_CHARS {
        let why = format!("must be given, in at most {MAX_REASON_CHARS} characters");
        errors.insert(FIELD_REASON.to_owned(), why);
    }
    match errors.is_empty() {
        true => Ok((points, reason)),
        false => Err(errors),
    }
}

pub(crate) fn contributions() -> Vec<ContributionDecl> {
    let contribution = |id: &str, order: i32, title: &str| ContributionDecl {
        id: id.to_owned(),
        point: Point::EntityTab {
            kind: KIND.to_owned(),
            tab: TAB.to_owned(),
            tab_label: "Points".to_owned(),
            columns: 1,
            params: Vec::new(),
        },
        order,
        title: title.to_owned(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    };
    vec![
        contribution(STANDING, order::user_tab::LOYALTY, "Loyalty points"),
        contribution(MOVEMENTS, order::user_tab::LOYALTY + 1, "Movements"),
    ]
}

pub(crate) fn action() -> ActionDecl {
    ActionDecl {
        id: CORRECT.to_owned(),
        point: ActionPoint::PanelTool(STANDING.to_owned()),
        label: "Correct points…".to_owned(),
        icon: "edit".to_owned(),
        order: 0,
        danger: false,
        multi: false,
        min_role: Role::Operator,
        then: Then::Form(form(0, 0)),
        implemented: true,
        emphasis: Emphasis::Default,
        trailing_icon: false,
        icon_only: false,
        when_empty: false,
        prepare: true,
    }
}

impl LoyaltyAdmin {
    pub(crate) async fn person_standing(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let user = person_of(req.entity.as_ref())?;
        Ok(standing(reading::person(&self.pool, user).await?))
    }

    pub(crate) async fn person_movements(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let user = person_of(req.entity.as_ref())?;
        let before = reading::decode_cursor(req.cursor.as_deref().unwrap_or(""))?;
        let entries = corrections::entries(&self.pool, user, before, PAGE_SIZE + 1).await?;
        Ok(movements_table(entries))
    }

    pub(crate) async fn correction_form(&self, entity: Option<&EntityRef>) -> Result<Then, Error> {
        let person = reading::person(&self.pool, person_of(entity)?).await?;
        if person.deleted {
            return Err(Error::not_found(DELETED));
        }
        Ok(Then::Form(form(person.balance, person.movements)))
    }

    pub(crate) async fn correct(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let user_id = person_of(req.entity.as_ref())?;
        let seen = req.expected_revision.and_then(|r| i64::try_from(r).ok());
        let seen = seen.ok_or_else(|| Error::invalid("loyalty: the form carries no revision"))?;
        let request_id = req.request_id.as_deref().filter(|id| !id.is_empty());
        let request_id = request_id.ok_or_else(|| Error::invalid("loyalty: the form carries no request id"))?;
        let (points, reason) = match entered(&req.input) {
            Ok(entered) => entered,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        let correction = Correction {
            user_id,
            request_id,
            points,
            reason,
            made_by: &req.operator,
            seen,
        };
        let answer = corrections::correct(&self.pool, &correction).await?;
        let balance = answer.balance;
        match answer.outcome {
            Outcome::Made => Ok(InvokeOutcome::Ok {
                message: format!("Corrected by {points:+} points, the balance is {balance}."),
                reveal: None,
                redirect: None,
            }),
            Outcome::Repeated => Ok(InvokeOutcome::NoOp {
                message: format!("This correction by {points:+} points was made before, the balance is {balance}."),
            }),
            Outcome::KeyTaken => Err(Error::conflict(
                "this form has made a correction already, with other points or another reason; open it again",
            )),
            Outcome::Changed => Ok(InvokeOutcome::Conflict {
                current_revision: answer.movements.max(0) as u64,
            }),
            Outcome::Deleted => Err(Error::not_found(DELETED)),
        }
    }
}

#[cfg(test)]
#[path = "admin_person_tests.rs"]
mod tests;
