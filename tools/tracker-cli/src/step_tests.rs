use serde_json::{json, Value};

use std::path::{Path, PathBuf};

use super::{GitLog, Step, StepState};
use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::git::{is_copy, Git};
use crate::lore::Runner;
use crate::lore_steps::LORE_NOT_FOUND;
use crate::test_support::{lease, profile, stub, Scripted, TempDir};
use crate::{report, Fail, EXIT_DUPLICATES, EXIT_FAILED, EXIT_USAGE};

const MR: &str = "7da470ed-6c6e-4c4a-a4fe-198dd6d5e39f";
const MENTION: &str = "d866beb5-2f0f-4f8f-8fc7-6f1c1e2e237d";
const OWN_BRANCH: &str = "01a27bcc1e8f764995b33c17f20004a2";
const OTHER_BRANCH: &str = "841d8dc0fb89edd5855665968a8ed2a4";
const LIVE: &str = "2999-01-01T00:00:00Z";
const LAPSED: &str = "2000-01-01T00:00:00Z";
const TITLE: &str = "feat(x): add x (plan step 3)";
const MERGE_REVISION: &str = "cda913a7bec59809c7f2ab2d6a2382a2785340a05583efabc0d7293e26f0b436";

/// The message Lore keeps for the merge revision of the step's request.
fn merge_message() -> String {
    format!("Merge swg-7: {TITLE}\n\nWhat changed.\n\nCloses SWG-7\n\nTask: SWG-7\nAgent: a\nModel: m")
}

fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    let mut me = profile(base);
    me.lore_client_id = "lore-cli".into();
    store.save_profile("me", &me).unwrap();
    store
        .save_settings(&Settings {
            default_profile: Some("me".into()),
            ..Settings::default()
        })
        .unwrap();
    let tokens = Tokens {
        access_token: "access".into(),
        refresh_token: Some("refresh".into()),
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Main, &tokens).unwrap();
    let lore = Tokens {
        access_token: "lore-access".into(),
        refresh_token: None,
        expires_at: auth::now_secs() + 900,
    };
    auth::save(&store, "me", auth::Slot::Lore, &lore).unwrap();
    dir
}

fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

fn item(state: &str, claimed_by: &str, expires: &str, merge_request: bool) -> &'static str {
    item_linking(state, claimed_by, expires, if merge_request { &[MR] } else { &[] })
}

/// The task with `implemented-by` links to the merge requests `requests`, oldest first.
fn item_linking(state: &str, claimed_by: &str, expires: &str, requests: &[&str]) -> &'static str {
    let mut links = vec![json!({ "kind": "part-of", "to_kind": "document", "to": "plan" })];
    if !requests.is_empty() {
        links.push(json!({ "kind": "implemented-by", "to_kind": "lore-revision", "to": "repo:rev" }));
    }
    links.extend(
        requests
            .iter()
            .map(|id| json!({ "kind": "implemented-by", "to_kind": "lore-review", "to": id })),
    );
    leak(json!({
        "item": { "key": "SWG-7", "state": state, "claimed_by": claimed_by, "claim_expires_at": expires },
        "links": links,
    }))
}

fn claims(keys: &[&str]) -> &'static str {
    leak(json!({ "items": keys.iter().map(|key| json!({ "key": key })).collect::<Vec<_>>(), "next": "" }))
}

fn view(state: &str, draft: i64, merge_allowed: bool, reviewer: Option<(&str, bool)>) -> &'static str {
    request(
        MR,
        OWN_BRANCH,
        TITLE,
        "What changed.\n\nCloses SWG-7\n",
        state,
        draft,
        merge_allowed,
        reviewer,
    )
}

/// The `review.get` page of merge request `id` on source branch `source`.
#[allow(clippy::too_many_arguments)]
fn request(
    id: &str,
    source: &str,
    title: &str,
    description: &str,
    state: &str,
    draft: i64,
    merge_allowed: bool,
    reviewer: Option<(&str, bool)>,
) -> &'static str {
    let reviewers: Vec<Value> = reviewer
        .map(|(state, current)| json!({ "handle": "reviewer #1", "state": state, "reviewed_head": "aaaa", "current": current }))
        .into_iter()
        .collect();
    leak(json!({
        "merge_request": {
            "id": id, "number": 9, "title": title, "description": description, "source_branch": source, "state": state, "draft": draft,
            "merge_revision": if state == "merged" { MERGE_REVISION } else { "" },
        },
        "reviewers": reviewers,
        "merge_allowed": merge_allowed,
        "comments": [],
        "next_cursor": "",
    }))
}

struct FakeGit(Vec<String>);

impl GitLog for FakeGit {
    fn messages(&self, key: &str) -> Result<Vec<String>, Fail> {
        assert_eq!(key, "SWG-7");
        Ok(self.0.clone())
    }
}

struct NoGit;

impl GitLog for NoGit {
    fn messages(&self, _: &str) -> Result<Vec<String>, Fail> {
        panic!("the git log is read only for a merged request of a done task")
    }
}

/// The working copy's branch `swg-7`: this id, or none; Lore answers `branch info swg-7` and the merge revision's info.
struct StepBranch(Option<&'static str>);

fn branch_info(id: &str) -> (i32, String) {
    (0, format!("Branch swg-7\n  ID: {id}\n  Latest: abc\n"))
}

fn revision_info() -> (i32, String) {
    let events = [
        json!({ "tagName": "revisionInfo", "data": { "revisionNumber": 9, "parent": ["p1", "p2"] } }),
        json!({ "tagName": "metadata", "data": { "key": "message", "value": { "data": merge_message() } } }),
        json!({ "tagName": "complete", "data": { "status": 0 } }),
    ];
    (0, events.map(|event| event.to_string()).join("\n"))
}

impl Runner for StepBranch {
    fn run(&self, _: &str, args: &[String], _: &[(&str, &str)], _: &[&str], _: Option<&Path>) -> Result<i32, Fail> {
        panic!("step status and comments run no Lore write: {args:?}")
    }

    fn capture(
        &self,
        _: &str,
        args: &[String],
        _: &[(&str, &str)],
        _: &[&str],
        dir: Option<&Path>,
    ) -> Result<(i32, String), Fail> {
        assert_eq!(dir, None, "no lease: Lore runs in the current directory");
        let words: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(match words.as_slice() {
            ["branch", "info", "swg-7"] => self.0.map_or((LORE_NOT_FOUND, String::new()), branch_info),
            ["--json", "revision", "info", revision] if *revision == MERGE_REVISION => revision_info(),
            other => panic!("an unexpected lore command {other:?}"),
        })
    }
}

const OWN: StepBranch = StepBranch(Some(OWN_BRANCH));

fn status(answers: Vec<(u16, &'static str)>, git: &dyn GitLog, json: bool) -> (i32, String, String) {
    status_on(answers, git, &OWN, json)
}

fn status_on(
    answers: Vec<(u16, &'static str)>,
    git: &dyn GitLog,
    runner: &dyn Runner,
    json: bool,
) -> (i32, String, String) {
    let (base, _seen) = stub(answers);
    let dir = caller(&base);
    let argv: Vec<String> = if json {
        vec!["--json".into(), "step".into(), "status".into(), "SWG-7".into()]
    } else {
        vec!["step".into(), "status".into(), "SWG-7".into()]
    };
    let ctx_env = dir.env();
    let ctx = crate::Ctx {
        env: &ctx_env,
        json,
        profile: None,
        session: None,
        config_dir: None,
    };
    let args = crate::args::parse(&argv).unwrap();
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match super::status(&ctx, &args, &words[2..], &mut out, git, runner) {
        Ok(()) => 0,
        Err(fail) => report(&fail, json, &mut out, &mut err),
    };
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn expect(answers: Vec<(u16, &'static str)>, git: &dyn GitLog, code: i32, state: &str, next: Option<&str>) {
    expect_on(answers, git, &OWN, code, state, next);
}

fn expect_on(
    answers: Vec<(u16, &'static str)>,
    git: &dyn GitLog,
    runner: &dyn Runner,
    code: i32,
    state: &str,
    next: Option<&str>,
) {
    let (got, out, err) = status_on(answers, git, runner, true);
    assert_eq!(got, code, "{out}{err}");
    let document: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(document["state"], state, "{out}");
    assert_eq!(document["next"], next.map_or(Value::Null, Value::from), "{out}");
}

#[test]
fn an_open_unclaimed_task_starts() {
    expect(
        vec![(200, item("open", "", "", false))],
        &NoGit,
        0,
        "unclaimed",
        Some("tracker step start SWG-7"),
    );
}

#[test]
fn a_live_claim_of_someone_else_is_114_and_a_lapsed_one_is_not() {
    expect(
        vec![(200, item("in-progress", "other #2", LIVE, false)), (200, claims(&[]))],
        &NoGit,
        114,
        "claimed-by-other",
        None,
    );
    expect(
        vec![
            (200, item("in-progress", "other #2", LIVE, true)),
            (200, view("open", 0, true, None)),
            (200, claims(&["SWG-8"])),
        ],
        &NoGit,
        114,
        "claimed-by-other",
        None,
    );
    expect(
        vec![(200, item("open", "other #2", LAPSED, false))],
        &NoGit,
        0,
        "unclaimed",
        Some("tracker step start SWG-7"),
    );
}

#[test]
fn an_own_claim_without_a_merge_request_submits() {
    expect(
        vec![
            (200, item("in-progress", "me #1", LIVE, false)),
            (200, claims(&["swg-7"])),
        ],
        &NoGit,
        0,
        "in-progress",
        Some("tracker step submit SWG-7"),
    );
}

#[test]
fn a_draft_request_is_123_and_submits() {
    let answers = vec![
        (200, item("in-progress", "me #1", LIVE, true)),
        (200, view("open", 1, false, None)),
        (200, claims(&["SWG-7"])),
    ];
    expect(answers, &NoGit, 123, "draft", Some("tracker step submit SWG-7"));
}

#[test]
fn a_closed_request_is_123_with_no_next_command() {
    let answers = vec![
        (200, item("in-progress", "me #1", LIVE, true)),
        (200, view("closed", 0, false, None)),
        (200, claims(&["SWG-7"])),
    ];
    expect(answers, &NoGit, 123, "closed", None);
}

#[test]
fn an_open_request_without_a_verdict_at_the_head_waits_with_120() {
    let older = Some(("changes_requested", false));
    for reviewer in [None, Some(("requested", true)), older] {
        let answers = vec![
            (200, item("in-progress", "", "", true)),
            (200, view("open", 0, false, reviewer)),
        ];
        expect(answers, &NoGit, 120, "waiting-for-review", None);
    }
}

#[test]
fn changes_requested_at_the_head_is_121_and_reads_the_comments() {
    let answers = vec![
        (200, item("in-progress", "", "", true)),
        (200, view("open", 0, false, Some(("changes_requested", true)))),
    ];
    expect(
        answers,
        &NoGit,
        121,
        "changes-requested",
        Some("tracker step comments SWG-7"),
    );
}

#[test]
fn an_allowed_merge_finishes() {
    let answers = vec![
        (200, item("in-progress", "", "", true)),
        (200, view("open", 0, true, Some(("approved", true)))),
    ];
    expect(answers, &NoGit, 0, "merge-allowed", Some("tracker step finish SWG-7"));
}

#[test]
fn merged_with_the_task_not_done_finishes_without_reading_git() {
    let answers = vec![
        (200, item("in-progress", "me #1", LIVE, true)),
        (200, view("merged", 0, false, None)),
    ];
    expect(answers, &NoGit, 0, "merged", Some("tracker step finish SWG-7"));
}

#[test]
fn merged_and_done_without_the_git_copy_finishes() {
    let hand_copy = format!("Merge swg-7: {TITLE}\n\nTask: SWG-7\nCo-Authored-By: X <x@x>");
    let other = FakeGit(vec![
        format!("Merge swg-6: {TITLE}\n\nCloses SWG-6\n\nTask: SWG-6"),
        "feat(x): add x".into(),
        hand_copy,
    ]);
    let answers = vec![(200, item("done", "", "", true)), (200, view("merged", 0, false, None))];
    expect(answers, &other, 0, "not-copied", Some("tracker step finish SWG-7"));
}

/// The repository's rule deletes the branch right after the merge: `branch info` then knows no `swg-7`, and the
/// request is found by its `Closes` line.
#[test]
fn a_merged_step_whose_branch_is_gone_reads_as_before() {
    let deleted = || {
        let mut view: Value = serde_json::from_str(view("merged", 0, false, None)).unwrap();
        view["merge_request"]["source_deleted_at"] = json!("2026-12-22T01:02:03Z");
        view["merge_request"]["source_branch_name"] = json!("swg-7");
        leak(view)
    };
    let copy = FakeGit(vec![format!("{}\nCo-Authored-By: X <x@x>", merge_message())]);
    let finish = Some("tracker step finish SWG-7");
    let cases: [(&str, &dyn GitLog, &str, Option<&str>); 3] = [
        ("in-progress", &NoGit, "merged", finish),
        ("done", &FakeGit(Vec::new()), "not-copied", finish),
        ("done", &copy, "done", None),
    ];
    for (task, git, state, next) in cases {
        let answers = vec![(200, item(task, "me #1", LIVE, true)), (200, deleted())];
        expect_on(answers, git, &StepBranch(None), 0, state, next);
    }
}

#[test]
fn an_open_request_with_a_deleted_source_is_123_whatever_the_review_says() {
    for reviewer in [None, Some(("approved", true)), Some(("changes_requested", true))] {
        let mut view: Value = serde_json::from_str(view("open", 0, false, reviewer)).unwrap();
        view["merge_request"]["source_deleted_at"] = json!("2026-12-22T01:02:03Z");
        let answers = vec![(200, item("in-progress", "", "", true)), (200, leak(view))];
        expect(answers, &NoGit, 123, "source-deleted", None);
    }
}

#[test]
fn done_and_copied_has_no_next_command() {
    let git = FakeGit(vec![
        "chore: later".into(),
        format!("{}\nCo-Authored-By: X <x@x>", merge_message()),
    ]);
    let answers = vec![(200, item("done", "", "", true)), (200, view("merged", 0, false, None))];
    expect(answers, &git, 0, "done", None);
    expect(vec![(200, item("done", "", "", false))], &NoGit, 0, "done", None);
}

#[test]
fn a_newer_request_that_only_mentions_the_task_is_not_its_own() {
    let git = FakeGit(vec![merge_message()]);
    let mention = request(
        MENTION,
        OTHER_BRANCH,
        "feat(y): add y (plan step 4)",
        "Follows SWG-7.\n\nCloses SWG-70\n",
        "merged",
        0,
        false,
        None,
    );
    let answers = vec![
        (200, item_linking("done", "", "", &[MR, MENTION])),
        (200, mention),
        (200, view("merged", 0, false, None)),
    ];
    expect(answers, &git, 0, "done", None);
}

#[test]
fn a_request_on_another_branch_is_found_by_its_closes_line() {
    let mention = request(
        MENTION,
        OTHER_BRANCH,
        "feat(y): add y (plan step 4)",
        "Closes SWG-70\n",
        "open",
        0,
        false,
        None,
    );
    let own = request(
        MR,
        OTHER_BRANCH,
        TITLE,
        "What changed.\n\nCloses SWG-7\n",
        "open",
        0,
        false,
        Some(("changes_requested", true)),
    );
    let answers = vec![
        (200, item_linking("in-progress", "", "", &[MR, MENTION])),
        (200, mention),
        (200, own),
    ];
    expect_on(
        answers,
        &NoGit,
        &StepBranch(None),
        121,
        "changes-requested",
        Some("tracker step comments SWG-7"),
    );
}

#[test]
fn a_task_that_is_only_mentioned_has_no_merge_request() {
    let mention = request(
        MENTION,
        OTHER_BRANCH,
        "feat(y): add y (plan step 4)",
        "Follows SWG-7.\n\nCloses SWG-70\n",
        "open",
        0,
        false,
        None,
    );
    let answers = vec![
        (200, item_linking("in-progress", "me #1", LIVE, &[MENTION])),
        (200, mention),
        (200, claims(&["SWG-7"])),
    ];
    expect(answers, &NoGit, 0, "in-progress", Some("tracker step submit SWG-7"));
}

#[test]
fn git_finds_a_copy_older_than_fifty_commits() {
    let dir = TempDir::new();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&dir.path)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(git(&["init", "-q"]).status.success());
    let copy = format!("Merge swg-7: {TITLE}\n\nCloses SWG-7\n\nTask: SWG-7\n");
    let copy_message = copy.clone();
    let mut stream = String::new();
    for message in std::iter::once(copy).chain((0..60).map(|n| format!("chore: later {n}\n\nTask: SWG-70\n"))) {
        stream.push_str(&format!(
            "commit refs/heads/main\ncommitter t <t@t> 0 +0000\ndata {}\n{message}\n",
            message.len()
        ));
    }
    let mut import = std::process::Command::new("git")
        .arg("-C")
        .arg(&dir.path)
        .args(["fast-import", "--quiet"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::io::Write::write_all(&mut import.stdin.take().unwrap(), stream.as_bytes()).unwrap();
    assert!(import.wait().unwrap().success());
    assert!(git(&["symbolic-ref", "HEAD", "refs/heads/main"]).status.success());
    let messages = Git(Some(&dir.path)).messages("SWG-7").unwrap();
    assert_eq!(messages.len(), 61);
    assert!(messages.iter().any(|message| is_copy(message, &copy_message)));
}

#[test]
fn a_state_without_a_code_prints_state_and_next() {
    let (code, out, err) = status(vec![(200, item("open", "", "", false))], &NoGit, false);
    assert_eq!((code, err.as_str()), (0, ""));
    assert_eq!(
        out,
        "SWG-7: open and unclaimed\nstate  unclaimed\nnext  tracker step start SWG-7\n"
    );
}

#[test]
fn a_coded_state_keeps_the_error_object_and_adds_state_and_next_beside_it() {
    let answers = vec![
        (200, item("in-progress", "", "", true)),
        (200, view("open", 0, false, Some(("changes_requested", true)))),
    ];
    let (code, out, err) = status(answers, &NoGit, true);
    assert_eq!((code, err.as_str()), (121, ""));
    let document: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(
        document,
        json!({
            "error": { "status": null, "message": "SWG-7: changes requested on merge request !9" },
            "state": "changes-requested",
            "next": "tracker step comments SWG-7",
        })
    );
    let answers = vec![
        (200, item("in-progress", "", "", true)),
        (200, view("open", 0, false, Some(("changes_requested", true)))),
    ];
    let (code, out, err) = status(answers, &NoGit, false);
    assert_eq!((code, out.as_str()), (121, ""));
    assert_eq!(
        err,
        "SWG-7: changes requested on merge request !9\nnext: tracker step comments SWG-7\n"
    );
}

#[test]
fn the_older_failures_keep_their_codes_and_output() {
    let run_report = |fail: &Fail, json: bool| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = report(fail, json, &mut out, &mut err);
        (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
    };
    let usage = Fail::usage("bad");
    assert_eq!(
        run_report(&usage, true),
        (EXIT_USAGE, String::new(), "tracker: bad (see `tracker help`)\n".into())
    );
    let failed = Fail::Failed {
        status: Some(409),
        message: "conflict".into(),
    };
    assert_eq!(
        run_report(&failed, false),
        (EXIT_FAILED, String::new(), "conflict\n".into())
    );
    assert_eq!(
        run_report(&failed, true),
        (
            EXIT_FAILED,
            "{\"error\":{\"message\":\"conflict\",\"status\":409}}\n".into(),
            String::new()
        )
    );
    let duplicates = Fail::Duplicates {
        text: "dupes".into(),
        json: json!({ "created": null }),
    };
    assert_eq!(
        run_report(&duplicates, true),
        (EXIT_DUPLICATES, "{\"created\":null}\n".into(), String::new())
    );
    let step = Step {
        key: "SWG-7".into(),
        item: json!({}),
        view: None,
        state: StepState::Done,
    };
    assert!(step.refusal().is_none());
    let step = Step {
        state: StepState::WaitingForReview,
        ..step
    };
    assert_eq!(
        run_report(&step.refusal().unwrap(), false),
        (
            120,
            String::new(),
            "SWG-7: merge request !0 has no verdict at its head\n".into()
        )
    );
}

#[test]
fn comments_print_the_open_threads_of_every_page() {
    let first = leak(json!({
        "merge_request": { "id": MR, "source_branch": OWN_BRANCH },
        "comments": [
            { "id": "c1", "thread_root": "", "resolved": 0, "file": "src/a.rs", "line": 12, "author_handle": "reviewer #1", "body": "Blocking:\nfix  this" },
            { "id": "c2", "thread_root": "c1", "resolved": 0, "file": "src/a.rs", "line": 12, "author_handle": "me #1", "body": "a reply" },
            { "id": "c3", "thread_root": "", "resolved": 1, "file": "", "line": 0, "author_handle": "reviewer #1", "body": "resolved" },
        ],
        "next_cursor": "page-2",
    }));
    let second = leak(json!({
        "merge_request": { "id": MR },
        "comments": [
            { "id": "c4", "thread_root": "", "resolved": 0, "file": "", "line": 0, "author_handle": "reviewer #1", "body": "REJECT" },
            { "id": "c5", "thread_root": "", "resolved": 0, "file": "docs/x.md", "line": 0, "author_handle": "reviewer #1", "body": "whole file" },
        ],
        "next_cursor": "",
    }));
    let (base, seen) = stub(vec![
        (200, item("in-progress", "", "", true)),
        (200, first),
        (200, second),
    ]);
    let dir = caller(&base);
    let (code, out, err) = comments(&dir, &OWN);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        out,
        "c1 · src/a.rs:12 · reviewer #1 · Blocking: fix this\nc4 · - · reviewer #1 · REJECT\nc5 · docs/x.md · reviewer #1 · whole file\n"
    );
    assert_eq!(seen.recv().unwrap().line, "POST /tracker/items/SWG-7/get HTTP/1.1");
    let page = seen.recv().unwrap();
    assert_eq!(page.line, format!("POST /review/merge-requests/{MR}/get HTTP/1.1"));
    assert_eq!(
        serde_json::from_str::<Value>(&page.body).unwrap(),
        json!({ "cursor": "", "limit": 100 })
    );
    assert_eq!(
        serde_json::from_str::<Value>(&seen.recv().unwrap().body).unwrap()["cursor"],
        "page-2"
    );
}

#[test]
fn comments_without_a_merge_request_fail() {
    let (base, _seen) = stub(vec![(200, item("in-progress", "", "", false))]);
    let dir = caller(&base);
    let (code, out, err) = comments(&dir, &OWN);
    assert_eq!(
        (code, out.as_str(), err.as_str()),
        (1, "", "SWG-7 has no merge request\n")
    );
}

/// Runs `tracker --json step status SWG-7` with a slot lease for SWG-7: (exit code, stdout, the slot's path).
fn status_leased(answers: Vec<(u16, &'static str)>, git: &dyn GitLog, runner: &dyn Runner) -> (i32, String, PathBuf) {
    let (base, _seen) = stub(answers);
    let dir = caller(&base);
    let slot = lease(&dir, "SWG-7");
    let argv: Vec<String> = ["--json", "step", "status", "SWG-7"].map(String::from).to_vec();
    let env = dir.env();
    let ctx = crate::Ctx {
        env: &env,
        json: true,
        profile: None,
        session: None,
        config_dir: None,
    };
    let args = crate::args::parse(&argv).unwrap();
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match super::status(&ctx, &args, &words[2..], &mut out, git, runner) {
        Ok(()) => 0,
        Err(fail) => report(&fail, true, &mut out, &mut err),
    };
    (code, String::from_utf8(out).unwrap(), slot)
}

#[test]
fn status_with_a_lease_reads_branch_and_revision_in_the_slot_and_git_here() {
    let git = FakeGit(vec![merge_message()]);
    let runner = Scripted::new(vec![branch_info(OWN_BRANCH), revision_info()]);
    let answers = vec![(200, item("done", "", "", true)), (200, view("merged", 0, false, None))];
    let (code, out, slot) = status_leased(answers, &git, &runner);
    assert_eq!(code, 0, "{out}");
    assert_eq!(
        serde_json::from_str::<Value>(out.trim()).unwrap()["state"],
        "done",
        "{out}"
    );
    assert_eq!(
        runner.commands(),
        [
            "branch info swg-7".to_string(),
            format!("--json revision info {MERGE_REVISION}")
        ]
    );
    assert_eq!(runner.dirs(), [Some(slot.clone()), Some(slot)]);
}

#[test]
fn status_without_a_lease_reads_the_branch_in_the_current_directory() {
    let runner = Scripted::new(vec![branch_info(OWN_BRANCH)]);
    let answers = vec![
        (200, item("in-progress", "", "", true)),
        (200, view("open", 0, false, None)),
    ];
    let (code, out, _) = status_on(answers, &NoGit, &runner, true);
    assert_eq!(code, 120, "{out}");
    assert_eq!(runner.commands(), ["branch info swg-7"]);
    assert_eq!(runner.dirs(), [None]);
}

#[test]
fn comments_with_a_lease_read_the_branch_in_the_slot() {
    let page =
        leak(json!({ "merge_request": { "id": MR, "source_branch": OWN_BRANCH }, "comments": [], "next_cursor": "" }));
    let (base, _seen) = stub(vec![(200, item("in-progress", "", "", true)), (200, page)]);
    let dir = caller(&base);
    let slot = lease(&dir, "SWG-7");
    let runner = Scripted::new(vec![branch_info(OWN_BRANCH)]);
    let (code, _, err) = comments(&dir, &runner);
    assert_eq!(code, 0, "{err}");
    assert_eq!(runner.commands(), ["branch info swg-7"]);
    assert_eq!(runner.dirs(), [Some(slot)]);
}

/// Runs `tracker step comments SWG-7` with `runner` as Lore.
fn comments(dir: &TempDir, runner: &dyn Runner) -> (i32, String, String) {
    let env = dir.env();
    let argv: Vec<String> = ["step", "comments", "SWG-7"]
        .iter()
        .map(|word| word.to_string())
        .collect();
    let args = crate::args::parse(&argv).unwrap();
    let ctx = crate::Ctx {
        env: &env,
        json: false,
        profile: None,
        session: None,
        config_dir: None,
    };
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match super::comments(&ctx, &args, &words[2..], &mut out, runner) {
        Ok(()) => 0,
        Err(fail) => report(&fail, false, &mut out, &mut err),
    };
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn show_on(answers: Vec<(u16, &'static str)>, key: &str, json: bool) -> (i32, String, String) {
    let (base, _seen) = stub(answers);
    let dir = caller(&base);
    let mut argv: Vec<String> = vec!["step".into(), "show".into(), key.into()];
    if json {
        argv.insert(0, "--json".into());
    }
    let ctx_env = dir.env();
    let ctx = crate::Ctx {
        env: &ctx_env,
        json,
        profile: None,
        session: None,
        config_dir: None,
    };
    let args = crate::args::parse(&argv).unwrap();
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = match super::show(&ctx, &args, &words[2..], &mut out) {
        Ok(()) => 0,
        Err(fail) => report(&fail, json, &mut out, &mut err),
    };
    (code, String::from_utf8(out).unwrap(), String::from_utf8(err).unwrap())
}

fn step_task() -> &'static str {
    leak(json!({
        "item": { "key": "SWG-7", "project": "p-1", "state": "in-progress", "title": "CLI: step show", "body": "Print the step.", "area": "a-cli" },
        "plan_step": { "document": "structured-plans", "step_id": "7c", "version": 4, "tags": ["cli", "small"] },
        "links": [],
    }))
}

fn scope_answer() -> &'static str {
    leak(json!({
        "mode": { "mode": "warn" },
        "areas": [
            { "area": "a-docs", "name": "docs", "patterns": ["docs/**"] },
            { "area": "a-cli", "name": "tracker-cli", "patterns": ["tools/tracker-cli/**", "api/tracker/**"] },
        ],
    }))
}

#[test]
fn step_show_prints_the_plan_step_area_paths_and_task() {
    let (code, out, err) = show_on(vec![(200, step_task()), (200, scope_answer())], "SWG-7", false);
    assert_eq!(code, 0, "{out}{err}");
    for held in [
        "structured-plans v4",
        "step 7c",
        "cli, small",
        "tracker-cli: tools/tracker-cli/**, api/tracker/**",
        "in-progress",
        "CLI: step show",
        "Print the step.",
    ] {
        assert!(out.contains(held), "{held} missing in {out}");
    }
}

#[test]
fn step_show_json_is_one_object() {
    let (code, out, err) = show_on(vec![(200, step_task()), (200, scope_answer())], "SWG-7", true);
    assert_eq!(code, 0, "{out}{err}");
    let document: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(document["plan"], "structured-plans");
    assert_eq!(document["plan_version"], 4);
    assert_eq!(document["step"], "7c");
    assert_eq!(document["tags"], json!(["cli", "small"]));
    assert_eq!(
        document["area"],
        json!({ "id": "a-cli", "name": "tracker-cli", "paths": ["tools/tracker-cli/**", "api/tracker/**"] })
    );
    assert_eq!(document["state"], "in-progress");
    assert_eq!(document["body"], "Print the step.");
}

#[test]
fn step_show_of_an_ordinary_item_is_a_usage_error_naming_show_and_reads_no_scope() {
    let plain = leak(json!({ "item": { "key": "SWG-7", "state": "open", "title": "t" }, "links": [] }));
    let (code, out, err) = show_on(vec![(200, plain)], "SWG-7", false);
    assert_eq!(code, EXIT_USAGE, "{out}{err}");
    assert!(err.contains("tracker show SWG-7"), "{err}");
}

/// The open request of SWG-7 as a server with checks answers it, not allowed to merge.
fn checked(review_blocked: bool, reviewer: Option<(&str, bool)>, build: Option<&str>) -> &'static str {
    let mut view: Value = serde_json::from_str(view("open", 0, false, reviewer)).unwrap();
    view["review_blocked"] = json!(review_blocked);
    view["required_checks"] = json!(["build"]);
    view["statuses"] = json!(build
        .map(|state| json!({ "context": "build", "state": state }))
        .into_iter()
        .collect::<Vec<_>>());
    leak(view)
}

#[test]
fn status_waits_for_checks_only_when_the_review_does_not_block() {
    let requested = Some(("changes_requested", true));
    for (view, code, state, next) in [
        (checked(false, None, None), 124, "waiting-for-checks", None),
        (checked(false, None, Some("pending")), 124, "waiting-for-checks", None),
        (checked(false, None, Some("failure")), 124, "waiting-for-checks", None),
        (checked(false, None, Some("error")), 124, "waiting-for-checks", None),
        // An override lifted the changes requested: only the check is left.
        (checked(false, requested, None), 124, "waiting-for-checks", None),
        (checked(true, None, None), 120, "waiting-for-review", None),
        (
            checked(true, requested, None),
            121,
            "changes-requested",
            Some("tracker step comments SWG-7"),
        ),
        (checked(true, None, Some("success")), 120, "waiting-for-review", None),
    ] {
        let answers = vec![(200, item("in-progress", "", "", true)), (200, view)];
        expect(answers, &NoGit, code, state, next);
    }
}

#[test]
fn a_step_held_by_a_code_owner_says_so_and_keeps_the_code_of_waiting_for_review() {
    let approved = Some(("approved", true));
    let waits = "waits for a code owner to approve its head";
    let stuck = "nobody can meet a code owner rule, an admin or owner has to change the code owners list";
    let both = "approve its head, and nobody can meet another code owner rule: an admin or owner has to change";
    for (state, rules, approvals, what) in [
        ("known", &["waiting"][..], 1, waits),
        ("known", &["met", "unmeetable"], 1, stuck),
        ("known", &["unmeetable"], 0, stuck),
        ("known", &["unmeetable", "waiting"], 1, both),
        (
            "reading",
            &[],
            1,
            "waits for the code owners: the changed files are still being read",
        ),
        (
            "unreadable",
            &[],
            1,
            "waits for the code owners: the changed files could not be read",
        ),
        ("known", &["waiting"], 0, "has no verdict at its head"),
    ] {
        let mut owned: Value = serde_json::from_str(view("open", 0, false, approved)).unwrap();
        let rules: Vec<Value> = rules.iter().map(|state| json!({ "state": state })).collect();
        owned["code_owners"] = json!({ "state": state, "awaited": true, "rules": rules });
        (owned["approvals"], owned["approvals_required"]) = (json!(approvals), json!(1));
        let answers = vec![(200, item("in-progress", "", "", true)), (200, leak(owned))];
        let (code, out, err) = status(answers, &NoGit, false);
        assert_eq!(code, 120, "{out}{err}");
        assert!(err.contains(what) && err.contains("merge request !9 "), "{what}: {err}");
    }
    // Approvals nobody can give are not what the step waits for.
    let mut waived: Value = serde_json::from_str(view("open", 0, false, None)).unwrap();
    waived["code_owners"] = json!({ "state": "known", "awaited": true, "rules": [{ "state": "waiting" }] });
    waived["approvals_required"] = json!(1);
    waived["approvals_waived"] = json!(true);
    let answers = vec![(200, item("in-progress", "", "", true)), (200, leak(waived))];
    let (_, out, err) = status(answers, &NoGit, false);
    assert!(err.contains("waits for a code owner to approve its head"), "{out}{err}");
}

/// The request with the required checks `a`, `b`, ... in the states given, none for one never reported.
fn required(states: &[Option<&str>]) -> &'static str {
    let names = ["a", "b", "c"];
    let mut view: Value = serde_json::from_str(checked(false, None, None)).unwrap();
    view["required_checks"] = json!(names[..states.len()]);
    view["statuses"] = json!(names
        .iter()
        .zip(states)
        .filter_map(|(context, state)| state.map(|state| json!({ "context": context, "state": state })))
        .collect::<Vec<_>>());
    leak(view)
}

#[test]
fn a_step_waiting_for_checks_names_them_and_what_to_do_about_each() {
    let fix = |named: &str| format!("{named}: fix the cause, then `tracker step submit SWG-7`");
    let report = |named: &str| format!("{named}: stop and report that the build has not finished");
    for (states, expected, absent) in [
        (&[None][..], vec![report("a (missing)")], "step submit"),
        (&[Some("pending")][..], vec![report("a (pending)")], "step submit"),
        (&[Some("failure")][..], vec![fix("a (failure)")], "stop and report"),
        (
            &[Some("error"), None, Some("pending")][..],
            vec![fix("a (error)"), report("b (missing), c (pending)")],
            "step status",
        ),
    ] {
        let answers = vec![(200, item("in-progress", "", "", true)), (200, required(states))];
        let (code, out, err) = status(answers, &NoGit, false);
        assert_eq!(code, 124, "{out}{err}");
        assert!(err.contains("waits for required checks: "), "{err}");
        for expected in expected {
            assert!(err.contains(&expected), "{expected} in {err}");
        }
        assert!(!err.contains(absent), "{err}");
        assert!(!err.contains("next:"), "{err}");
    }
}

#[test]
fn comments_keep_a_path_and_an_author_on_the_threads_line() {
    let page = leak(json!({
        "merge_request": { "id": MR, "source_branch": OWN_BRANCH },
        "comments": [{ "id": "c1", "thread_root": "", "resolved": 0, "file": "a\nc9", "line": 1, "author_handle": "x\r\ny", "body": "do\nthis" }],
        "next_cursor": "",
    }));
    let (base, _seen) = stub(vec![(200, item("in-progress", "", "", true)), (200, page)]);
    let dir = caller(&base);
    let (code, out, err) = comments(&dir, &OWN);
    assert_eq!(code, 0, "{err}");
    assert_eq!(out, "c1 · a\\u{a}c9:1 · x\\u{d}\\u{a}y · do this\n");
}

#[test]
fn a_step_message_holds_a_check_name_to_one_line() {
    let mut view: Value = serde_json::from_str(checked(false, None, None)).unwrap();
    view["required_checks"] = json!(["a\nnext: rm"]);
    let answers = vec![(200, item("in-progress", "", "", true)), (200, leak(view))];
    let (code, out, err) = status(answers, &NoGit, false);
    assert_eq!(code, 124, "{out}{err}");
    assert!(err.contains("a\\u{a}next: rm (missing)"), "{err}");
    assert_eq!(err.lines().count(), 1, "{err}");
}
