//! The control-plane page of the schedules, to be read only, and the time zone their days are of.

use controlplane::{Cell, CellKind, DataTable, Noun, Row as TableRow};
use serde::Deserialize;

use super::charges_page::{or_dash, table, text, with};
use super::*;
use crate::schedules::DEFAULT_ZONE;

const PAGE: &str = "payment-schedules";
pub(crate) const SCHEDULES: &str = "schedules.table";
pub(crate) const ZONE: &str = "schedules.zone";
pub(crate) const SET_ZONE: &str = "set-schedule-zone";
pub(crate) const FIELD_ZONE: &str = "zone";

const LIST_CAP: i64 = 100;

const NOTE: &str = "First the active ones whose method cannot be charged, then by the next date. A paused or an ended one is among the newest or is \
                    found by the search. A schedule only tells the module that keeps it that a period is due; it charges nothing. It is changed \
                    where it was made.";
const ZONE_HELP: &str =
    "A name as Europe/Warsaw or UTC. A period is due when its day begins there. The dates stay the same days when the \
                         zone is changed.";

/// The schedules to show, `$2` at most: all that match `$1` when there is one.
const LIST_SQL: &str = "\
WITH parts AS ( \
  (SELECT id FROM payments.schedules WHERE $1::text IS NULL AND state = 'active' \
      AND payments.method_refused(user_id, method_id) IS NOT NULL ORDER BY next_day LIMIT $2) \
  UNION ALL \
  (SELECT id FROM payments.schedules WHERE $1::text IS NULL AND state = 'active' ORDER BY next_day LIMIT $2) \
  UNION ALL \
  (SELECT id FROM payments.schedules WHERE $1::text IS NULL ORDER BY created_at DESC LIMIT $2) \
  UNION ALL \
  (SELECT id FROM payments.schedules WHERE $1::text IS NOT NULL AND $1 IN (id, reference, user_id, method_id) \
    ORDER BY created_at DESC LIMIT $2) \
), shown AS (SELECT DISTINCT id FROM parts) \
SELECT (to_jsonb(s) || jsonb_build_object( \
         'refused', r.refused, 'brand', m.brand, 'last_four', m.last_four, \
         'made', to_char(s.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI')))::text \
  FROM shown JOIN payments.schedules s USING (id) LEFT JOIN payments.methods m ON m.id = s.method_id \
  CROSS JOIN LATERAL (SELECT payments.method_refused(s.user_id, s.method_id) AS refused) r \
 ORDER BY s.state = 'active' AND r.refused IS NOT NULL DESC, s.state = 'active' DESC, s.next_day, s.id LIMIT $2";

#[derive(Deserialize)]
struct Shown {
    id: String,
    caller: String,
    reference: String,
    user_id: String,
    method_id: String,
    interval_unit: String,
    interval_count: i32,
    next_day: String,
    period: i64,
    told_day: Option<String>,
    skipped: i64,
    state: String,
    refused: Option<String>,
    brand: Option<String>,
    last_four: Option<String>,
    made: String,
}

fn schedule_row(schedule: Shown) -> TableRow {
    let lost = schedule.state == "active" && schedule.refused.is_some();
    let tone = match schedule.state.as_str() {
        _ if lost => Tone::Err,
        "active" => Tone::Ok,
        _ => Tone::Info,
    };
    let method = match (schedule.brand, schedule.last_four) {
        (Some(brand), Some(last_four)) => format!("{brand} {last_four}"),
        _ => "removed".to_owned(),
    };
    let usable = match schedule.refused.as_deref() {
        None => "can be charged",
        Some("method_expired") => "has run out",
        Some(_) => "was removed",
    };
    let every = match schedule.interval_count {
        1 => format!("every {}", schedule.interval_unit),
        count => format!("every {count} {}s", schedule.interval_unit),
    };
    TableRow {
        entity: None,
        highlight: lost,
        item: None,
        actions: Vec::new(),
        cells: vec![
            with(
                text(CellKind::Mono, format!("{} {}", schedule.caller, schedule.reference)),
                vec![text(CellKind::MonoMuted, schedule.id)],
            ),
            Cell {
                tone: Some(tone),
                ..text(CellKind::Badge, schedule.state.clone())
            },
            text(CellKind::Text, every),
            or_dash(
                CellKind::Mono,
                (schedule.state == "active").then_some(schedule.next_day),
            ),
            text(CellKind::Number, schedule.period.to_string()),
            or_dash(CellKind::Mono, schedule.told_day),
            text(CellKind::Number, schedule.skipped.to_string()),
            with(
                text(CellKind::Text, format!("{method}, {usable}")),
                vec![text(CellKind::MonoMuted, schedule.method_id)],
            ),
            text(CellKind::Mono, schedule.user_id),
            text(CellKind::Time, schedule.made),
        ],
    }
}

pub(super) fn entry() -> NavEntry {
    NavEntry {
        section: SECTION.to_owned(),
        id: PAGE.to_owned(),
        label: "Schedules".to_owned(),
        icon: "coins".to_owned(),
        order: 49,
        page: PAGE.to_owned(),
        counter: None,
    }
}

pub(super) fn page() -> PageDecl {
    PageDecl {
        id: PAGE.to_owned(),
        title: "Payment schedules".to_owned(),
        subtitle: "When other modules are told that a period is due, to charge a saved payment method.".to_owned(),
        head_actions: Vec::new(),
        tiles: Vec::new(),
        layout: Layout::Stack(vec![SCHEDULES.to_owned(), ZONE.to_owned()]),
        params: Vec::new(),
    }
}

pub(super) fn contributions() -> [ContributionDecl; 2] {
    [(SCHEDULES, 0, "Schedules"), (ZONE, 1, "Time zone")].map(|(id, order, title)| ContributionDecl {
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

impl PaymentsAdmin {
    /// The panels of this page; `None` for one of another page.
    pub(super) async fn schedules_panel(&self, req: &PanelQuery) -> Result<Option<PanelBody>, Error> {
        match req.contribution.as_str() {
            SCHEDULES => self.schedules_table(req).await.map(Some),
            ZONE => self.zone_panel().await.map(Some),
            _ => Ok(None),
        }
    }

    async fn schedules_table(&self, req: &PanelQuery) -> Result<PanelBody, Error> {
        let search = req.search.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let rows: Vec<String> = sqlx::query_scalar(LIST_SQL)
            .bind(search)
            .bind(LIST_CAP)
            .fetch_all(&self.registry.pool)
            .await
            .map_err(internal)?;
        let rows: Result<Vec<Shown>, _> = rows.iter().map(|row| serde_json::from_str(row)).collect();
        let columns = [
            ("schedule", "Schedule", CellKind::Mono),
            ("state", "State", CellKind::Badge),
            ("every", "Rhythm", CellKind::Text),
            ("next", "Next date", CellKind::Mono),
            ("period", "Next period", CellKind::Number),
            ("told", "Last told", CellKind::Mono),
            ("skipped", "Skipped", CellKind::Number),
            ("method", "Method", CellKind::Text),
            ("person", "Person", CellKind::Mono),
            ("made", "Made", CellKind::Time),
        ];
        let rows = rows.map_err(internal)?.into_iter().map(schedule_row).collect();
        let mut body = PanelBody::new(Primitive::DataTable(DataTable {
            search_placeholder: Some("Whole schedule id, reference, person or method".to_owned()),
            ..table(&columns, rows, None, Noun::new("schedule", "schedules"))
        }));
        body.foot = Some(NOTE.to_owned());
        Ok(body)
    }

    async fn zone_panel(&self) -> Result<PanelBody, Error> {
        let setting = load_setting(&self.registry.pool, &self.registry.zone_setting)
            .await
            .map_err(internal)?;
        let zone = setting.as_ref().and_then(|s| s.value.as_str()).unwrap_or(DEFAULT_ZONE);
        let field = Field {
            key: FIELD_ZONE.to_owned(),
            label: "Time zone of the days".to_owned(),
            kind: FieldKind::String,
            required: true,
            help: None,
            default: Some(zone.to_owned()),
            readonly: false,
            mono: true,
            placeholder: Some(DEFAULT_ZONE.to_owned()),
        };
        let seen = revision(setting.as_ref().map(|s| s.version));
        let mut body = PanelBody::new(Primitive::Form(form(vec![field], ZONE_HELP, seen)));
        body.meta = setting.map(|s| format!("changed by {}", s.updated_by));
        Ok(body)
    }

    pub(super) async fn set_zone(&self, req: &InvokeCall) -> Result<InvokeOutcome, Error> {
        let seen = seen_version(req)?;
        let zone = req.input.get(FIELD_ZONE).map_or("", |v| v.trim());
        let (pool, name) = (&self.registry.pool, &self.registry.zone_setting);
        let known: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)")
            .bind(zone)
            .fetch_one(pool)
            .await
            .map_err(internal)?;
        if !known {
            return Ok(field_error(FIELD_ZONE, "The database knows no time zone of this name"));
        }
        if save_setting(pool, name, &json!(zone), seen, &req.operator)
            .await
            .map_err(internal)?
        {
            return Ok(done(format!("The days of the schedules are those of {zone}")));
        }
        let now = load_setting(pool, name).await.map_err(internal)?;
        Ok(InvokeOutcome::Conflict {
            current_revision: revision(now.map(|s| s.version)),
        })
    }
}

#[cfg(test)]
#[path = "admin_schedules_tests.rs"]
mod tests;
