//! The provider of the admin, and its page Loyalty points of the Shop section: the settings, and the form that changes
//! them. The page opens also when the stored settings make no sense, and saving the form repairs them. The points of one
//! person are in `admin_person`.

use std::collections::BTreeMap;

use async_trait::async_trait;
use controlplane::{
    encode_field, ActionDecl, ActionPoint, Align, Banner, Cell, CellKind, Column, ContributionDecl, DataTable,
    Emphasis, Field, FieldKind, FieldValue, FormSpec, InvokeCall, InvokeOutcome, Layout, Manifest, NavEntry,
    NavSection, Noun, PageDecl, PageInfo, PanelBody, PanelQuery, Point, PrepareCall, Primitive, PropertyList, Provider,
    ReasonReq, Role, Row, SearchHit, SearchQuery, Then, Tone, DEFAULT_PANEL_DEADLINE_MS,
};
use loyaltyapi::{Level, LevelName};
use opsapi::Error;
use sqlx::PgPool;

use crate::admin_person::{self, CORRECT, MOVEMENTS, STANDING};
use crate::reading::unavailable;
use crate::settings::{self, Settings, Stored, MAX_DAYS, MAX_LEVELS, MAX_NAME_CHARS, MAX_RATE};

pub(crate) const MODULE: &str = "loyalty";
const PAGE: &str = "loyalty-points";
const TITLE: &str = "Loyalty points";
pub(crate) const SETTINGS: &str = "points.settings";
pub(crate) const LEVELS: &str = "points.levels";
pub(crate) const CHANGE: &str = "change-loyalty-settings";

pub(crate) const FIELD_ENABLED: &str = "enabled";
pub(crate) const FIELD_DAYS: &str = "days_after_delivery";
pub(crate) const FIELD_LEVELS: &str = "levels";

const WHAT_A_CHANGE_MEANS: &str = "A change counts for later orders: an order keeps the rate it was paid at and, once \
    delivered, its day. A person's level is worked out by the new levels at once. Switched off, nothing new is earned \
    and customers see nothing; what was earned stays, and deliveries and refunds of earlier orders are still followed.";
const NOT_READ_YET: &str =
    "Points cannot be switched on yet: loyalty.order-paid.v1 has not read all paid orders of the \
    past, and those it reads afterwards would earn points. Try again in a moment. When the subscription is paused, \
    resume it on the page Event plane.";
const STOPPED: &str =
    "Paid and delivered orders are not followed until the settings are saved again. A subscription of \
    loyalty that was paused by then has to be resumed on the page Event plane.";
const REPAIR_SWITCHED_OFF: &str =
    "Save the settings switched off first: with the stored ones no paid order can be read.";

pub(crate) struct LoyaltyAdmin {
    pub(crate) pool: PgPool,
}

pub(crate) fn text(kind: CellKind, value: impl Into<String>) -> Cell {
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

pub(crate) fn badge(value: &str, tone: Option<Tone>) -> Cell {
    Cell {
        tone,
        ..text(CellKind::Badge, value)
    }
}

fn days_text(days: i64) -> String {
    match days {
        0 => "at once after the delivery".to_owned(),
        1 => "after the day of the delivery and 1 more day".to_owned(),
        n => format!("after the day of the delivery and {n} more days"),
    }
}

fn settings_list(stored: &Stored, settings: Result<Settings, serde_json::Error>) -> PanelBody {
    let mut items = Vec::new();
    let mut banner = None;
    match &settings {
        Ok(settings) => {
            let state = match settings.enabled {
                true => badge("on", Some(Tone::Ok)),
                false => badge("off", None),
            };
            items.push(("Points".to_owned(), state));
            let days = text(CellKind::Text, days_text(settings.days_after_delivery));
            items.push(("Usable".to_owned(), days));
            if !settings.enabled && !stored.orders_read {
                banner = Some((Tone::Warn, NOT_READ_YET.to_owned()));
            }
        }
        Err(why) => {
            items.push(("Points".to_owned(), badge("broken", Some(Tone::Err))));
            banner = Some((
                Tone::Err,
                format!("The stored settings make no sense: {why}. {STOPPED}"),
            ));
        }
    }
    let read = match stored.orders_read {
        true => badge("all read", Some(Tone::Ok)),
        false => badge("some not read yet", Some(Tone::Warn)),
    };
    items.push(("Paid orders".to_owned(), read));
    let changed = match (&stored.updated_at, &stored.updated_by) {
        (Some(at), Some(by)) => Cell {
            more: vec![text(CellKind::Text, by.clone())],
            ..text(CellKind::Time, at.clone())
        },
        _ => text(CellKind::Dim, "never"),
    };
    items.push(("Changed (UTC)".to_owned(), changed));
    let mut body = PanelBody::new(Primitive::PropertyList(PropertyList {
        items,
        columns: 1,
        item: None,
        code: None,
    }));
    body.banner = banner.map(|(tone, text)| Banner { tone, text });
    body.foot = Some(WHAT_A_CHANGE_MEANS.to_owned());
    body
}

fn levels_table(levels: Vec<Level>) -> PanelBody {
    let column = |key: &str, label: &str, align: Align| Column {
        key: key.to_owned(),
        label: label.to_owned(),
        kind: CellKind::Text,
        sortable: false,
        align,
        sorted: None,
        wrap: false,
    };
    let row = |level: Level| Row {
        entity: None,
        cells: vec![
            text(CellKind::Text, level.name.pl),
            text(CellKind::Text, level.name.en),
            text(CellKind::Text, level.from_points.to_string()),
            text(CellKind::Text, level.points_per_100_zl.to_string()),
        ],
        highlight: false,
        item: None,
        actions: Vec::new(),
    };
    let size = levels.len() as u32;
    let mut body = PanelBody::new(Primitive::DataTable(DataTable {
        columns: vec![
            column("pl", "Name in Polish", Align::Left),
            column("en", "Name in English", Align::Left),
            column("from", "From points in 12 months", Align::Right),
            column("rate", "Points for 100 zł", Align::Right),
        ],
        rows: levels.into_iter().map(row).collect(),
        page: PageInfo {
            next_cursor: None,
            size,
            total: None,
        },
        filters: Vec::new(),
        search_placeholder: None,
        selectable: false,
        list_columns_for: None,
        list_columns_at: 0,
        item_noun: Some(Noun::new("level", "levels")),
    }));
    body.note = Some("The level a person has when they pay decides the rate of the order.".to_owned());
    body
}

fn level_line(level: &Level) -> String {
    let Level {
        name,
        from_points,
        points_per_100_zl,
    } = level;
    format!("{} | {} | {from_points} | {points_per_100_zl}", name.pl, name.en)
}

/// The levels of the form, one in a line as [`level_line`] writes it.
fn levels_of(entered: &str) -> Result<Vec<Level>, String> {
    let lines = entered.lines().map(str::trim).filter(|line| !line.is_empty());
    lines
        .enumerate()
        .map(|(at, line)| {
            let parts: Vec<&str> = line.split('|').map(str::trim).collect();
            let [pl, en, from, rate] = parts[..] else {
                return Err(format!("level {} does not have four parts divided by |", at + 1));
            };
            let number = |what: &str, raw: &str| {
                raw.parse::<i64>()
                    .map_err(|_| format!("level {}: the {what} must be a whole number", at + 1))
            };
            Ok(Level {
                name: LevelName {
                    pl: pl.to_owned(),
                    en: en.to_owned(),
                },
                from_points: number("points from which it starts", from)?,
                points_per_100_zl: number("rate", rate)?,
            })
        })
        .collect()
}

fn form(settings: &Settings, version: i64) -> FormSpec {
    let field = |key: &str, label: &str, kind: FieldKind, value: FieldValue, help: String| Field {
        key: key.to_owned(),
        label: label.to_owned(),
        required: kind != FieldKind::Bool,
        help: Some(help),
        default: Some(encode_field(&kind, &value)),
        mono: kind == FieldKind::Text,
        kind,
        readonly: false,
        placeholder: None,
    };
    let levels: Vec<String> = settings.levels.iter().map(level_line).collect();
    FormSpec {
        fields: vec![
            field(
                FIELD_ENABLED,
                "Points are on",
                FieldKind::Bool,
                FieldValue::Bool(settings.enabled),
                "Can be switched on once all paid orders of the past are read, so that they earn nothing.".to_owned(),
            ),
            field(
                FIELD_DAYS,
                "Days after the delivery",
                FieldKind::Int,
                FieldValue::Int(settings.days_after_delivery),
                format!(
                    "How long the points of an order wait, 0 to {MAX_DAYS}; 0 means at once. Not fewer than the return \
                     window of shipping (SHIPPING_RETURN_DAYS, 30 unless set), else points can be used for goods \
                     that then come back."
                ),
            ),
            field(
                FIELD_LEVELS,
                "Levels",
                FieldKind::Text,
                FieldValue::Text(levels.join("\n")),
                format!(
                    "One in a line: name in Polish | name in English | points in 12 months it starts from | points \
                     for 100 zł. Rising, the first from 0, at most {MAX_LEVELS} levels, names up to {MAX_NAME_CHARS} \
                     characters, 0 to {MAX_RATE} points for 100 zł."
                ),
            ),
        ],
        hidden: BTreeMap::new(),
        submit_label: "Save settings".to_owned(),
        note: Some(WHAT_A_CHANGE_MEANS.to_owned()),
        revision: Some(version.max(0) as u64),
        title: None,
        modes: Vec::new(),
        reason: ReasonReq::None,
        reason_label: None,
        reason_hint: None,
    }
}

/// The submitted settings, or what is wrong with each field.
fn entered(input: &BTreeMap<String, String>) -> Result<Settings, BTreeMap<String, String>> {
    let mut errors = BTreeMap::new();
    let mut wrong = |field: &str, why: String| {
        errors.insert(field.to_owned(), why);
    };
    let raw = |key: &str| input.get(key).map_or("", |v| v.trim());
    let mut settings = Settings {
        enabled: raw(FIELD_ENABLED) == "true",
        days_after_delivery: 0,
        levels: Vec::new(),
    };
    if !matches!(raw(FIELD_ENABLED), "" | "true" | "false") {
        wrong(FIELD_ENABLED, "must be true or false".to_owned());
    }
    settings.days_after_delivery = raw(FIELD_DAYS).parse().unwrap_or(-1);
    if settings.check_days().is_err() {
        wrong(FIELD_DAYS, format!("must be a whole number from 0 to {MAX_DAYS}"));
    }
    match levels_of(raw(FIELD_LEVELS)) {
        Ok(levels) => {
            settings.levels = levels;
            if let Err(why) = settings.check_levels() {
                wrong(FIELD_LEVELS, why);
            }
        }
        Err(why) => wrong(FIELD_LEVELS, why),
    }
    match errors.is_empty() {
        true => Ok(settings),
        false => Err(errors),
    }
}

impl LoyaltyAdmin {
    pub(crate) fn new(pool: PgPool) -> LoyaltyAdmin {
        LoyaltyAdmin { pool }
    }

    async fn stored(&self) -> Result<Stored, Error> {
        settings::stored(&self.pool).await.map_err(unavailable)
    }

    async fn save(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = req.expected_revision.and_then(|r| i64::try_from(r).ok());
        let seen = seen.ok_or_else(|| Error::invalid("loyalty: the form carries no revision"))?;
        let settings = match entered(&req.input) {
            Ok(settings) => settings,
            Err(errors) => return Ok(InvokeOutcome::FieldErrors(errors)),
        };
        let stored = self.stored().await?;
        let conflict = |now: &Stored| InvokeOutcome::Conflict {
            current_revision: now.version.max(0) as u64,
        };
        if stored.version != seen {
            return Ok(conflict(&stored));
        }
        // Broken settings that were on are what keeps the orders from being read, so they are repaired without waiting.
        if settings.enabled && !stored.readable().enabled && !stored.orders_read {
            let why = match settings::parse(stored.value.as_deref()) {
                Ok(_) => NOT_READ_YET,
                Err(_) => REPAIR_SWITCHED_OFF,
            };
            let errors = BTreeMap::from([(FIELD_ENABLED.to_owned(), why.to_owned())]);
            return Ok(InvokeOutcome::FieldErrors(errors));
        }
        let saved = settings::save(&self.pool, &settings, seen, &req.operator).await;
        if !saved.map_err(unavailable)? {
            return Ok(conflict(&self.stored().await?));
        }
        let state = if settings.enabled { "on" } else { "off" };
        Ok(InvokeOutcome::Ok {
            message: format!("Settings saved, points are {state}. They count for later orders."),
            reveal: None,
            redirect: None,
        })
    }
}

fn manifest() -> Manifest {
    let contribution = |id: &str, order: i32, title: &str| ContributionDecl {
        id: id.to_owned(),
        point: Point::Page(PAGE.to_owned()),
        order,
        title: title.to_owned(),
        icon: String::new(),
        min_role: Role::Viewer,
        cache_ttl_s: None,
        deadline_ms: DEFAULT_PANEL_DEADLINE_MS,
        readonly: None,
    };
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
            order: 33,
            page: PAGE.to_owned(),
            counter: None,
        }],
        pages: vec![PageDecl {
            id: PAGE.to_owned(),
            title: TITLE.to_owned(),
            subtitle: "What customers earn for paid orders, when they can use them, and the levels.".to_owned(),
            head_actions: Vec::new(),
            tiles: Vec::new(),
            layout: Layout::Stack(vec![SETTINGS.to_owned(), LEVELS.to_owned()]),
            params: Vec::new(),
        }],
        entity_kinds: Vec::new(),
        contributions: [
            contribution(SETTINGS, 0, "Settings"),
            contribution(LEVELS, 10, "Levels"),
        ]
        .into_iter()
        .chain(admin_person::contributions())
        .collect(),
        actions: vec![
            admin_person::action(),
            ActionDecl {
                id: CHANGE.to_owned(),
                point: ActionPoint::PanelTool(SETTINGS.to_owned()),
                label: "Change settings…".to_owned(),
                icon: "edit".to_owned(),
                order: 0,
                danger: false,
                multi: false,
                min_role: Role::Operator,
                then: Then::Form(form(&Settings::start(), 0)),
                implemented: true,
                emphasis: Emphasis::Default,
                trailing_icon: false,
                icon_only: false,
                when_empty: false,
                prepare: true,
            },
        ],
        search: Vec::new(),
        writes: true,
    }
}

#[async_trait]
impl Provider for LoyaltyAdmin {
    fn manifest(&self) -> Manifest {
        manifest()
    }

    async fn panel(&self, req: PanelQuery) -> Result<PanelBody, Error> {
        match req.contribution.as_str() {
            STANDING => return self.person_standing(&req).await,
            MOVEMENTS => return self.person_movements(&req).await,
            _ => {}
        }
        let known = [SETTINGS, LEVELS].contains(&req.contribution.as_str());
        if !known {
            return Err(Error::not_found(format!(
                "{MODULE} has no contribution {:?}",
                req.contribution
            )));
        }
        let stored = self.stored().await?;
        let settings = settings::parse(stored.value.as_deref());
        if req.contribution == SETTINGS {
            return Ok(settings_list(&stored, settings));
        }
        Ok(match settings {
            Ok(settings) => levels_table(settings.levels),
            Err(_) => PanelBody::new(Primitive::Empty {
                title: "No levels hold now".to_owned(),
                detail: "The stored settings make no sense. Change settings shows what can be read of them.".to_owned(),
            }),
        })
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
            CORRECT => self.correct(&req).await,
            other => Err(Error::not_found(format!("{MODULE} has no action {other:?}"))),
        }
    }

    async fn prepare(&self, req: PrepareCall) -> Result<Then, Error> {
        match req.action.as_str() {
            CHANGE => {
                let stored = self.stored().await?;
                Ok(Then::Form(form(&stored.readable(), stored.version)))
            }
            CORRECT => self.correction_form(req.entity.as_ref()).await,
            other => Err(Error::not_found(format!("{MODULE} prepares no action {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "admin_tests.rs"]
mod tests;
