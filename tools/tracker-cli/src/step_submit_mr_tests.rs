//! Tests of `step submit`'s merge request half: opening, updating and readying the request.

use serde_json::{json, Value};

use super::branch_files;
use super::step_submit_fixtures::*;
use crate::lore_steps::LoreSteps;
use crate::test_support::{lease, Scripted};
const MAIN_ID: &str = "02b38cdd2f9f875aa6c44d28a30015b3";
const REPO: &str = "0123456789abcdef0123456789abcdef";
const NO_DRAFTS: &str = r#"{"items":[],"next_cursor":"","counts":{"open":0,"merged":0,"closed":0,"draft":0}}"#;
const CREATED: &str = r#"{"id":"7da470ed-6c6e-4c4a-a4fe-198dd6d5e39f","number":9,"title":"feat(x): add x","source_branch":"01a27bcc1e8f764995b33c17f20004a2","target_branch":"02b38cdd2f9f875aa6c44d28a30015b3","state":"open","draft":0}"#;
const EVENT: &str = "{}";
const FULL: [&str; 6] = [
    "-m",
    "feat(x): add x (plan step 6)",
    "--repo",
    REPO,
    "--reviewer",
    "reviewer #7285",
];

fn branch_info(name: &str, id: &str) -> (i32, String) {
    (0, format!("Branch {name}\n  ID: {id}\n  Latest: r1\n"))
}

/// The scripted Lore answers of a first submit: the scan, stage, commit and push, then the branch ids of the create.
fn first_submit(scan: (i32, String)) -> Vec<(i32, String)> {
    let status = (0, format!("Repository {REPO}\nOn branch swg-7 revision 3 -> abc\n"));
    vec![
        scan,
        ok(),
        ok(),
        ok(),
        status,
        branch_info("swg-7", BRANCH_ID),
        branch_info("main", MAIN_ID),
    ]
}

fn create_body(ran: &Ran) -> Value {
    let create = ran
        .seen
        .iter()
        .find(|seen| seen.line == "POST /review/merge-requests HTTP/1.1")
        .expect("a create request");
    serde_json::from_str(&create.body).unwrap()
}

#[test]
fn a_first_submit_creates_the_merge_request_and_logs_the_event() {
    let dir = caller();
    let mut flags = FULL.to_vec();
    flags.extend(["--desc", "What changed."]);
    let mut http = task("");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let ran = run_full(&dir, &flags, http, first_submit(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    let create = create_body(&ran);
    assert_eq!(create["title"], "feat(x): add x (plan step 6)");
    assert_eq!(create["description"], "What changed.\n\nCloses SWG-7");
    assert_eq!(create["reviewers"], json!(["reviewer #7285"]));
    assert_eq!(create["draft"], 0);
    let document = ran.document();
    assert_eq!(
        (document["action"].as_str(), document["number"].as_i64()),
        (Some("created"), Some(9))
    );
    assert_eq!(document["state"], "waiting-for-review");
    let event = ran.seen.last().unwrap();
    assert_eq!(event.line, "POST /tracker/items/SWG-7/step-events HTTP/1.1");
    let event: Value = serde_json::from_str(&event.body).unwrap();
    assert_eq!(event["command"], "submit");
    assert_eq!(event["model"], "claude-x");
    assert_eq!(event["detail"]["changed"], json!(["docs/guide.md", "portal/app.js"]));
    assert_eq!(event["detail"]["merge_request"]["action"], "created");
    assert!(ran.dirs.iter().all(Option::is_none), "no lease: {:?}", ran.dirs);
}

#[test]
fn a_submit_with_a_lease_runs_every_lore_command_in_the_slot() {
    let dir = caller();
    let slot = lease(&dir, "SWG-7");
    let mut http = in_mode("warn");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let lore = with_diff(first_submit(changed(WORK)), 4, &["docs/guide.md", "portal/app.js"]);
    let ran = run_full(&dir, &FULL, http, lore);
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert_eq!(ran.commands[0], "--json status --scan");
    assert_eq!(ran.commands[4], "--json branch diff main --source swg-7");
    assert_eq!(&ran.commands[5..], ["status", "branch info swg-7", "branch info main"]);
    assert_eq!(ran.dirs, vec![Some(slot); 8]);
    assert_eq!(ran.document()["outside"], json!(["docs/guide.md"]));
}

fn existing(description: &str, draft: i64, state: &str) -> &'static str {
    leak(json!({
        "merge_request": { "id": MR, "number": 9, "title": "feat(x): add x", "description": description, "source_branch": BRANCH_ID, "state": state, "draft": draft },
        "reviewers": [], "merge_allowed": false, "comments": [], "next_cursor": "",
    }))
}

fn linked(view: &'static str) -> Vec<(u16, &'static str)> {
    vec![(200, item("", &[MR])), (200, view), (200, claims()), (200, claims())]
}

fn push_only(scan: (i32, String)) -> Vec<(i32, String)> {
    vec![scan, branch_info("swg-7", BRANCH_ID), ok(), ok(), ok()]
}

/// What `lore --json branch diff main --source swg-7` prints for the branch's files.
fn branch_diff(files: &[&str]) -> (i32, String) {
    let mut out = String::from("{\"tagName\":\"filterExclude\",\"data\":{\"reason\":1,\"path\":\".agents\"}}\n");
    for path in files {
        out.push_str(&json!({ "tagName": "branchDiffChange", "data": { "change": { "action": "keep", "path": path, "automerged": false, "fromPath": "" } } }).to_string());
        out.push('\n');
    }
    (0, out)
}

/// `answers` with the branch diff answer put at `at` (where the merge request half runs it, after the push).
fn with_diff(mut answers: Vec<(i32, String)>, at: usize, files: &[&str]) -> Vec<(i32, String)> {
    answers.insert(at, branch_diff(files));
    answers
}

#[test]
fn without_project_or_repo_the_request_opens_in_the_task_keys_project() {
    let dir = caller();
    let mut flags = vec!["-m", "feat(x): add x (plan step 6)", "--reviewer", "reviewer #7285"];
    flags.extend(["--desc", "What changed."]);
    let mut http = task("");
    http.extend([
        (200, r#"{"projects":[{"id":"p-swg","key":"SWG"}],"next":""}"#),
        (200, leak(json!({ "repository": REPO }))),
        (200, NO_DRAFTS),
        (201, CREATED),
        (200, EVENT),
    ]);
    let ran = run_full(&dir, &flags, http, first_submit(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        ran.seen
            .iter()
            .any(|seen| seen.line == "POST /tracker/projects/p-swg/get HTTP/1.1"),
        "{:?}",
        ran.seen.iter().map(|seen| &seen.line).collect::<Vec<_>>()
    );
    assert_eq!(ran.document()["action"], "created");
}

#[test]
fn a_second_submit_updates_the_description_without_a_second_request() {
    let dir = caller();
    let old = "Old.\n\nCloses SWG-7\n\n## Out of scope\n\n- `old.md`";
    let mut http = linked(existing(old, 0, "open"));
    http.extend([(200, CREATED), (200, EVENT)]);
    let ran = run_full(
        &dir,
        &["-m", "feat(x): add x", "--desc", "New."],
        http,
        push_only(changed(WORK)),
    );
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        ran.seen
            .iter()
            .all(|seen| seen.line != "POST /review/merge-requests HTTP/1.1"),
        "no second request"
    );
    let edit = ran
        .seen
        .iter()
        .find(|seen| seen.line == format!("POST /review/merge-requests/{MR}/edit HTTP/1.1"))
        .expect("an edit");
    let edit: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(edit["description"], "New.\n\nCloses SWG-7");
    assert_eq!(ran.document()["action"], "updated");
}

#[test]
fn a_review_fix_submit_inside_the_area_keeps_the_warn_files_an_earlier_submit_committed() {
    let dir = caller();
    let old = "Body.\n\nCloses SWG-7\n\n## Out of scope\n\n- `old.md`";
    let http = vec![
        (200, item(AREA, &[MR])),
        (200, existing(old, 0, "open")),
        (200, claims()),
        (200, claims()),
        (200, scope("warn", &["portal/**"])),
        (200, CREATED),
        (200, EVENT),
    ];
    let only_in_area = [("portal/app.js", "modify", "")];
    let ran = run_full(
        &dir,
        &["-m", "feat(x): add x"],
        http,
        with_diff(push_only(changed(&only_in_area)), 5, &["old.md", "portal/app.js"]),
    );
    assert_eq!(ran.code, 0, "{}", ran.out);
    let edit = ran
        .seen
        .iter()
        .find(|seen| seen.line.contains("/edit "))
        .expect("an edit");
    let edit: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(
        edit["description"],
        "Body.\n\nCloses SWG-7\n\n## Out of scope\n\n- `old.md`"
    );
    assert!(
        ran.commands
            .iter()
            .any(|command| command == "--json branch diff main --source swg-7"),
        "{:?}",
        ran.commands
    );
}

#[test]
fn a_later_enforce_submit_keeps_the_extensions_an_earlier_submit_recorded() {
    let dir = caller();
    let old = "Body.\n\nCloses SWG-7\n\n## Out of scope\n\n- path `docs/guide.md`: the guide names the flag";
    let http = vec![
        (200, item(AREA, &[MR])),
        (200, existing(old, 0, "open")),
        (200, claims()),
        (200, claims()),
        (200, scope("enforce", &["portal/**"])),
        (200, CREATED),
        (200, EVENT),
    ];
    let only_in_area = [("portal/app.js", "modify", "")];
    let ran = run_full(&dir, &["-m", "feat(x): add x"], http, push_only(changed(&only_in_area)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    let edit = ran
        .seen
        .iter()
        .find(|seen| seen.line.contains("/edit "))
        .expect("an edit");
    let edit: Value = serde_json::from_str(&edit.body).unwrap();
    assert_eq!(edit["description"], old);
}

#[test]
fn the_out_of_scope_section_lists_the_warn_files_and_the_enforce_extensions_and_closes_is_not_duplicated() {
    let dir = caller();
    let mut flags = FULL.to_vec();
    flags.extend(["--desc", "Does x.\n\nCloses SWG-7"]);
    let mut http = in_mode("warn");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let warn = run_full(
        &dir,
        &flags,
        http,
        with_diff(first_submit(changed(WORK)), 4, &["docs/guide.md", "portal/app.js"]),
    );
    assert_eq!(warn.code, 0, "{}", warn.out);
    let description = create_body(&warn)["description"].as_str().unwrap().to_string();
    assert_eq!(
        description,
        "Does x.\n\nCloses SWG-7\n\n## Out of scope\n\n- `docs/guide.md`"
    );
    assert_eq!(description.matches("Closes SWG-7").count(), 1);

    let mut flags = FULL.to_vec();
    flags.extend(["--extend", "docs/guide.md", "--why", "the guide names the flag"]);
    let mut http = in_mode("enforce");
    http.extend([(200, NO_DRAFTS), (201, CREATED), (200, EVENT)]);
    let enforce = run_full(&dir, &flags, http, first_submit(changed(WORK)));
    assert_eq!(enforce.code, 0, "{}", enforce.out);
    assert_eq!(
        create_body(&enforce)["description"],
        "Closes SWG-7\n\n## Out of scope\n\n- path `docs/guide.md`: the guide names the flag"
    );
    let event: Value = serde_json::from_str(&enforce.seen.last().unwrap().body).unwrap();
    assert_eq!(
        event["extensions"],
        json!([{ "kind": "path", "value": "docs/guide.md", "why": "the guide names the flag" }])
    );
}

#[test]
fn a_draft_is_made_ready_and_a_closed_request_is_reported_with_123() {
    let dir = caller();
    let mut http = linked(existing("Closes SWG-7", 1, "open"));
    http.extend([(200, CREATED), (200, CREATED), (200, EVENT)]);
    let ran = run_full(&dir, &["-m", "feat(x): add x"], http, push_only(changed(WORK)));
    assert_eq!(ran.code, 0, "{}", ran.out);
    assert!(
        ran.seen
            .iter()
            .any(|seen| seen.line == format!("POST /review/merge-requests/{MR}/ready HTTP/1.1")),
        "ready"
    );

    let closed = run_full(
        &dir,
        &["-m", "feat(x): add x"],
        linked(existing("Closes SWG-7", 0, "closed")),
        push_only(changed(WORK)),
    );
    assert_eq!(closed.code, 123, "{}", closed.out);
    assert_eq!(closed.document()["state"], "closed");
    assert!(
        closed.document()["next"].is_null(),
        "a closed request has no next: {}",
        closed.out
    );
    assert!(
        closed
            .commands
            .iter()
            .all(|command| !command.starts_with("stage") && !command.starts_with("commit") && command != "push"),
        "a closed request changes nothing: {:?}",
        closed.commands
    );
}

#[test]
fn a_first_submit_without_a_message_cannot_title_the_request() {
    let dir = caller();
    let only_baseline = [("notes.md", "add", "")];
    let ran = run_full(&dir, &[], task(""), vec![scan("swg-7", &only_baseline, false, true)]);
    assert_eq!(ran.code, 2, "{}", ran.out);
}

#[test]
fn a_staged_directory_move_with_an_unstaged_edit_below_it_is_refused() {
    let dir = caller();
    let moved = json!({ "tagName": "repositoryStatusFile", "data": { "path": "e", "action": "move", "type": "directory", "flagStaged": true, "fromPath": "d" } });
    let edited = json!({ "tagName": "repositoryStatusFile", "data": { "path": "e/x.rs", "action": "modify", "type": "file", "flagStaged": false, "fromPath": "" } });
    let ran = run(&dir, &M, task(""), vec![scan_of(&[moved, edited])]);
    assert_eq!(ran.code, 110, "{}", ran.out);
    assert!(ran.out.contains("e/"), "{}", ran.out);
    assert_eq!(ran.commands, ["--json status --scan"]);
}

/// Recorded with `lore --json branch diff swg-16 --source swg-6`: swg-16 changed other files (tools/tracker-cli, docs)
/// after the common base, as main does when it moves ahead of a step branch.
#[test]
fn branch_diff_lists_only_the_source_files_when_the_target_moved_ahead() {
    let runner = Scripted::new(vec![(
        0,
        include_str!("../tests/data/lore_branch_diff_target_ahead.jsonl").to_string(),
    )]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: Some("t".into()),
        dir: None,
    };
    let files = branch_files(&steps, "swg-6").unwrap();
    assert_eq!(
        files,
        [
            "portal/src/tracker_chrome_tests.rs",
            "portal/src/tracker_docs_pages.rs",
            "portal/src/tracker_docs_pages_tests.rs",
            "portal/src/tracker_docs_view.rs",
            "portal/src/tracker_item_detail.rs",
            "portal/src/tracker_items_pages_tests.rs",
            "portal/src/tracker_pages.rs",
        ]
    );
}

/// Recorded with `lore --json branch diff main --source swg-74` after swg-74 was merged: nothing is listed.
#[test]
fn branch_diff_of_a_merged_branch_lists_nothing() {
    let runner = Scripted::new(vec![(
        0,
        include_str!("../tests/data/lore_branch_diff_merged.jsonl").to_string(),
    )]);
    let steps = LoreSteps {
        runner: &runner,
        program: "lore".into(),
        token: Some("t".into()),
        dir: None,
    };
    assert!(branch_files(&steps, "swg-74").unwrap().is_empty());
}
