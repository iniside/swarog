//! Tests of the milestone pickers grouped by roadmap: the Items list's chip and the issue page's picker.

use crate::tracker_roadmap_pages::tests::{
    archive, body, fixture, milestone, place, project, roadmap, Fixture, REPO_ID,
};

fn item_on(f: &Fixture, milestone: &str) {
    let mut state = f.gateway.state.lock().unwrap();
    let made = state.tracker.add_item("ASH", "Fog pops", "task", "open");
    state.tracker.put_on_milestone(made["key"].as_str().unwrap(), milestone);
}

/// Milestones in the module's order (due date): an archived roadmap's open one, a loose one, a closed one and an open
/// one of a live roadmap; returns the id of the archived roadmap's milestone.
fn seed(f: &Fixture) -> String {
    let old = roadmap(f, "Prototype");
    let live = roadmap(f, "Ashfall 1.0");
    let first = milestone(f, "Greybox", "2027-01-01", false);
    milestone(f, "Loose", "2027-01-02", false);
    let alpha = milestone(f, "Alpha", "2027-01-03", false);
    let slice = milestone(f, "Slice", "2027-01-04", true);
    let beta = milestone(f, "Beta", "2027-01-05", false);
    place(f, &first, &old);
    place(f, &alpha, &live);
    place(f, &slice, &live);
    place(f, &beta, &old);
    archive(f, &old);
    first
}

/// The group headings and entries of the first menu that holds `marker`, in page order.
fn menu<'a>(page: &'a str, marker: &str, words: &[&'a str]) -> Vec<&'a str> {
    let at = page.find(marker).unwrap_or_else(|| panic!("no {marker}: {page}"));
    let start = page[..at].rfind(r#"<div class="menu" role="menu""#).unwrap();
    let end = ["</form>", "</div>\n          </div>"]
        .into_iter()
        .filter_map(|close| page[at..].find(close))
        .min();
    let menu = &page[start..at + end.unwrap_or(page.len() - at)];
    let mut found: Vec<(usize, &str)> = words
        .iter()
        .flat_map(|word| menu.match_indices(word).map(move |(i, _)| (i, *word)))
        .collect();
    found.sort_by_key(|(i, _)| *i);
    found.into_iter().map(|(_, word)| word).collect()
}

#[tokio::test]
async fn the_chip_menu_groups_by_roadmap_with_not_on_a_roadmap_last() {
    let f = fixture(true, true).await;
    project(&f, true);
    seed(&f);
    let page = body(f.get(&format!("/r/{REPO_ID}/issues")).await).await;
    let words = [
        ">Prototype<",
        ">Ashfall 1.0<",
        ">Not on a roadmap<",
        ">Greybox<",
        ">Beta<",
        ">Alpha<",
        ">Slice <",
        ">Loose<",
        "menu-sep",
        ">no:milestone<",
    ];
    assert_eq!(
        menu(&page, ">no:milestone<", &words),
        [
            ">Prototype<",
            ">Greybox<",
            ">Beta<",
            ">Ashfall 1.0<",
            ">Alpha<",
            ">Slice <",
            ">Not on a roadmap<",
            ">Loose<",
            "menu-sep",
            ">no:milestone<",
        ],
        "{page}"
    );
}

#[tokio::test]
async fn the_picker_groups_the_open_milestones_and_offers_an_archived_roadmaps_under_its_name() {
    let f = fixture(true, true).await;
    project(&f, true);
    let first = seed(&f);
    item_on(&f, &first);
    let page = body(f.get(&format!("/r/{REPO_ID}/issues/1")).await).await;
    let words = [
        ">Set milestone · Prototype<",
        ">Ashfall 1.0<",
        ">Not on a roadmap<",
        "<b>Greybox</b>",
        ">Beta <",
        ">Alpha <",
        "Slice",
        ">Loose <",
        ">No milestone<",
    ];
    assert_eq!(
        menu(&page, ">No milestone<", &words),
        [
            ">Set milestone · Prototype<",
            "<b>Greybox</b>",
            ">Beta <",
            ">Ashfall 1.0<",
            ">Alpha <",
            ">Not on a roadmap<",
            ">Loose <",
            ">No milestone<",
        ],
        "{page}"
    );
}

#[tokio::test]
async fn a_picker_with_no_open_milestone_keeps_its_heading() {
    let f = fixture(true, true).await;
    project(&f, true);
    let done = milestone(&f, "Done", "", true);
    item_on(&f, &done);
    let page = body(f.get(&format!("/r/{REPO_ID}/issues/1")).await).await;
    assert!(page.contains("<span>Set milestone</span>"), "{page}");
    assert!(!page.contains("Not on a roadmap"), "{page}");
}
