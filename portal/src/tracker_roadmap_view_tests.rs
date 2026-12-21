use super::*;
use crate::gateway::tracker_types::{Milestone, MilestoneItem, Milestones, StateCount};

fn today() -> i64 {
    parse_day("2026-12-18").unwrap()
}

fn chrome() -> ProjectChrome {
    ProjectChrome {
        key: "ASH".to_string(),
        name: "Ashfall".to_string(),
        description: String::new(),
        public: true,
        role: Some("write"),
        role_tone: "accent",
        can_write: true,
        can_admin: false,
        base: "/r/abc".to_string(),
        href: "/r/abc/issues".to_string(),
        docs_href: "/r/abc/docs".to_string(),
        new_item_href: "/r/abc/issues/new".to_string(),
        settings_href: "/r/abc/settings/tracker".to_string(),
        crumb: "Issues",
        repo_href: Some("/r/abc".to_string()),
        layout: "repo-tracker.html",
        repo: None,
    }
}

fn row(title: &str, due: &str, state: &str, updated_at: &str) -> MilestoneRow {
    MilestoneRow {
        milestone: Milestone {
            id: format!("id-{title}"),
            project: "p".to_string(),
            title: title.to_string(),
            description: String::new(),
            due_date: due.to_string(),
            state: state.to_string(),
            roadmap: None,
            version: 1,
            created_by: "u".to_string(),
            created_at: updated_at.to_string(),
            updated_at: updated_at.to_string(),
        },
        done: 1,
        total: 4,
        not_done: vec![
            StateCount {
                state: "open".to_string(),
                count: 3,
            },
            StateCount {
                state: "blocked".to_string(),
                count: 0,
            },
        ],
        top: vec![MilestoneItem {
            key: "ASH-7".to_string(),
            title: "Fog".to_string(),
            state: "open".to_string(),
            priority: "p1".to_string(),
        }],
    }
}

fn answer(rows: Vec<MilestoneRow>) -> Milestones {
    Milestones {
        milestones: rows,
        unassigned_open: 5,
    }
}

const NOW: &str = "2026-12-01T10:00:00Z";

#[test]
fn parse_day_accepts_real_dates_only() {
    assert_eq!(parse_day("1970-01-01"), Some(0));
    assert_eq!(parse_day("2026-12-18"), Some(20_805));
    assert_eq!(parse_day("2028-02-29").map(iso), Some("2028-02-29".to_string()));
    for bad in [
        "2026-02-30",
        "2026-1-1",
        "",
        "2026-13-01",
        "2026-00-10",
        "2026-12-18x",
        "2026-12-18-1",
        "abcd-ef-gh",
    ] {
        assert_eq!(parse_day(bad), None, "{bad:?}");
    }
}

#[test]
fn the_timeline_matches_the_mockup_numbers() {
    let milestones = answer(vec![
        row("Alpha", "2026-11-30", "open", NOW),
        row("Beta", "2027-01-31", "open", NOW),
        row("Gamma", "2027-02-28", "open", NOW),
    ]);
    let timeline = roadmap(&chrome(), &milestones.milestones, today()).timeline;
    assert_eq!(timeline.range, "Nov 2026 to Mar 2027");
    let quarters: Vec<(&str, i64)> = timeline.quarters.iter().map(|q| (q.label.as_str(), q.days)).collect();
    assert_eq!(quarters, [("Q4 2026", 61), ("Q1 2027", 90)]);
    let months: Vec<&str> = timeline.months.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(months, ["Nov", "Dec", "Jan", "Feb", "Mar"]);
    assert_eq!(timeline.quarter_columns, "grid-template-columns: 61fr 90fr");
    assert_eq!(
        timeline.month_columns,
        "grid-template-columns: 30fr 31fr 31fr 28fr 31fr"
    );
    let lefts: Vec<&str> = timeline.markers.iter().map(|m| m.left.as_str()).collect();
    assert_eq!(lefts, ["19.2", "60.3", "78.8"]);
    assert_eq!(timeline.today_left, "31.1");
    assert_eq!(timeline.today_label, "18 Dec");
    assert_eq!(timeline.markers[0].date, "30 Nov");
}

#[test]
fn a_card_flips_to_the_left_of_its_pin_just_above_half() {
    // 151 days from 1 Nov 2026: day 75 is 49.7%, day 76 is 50.3%.
    let start = parse_day("2026-11-01").unwrap();
    let milestones = answer(vec![
        row("Start", "2026-11-01", "open", NOW),
        row("Before", &iso(start + 75), "open", NOW),
        row("After", &iso(start + 76), "open", NOW),
        row("End", "2027-02-28", "open", NOW),
    ]);
    let markers = roadmap(&chrome(), &milestones.milestones, today()).timeline.markers;
    let sides: Vec<(&str, bool)> = markers.iter().map(|m| (m.left.as_str(), m.left_side)).collect();
    assert_eq!(sides, [("0.0", false), ("49.7", false), ("50.3", true), ("78.8", true)]);
}

#[test]
fn notes_say_when_a_milestone_is_due_or_was_closed() {
    let milestones = answer(vec![
        row("Later", "2027-01-31", "open", NOW),
        row("Late", "2026-12-17", "open", NOW),
        row("Now", "2026-12-18", "open", NOW),
        row("Never", "", "open", NOW),
        row("Gone", "2026-11-30", "closed", "2026-11-29T10:00:00Z"),
    ]);
    let page = roadmap(&chrome(), &milestones.milestones, today());
    let notes: Vec<(&str, &str)> = page
        .open
        .iter()
        .chain(&page.closed)
        .map(|m| (m.title.as_str(), m.note.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            ("Later", "in 44 days"),
            ("Late", "1 day overdue"),
            ("Now", "due today"),
            ("Never", ""),
            ("Gone", "closed"),
        ]
    );
    assert_eq!(page.open.len(), 4);
    assert_eq!(page.closed.len(), 1);
    let first = &page.open[0];
    assert_eq!((first.done, first.total, first.percent), (1, 4, 25));
    assert_eq!(first.href, "/r/abc/roadmap/id-Later");
    assert_eq!(first.not_done.len(), 1, "a zero count is not drawn");
    assert_eq!(first.top[0].href, "/t/ASH/i/ASH-7");
}

#[test]
fn undated_milestones_are_not_placed() {
    let milestones = answer(vec![
        row("Dated", "2026-12-20", "open", NOW),
        row("Open end", "", "open", NOW),
    ]);
    let timeline = roadmap(&chrome(), &milestones.milestones, today()).timeline;
    assert_eq!(timeline.markers.len(), 1);
    assert_eq!(timeline.unplaced.len(), 1);
    assert_eq!(timeline.unplaced[0].title, "Open end");
    assert_eq!((timeline.unplaced[0].done, timeline.unplaced[0].total), (1, 4));
}

#[test]
fn with_no_dated_milestone_the_strip_is_this_month_and_the_next() {
    let milestones = answer(vec![row("Open end", "", "open", NOW)]);
    let timeline = roadmap(&chrome(), &milestones.milestones, today()).timeline;
    assert_eq!(timeline.range, "Dec 2026 to Jan 2027");
    let months: Vec<&str> = timeline.months.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(months, ["Dec", "Jan"]);
    assert!(timeline.markers.is_empty());
    assert_eq!(timeline.today_left, "27.4");
}
