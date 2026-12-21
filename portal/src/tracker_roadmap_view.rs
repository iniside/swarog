//! The Roadmap tab's view model: one `listMilestones` answer as the list rows and the timeline strip.

use serde::Serialize;

use crate::gateway::tracker_roadmap_types::RoadmapRow;
use crate::gateway::tracker_types::MilestoneRow;
use crate::pages_history::{civil, days_from_civil, MONTHS};
use crate::tracker_pages::{encode_key, ProjectChrome};

/// The day number of a `YYYY-MM-DD` date; none for any other shape or a date that does not exist.
pub(crate) fn parse_day(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return None;
    }
    if !(year.bytes().chain(month.bytes()).chain(day.bytes())).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, month, day): (i64, u32, u32) = (year.parse().ok()?, month.parse().ok()?, day.parse().ok()?);
    if !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    (civil(days) == (year, month, day)).then_some(days)
}

fn iso(day: i64) -> String {
    let (year, month, day) = civil(day);
    format!("{year:04}-{month:02}-{day:02}")
}

/// "30 Nov" for a day number.
fn short(day: i64) -> String {
    let (_, month, day) = civil(day);
    format!("{day} {}", MONTHS[month as usize - 1])
}

fn days(count: i64) -> String {
    format!("{count} {}", if count == 1 { "day" } else { "days" })
}

/// "in 44 days", "3 days overdue" or "due today" for an open milestone due on day `due`; empty for none.
fn due_note(due: Option<i64>, today: i64) -> String {
    match due.map(|due| due - today) {
        Some(0) => "due today".to_string(),
        Some(left) if left > 0 => format!("in {}", days(left)),
        Some(late) => format!("{} overdue", days(-late)),
        None => String::new(),
    }
}

fn percent(done: i64, total: i64) -> i64 {
    if total > 0 {
        (done * 100 / total).clamp(0, 100)
    } else {
        0
    }
}

/// One milestone as the list row and the timeline card draw it.
#[derive(Serialize)]
pub(crate) struct MilestoneView {
    pub(crate) href: String,
    pub(crate) title: String,
    /// `YYYY-MM-DD`; empty for none.
    pub(crate) due: String,
    /// "in 44 days", "3 days overdue", "due today" or "closed"; empty when nothing is known.
    pub(crate) note: String,
    pub(crate) closed: bool,
    pub(crate) state_tone: &'static str,
    pub(crate) done: i64,
    pub(crate) total: i64,
    pub(crate) percent: i64,
    pub(crate) not_done: Vec<NotDone>,
    pub(crate) top: Vec<TopItem>,
}

#[derive(Serialize)]
pub(crate) struct NotDone {
    pub(crate) state: String,
    pub(crate) count: i64,
}

#[derive(Serialize)]
pub(crate) struct TopItem {
    pub(crate) href: String,
    pub(crate) key: String,
    pub(crate) priority: String,
    pub(crate) title: String,
}

pub(crate) fn milestone_view(chrome: &ProjectChrome, row: &MilestoneRow, today: i64) -> MilestoneView {
    let milestone = &row.milestone;
    let closed = milestone.state == "closed";
    let due = parse_day(&milestone.due_date);
    // The contract has no close time (`updated_at` moves with an edit of a closed milestone): "closed" says no date.
    let note = if closed {
        "closed".to_string()
    } else {
        due_note(due, today)
    };
    MilestoneView {
        href: format!("{}/roadmap/{}", chrome.base, encode_key(&milestone.id)),
        title: milestone.title.clone(),
        due: due.map(iso).unwrap_or_default(),
        note,
        closed,
        state_tone: if closed { "plain" } else { "info" },
        done: row.done,
        total: row.total,
        percent: percent(row.done, row.total),
        not_done: row
            .not_done
            .iter()
            .filter(|n| n.count > 0)
            .map(|n| NotDone {
                state: n.state.clone(),
                count: n.count,
            })
            .collect(),
        top: row
            .top
            .iter()
            .map(|item| TopItem {
                href: chrome.item_href(&item.key),
                key: item.key.clone(),
                priority: item.priority.clone(),
                title: item.title.clone(),
            })
            .collect(),
    }
}

/// A span of the timeline's header: a month or a quarter, as wide as its days.
#[derive(Serialize)]
pub(crate) struct Span {
    pub(crate) label: String,
    pub(crate) days: i64,
}

/// A milestone with a due date, placed on the strip.
#[derive(Serialize)]
pub(crate) struct Marker {
    pub(crate) href: String,
    pub(crate) title: String,
    pub(crate) closed: bool,
    /// The card sits left of its pin (the pin is in the right half of the strip).
    pub(crate) left_side: bool,
    pub(crate) left: String,
    pub(crate) top: i64,
    pub(crate) date: String,
    pub(crate) done: i64,
    pub(crate) total: i64,
}

/// A milestone with no due date, listed under the strip.
#[derive(Serialize)]
pub(crate) struct Unplaced {
    pub(crate) href: String,
    pub(crate) title: String,
    pub(crate) done: i64,
    pub(crate) total: i64,
}

#[derive(Serialize)]
pub(crate) struct Timeline {
    /// "Nov 2026 to Mar 2027".
    pub(crate) range: String,
    pub(crate) quarters: Vec<Span>,
    pub(crate) months: Vec<Span>,
    /// The `style` of the quarter row and of the month row and lanes: one `fr` column per span.
    pub(crate) quarter_columns: String,
    pub(crate) month_columns: String,
    pub(crate) today_left: String,
    pub(crate) today_label: String,
    pub(crate) markers: Vec<Marker>,
    pub(crate) unplaced: Vec<Unplaced>,
}

fn columns(spans: &[Span]) -> String {
    let widths: Vec<String> = spans.iter().map(|s| format!("{}fr", s.days)).collect();
    format!("grid-template-columns: {}", widths.join(" "))
}

fn percent_of(day: i64, start: i64, total: i64) -> String {
    format!("{:.1}", (day - start) as f64 * 100.0 / total as f64)
}

/// The vertical lanes cards cycle through, so neighbours in time do not cover each other.
const LANES: i64 = 3;

fn timeline(rows: &[&MilestoneRow], views: &[&MilestoneView], today: i64) -> Timeline {
    let mut dated: Vec<(i64, &MilestoneRow, &MilestoneView)> = Vec::new();
    let mut unplaced = Vec::new();
    for (row, view) in rows.iter().zip(views) {
        match parse_day(&row.milestone.due_date) {
            Some(day) => dated.push((day, row, view)),
            None => unplaced.push(Unplaced {
                href: view.href.clone(),
                title: view.title.clone(),
                done: view.done,
                total: view.total,
            }),
        }
    }
    dated.sort_by_key(|(day, _, _)| *day);
    let first = dated.first().map_or(today, |(day, _, _)| (*day).min(today));
    let last = dated.last().map_or(today, |(day, _, _)| (*day).max(today));
    let (first_year, first_month, _) = civil(first);
    let (last_year, last_month, _) = civil(last);
    // The strip runs from the first day of the first month to the end of the month after the last one.
    let (end_year, end_month) = if last_month == 12 {
        (last_year + 1, 1)
    } else {
        (last_year, last_month + 1)
    };
    let mut months: Vec<Span> = Vec::new();
    let mut quarters: Vec<Span> = Vec::new();
    let (mut year, mut month) = (first_year, first_month);
    loop {
        let (next_year, next_month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
        let length = days_from_civil(next_year, next_month, 1) - days_from_civil(year, month, 1);
        months.push(Span {
            label: MONTHS[month as usize - 1].to_string(),
            days: length,
        });
        let quarter = format!("Q{} {year}", (month - 1) / 3 + 1);
        match quarters.last_mut() {
            Some(last) if last.label == quarter => last.days += length,
            _ => quarters.push(Span {
                label: quarter,
                days: length,
            }),
        }
        if (year, month) == (end_year, end_month) {
            break;
        }
        (year, month) = (next_year, next_month);
    }
    let start = days_from_civil(first_year, first_month, 1);
    let total: i64 = months.iter().map(|m| m.days).sum();
    let markers = dated
        .iter()
        .enumerate()
        .map(|(at, (day, _, view))| {
            let left = (*day - start) as f64 * 100.0 / total as f64;
            Marker {
                href: view.href.clone(),
                title: view.title.clone(),
                closed: view.closed,
                left_side: left > 50.0,
                left: format!("{left:.1}"),
                top: 34 + (at as i64 % LANES) * 34,
                date: short(*day),
                done: view.done,
                total: view.total,
            }
        })
        .collect();
    Timeline {
        range: format!(
            "{} {first_year} to {} {end_year}",
            MONTHS[first_month as usize - 1],
            MONTHS[end_month as usize - 1]
        ),
        quarter_columns: columns(&quarters),
        month_columns: columns(&months),
        quarters,
        months,
        today_left: percent_of(today, start, total),
        today_label: short(today),
        markers,
        unplaced,
    }
}

/// `rows` as list rows, in the answer's order.
pub(crate) fn views(chrome: &ProjectChrome, rows: &[MilestoneRow], today: i64) -> Vec<MilestoneView> {
    rows.iter().map(|row| milestone_view(chrome, row, today)).collect()
}

/// The roadmap page's rows: open milestones, closed ones, and the timeline over all of them.
#[derive(Serialize)]
pub(crate) struct Roadmap {
    pub(crate) open: Vec<MilestoneView>,
    pub(crate) closed: Vec<MilestoneView>,
    pub(crate) timeline: Timeline,
}

/// `milestones` as the page draws it on day `today` (days since 1970-01-01, UTC). The answer's order is kept: open
/// by due date with none last, then closed.
pub(crate) fn roadmap(chrome: &ProjectChrome, milestones: &[MilestoneRow], today: i64) -> Roadmap {
    let views = views(chrome, milestones, today);
    let rows: Vec<&MilestoneRow> = milestones.iter().collect();
    let all: Vec<&MilestoneView> = views.iter().collect();
    let timeline = timeline(&rows, &all, today);
    let (closed, open): (Vec<MilestoneView>, Vec<MilestoneView>) = views.into_iter().partition(|v| v.closed);
    Roadmap { open, closed, timeline }
}

/// The open milestone of a roadmap with the nearest due date.
#[derive(Serialize)]
pub(crate) struct NextDue {
    pub(crate) href: String,
    pub(crate) title: String,
    pub(crate) due: String,
    pub(crate) note: String,
}

/// One roadmap as the Roadmap tab's row draws it, and as the roadmap page's facts line reads it.
#[derive(Serialize)]
pub(crate) struct RoadmapItem {
    pub(crate) href: String,
    pub(crate) name: String,
    /// The first line of the description, cut to a row's width.
    pub(crate) summary: String,
    pub(crate) archived: bool,
    pub(crate) state_tone: &'static str,
    pub(crate) milestones: i64,
    pub(crate) open: i64,
    pub(crate) closed: i64,
    pub(crate) done: i64,
    pub(crate) total: i64,
    pub(crate) percent: i64,
    pub(crate) next_due: Option<NextDue>,
}

const SUMMARY_CHARS: usize = 120;

pub(crate) fn roadmap_item(chrome: &ProjectChrome, row: &RoadmapRow, today: i64) -> RoadmapItem {
    let roadmap = &row.roadmap;
    let archived = roadmap.state == "archived";
    let line = roadmap
        .description
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("")
        .trim();
    let summary = if line.chars().count() > SUMMARY_CHARS {
        let cut: String = line.chars().take(SUMMARY_CHARS).collect();
        format!("{}...", cut.trim_end())
    } else {
        line.to_string()
    };
    RoadmapItem {
        href: format!("{}/roadmaps/{}", chrome.base, encode_key(&roadmap.id)),
        name: roadmap.name.clone(),
        summary,
        archived,
        state_tone: if archived { "plain" } else { "info" },
        milestones: row.open + row.closed,
        open: row.open,
        closed: row.closed,
        done: row.done,
        total: row.total,
        percent: percent(row.done, row.total),
        next_due: row.next_due.as_ref().map(|due| NextDue {
            href: format!("{}/roadmap/{}", chrome.base, encode_key(&due.id)),
            title: due.title.clone(),
            due: due.due_date.clone(),
            note: due_note(parse_day(&due.due_date), today),
        }),
    }
}

#[cfg(test)]
#[path = "tracker_roadmap_view_tests.rs"]
mod tests;
