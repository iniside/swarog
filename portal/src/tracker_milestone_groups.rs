//! Milestones grouped by roadmap, for the Items list's milestone chip and the issue page's picker.

use crate::gateway::tracker_types::{MilestoneRow, Milestones};
use crate::tracker_items_pages::ChipOption;

#[cfg(test)]
#[path = "tracker_milestone_groups_tests.rs"]
mod tests;

const NOT_ON_A_ROADMAP: &str = "Not on a roadmap";

/// `rows` grouped by roadmap: roadmaps in the order their first row comes, `Not on a roadmap` last, and the rows of a
/// group in the order given. Each row carries its group's heading when it is the first of the group, else nothing. An
/// archived roadmap is a group like any other, under its name.
pub(crate) fn grouped<'a>(rows: impl IntoIterator<Item = &'a MilestoneRow>) -> Vec<(String, &'a MilestoneRow)> {
    // (roadmap id, heading, rows); the empty id is no roadmap.
    let mut groups: Vec<(&str, &str, Vec<&MilestoneRow>)> = Vec::new();
    for row in rows {
        let (id, heading) = match &row.milestone.roadmap {
            Some(roadmap) => (roadmap.id.as_str(), roadmap.name.as_str()),
            None => ("", NOT_ON_A_ROADMAP),
        };
        match groups.iter_mut().find(|group| group.0 == id) {
            Some(group) => group.2.push(row),
            None => groups.push((id, heading, vec![row])),
        }
    }
    groups.sort_by_key(|group| group.0.is_empty());
    groups
        .into_iter()
        .flat_map(|(_, heading, rows)| {
            rows.into_iter()
                .enumerate()
                .map(move |(at, row)| (if at == 0 { heading.to_string() } else { String::new() }, row))
        })
        .collect()
}

/// `value` as a filter token writes it: double-quoted when it holds whitespace. A value holding a double quote cannot
/// be written in the filter box, so it has none.
pub(crate) fn filter_value(value: &str) -> Option<String> {
    if value.contains('"') {
        None
    } else if value.contains(char::is_whitespace) {
        Some(format!("\"{value}\""))
    } else {
        Some(value.to_string())
    }
}

/// The milestone chip's options, grouped: every milestone the filter box can name. `href_of` is the link that filters
/// by that title.
pub(crate) fn chip_options(milestones: &Milestones, href_of: impl Fn(&str) -> String) -> Vec<ChipOption> {
    let nameable = milestones
        .milestones
        .iter()
        .filter(|row| filter_value(&row.milestone.title).is_some());
    grouped(nameable)
        .into_iter()
        .map(|(group, row)| ChipOption {
            group,
            label: row.milestone.title.clone(),
            href: href_of(&row.milestone.title),
            closed: row.milestone.state == "closed",
            mono: false,
            sep: false,
            hint: "",
        })
        .collect()
}
