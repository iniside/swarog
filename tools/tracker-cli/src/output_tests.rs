//! Tests of what keeps server text from changing what a terminal shows.

use std::io::Write;

use serde_json::{json, Value};

use super::{line, Terminal};
use crate::auth::{self, Tokens};
use crate::config::Settings;
use crate::test_support::{profile, run, stub, TempDir};

fn caller(base: &str) -> TempDir {
    let dir = TempDir::new();
    let store = dir.store();
    store.save_profile("me", &profile(base)).unwrap();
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
    dir
}

fn written(pieces: &[&str]) -> String {
    let mut out = Vec::new();
    {
        let mut terminal = Terminal::new(&mut out);
        for piece in pieces {
            terminal.write_all(piece.as_bytes()).unwrap();
        }
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn a_terminal_keeps_text_and_line_breaks_and_escapes_the_rest() {
    let normal = "Zażółć gęślą jaźń\n\t👨\u{200d}👩\u{200d}👧 ❤\u{fe0f}  next: tracker step status SWG-7\n";
    assert_eq!(written(&[normal]), normal);
    assert_eq!(written(&["a\r\nb\r", "\nc"]), "a\nb\nc");
    assert_eq!(
        written(&["\u{1b}[2J\u{9b}\u{202e}\u{7}a\rb\r"]),
        "\\u{1b}[2J\\u{9b}\\u{202e}\\u{7}a\\u{d}b\\u{d}"
    );
}

fn hostile_item() -> &'static str {
    let answer = json!({
        "item": {
            "key": "SWG-7", "state": "open", "version": 2,
            "title": "Fix\nversion: 9\u{1b}[2J",
            "body": "Zażółć\n\tdrugi wiersz\u{1b}]0;x\u{7}",
        },
        "links": [],
        "comments": [{ "body": "one\r\ntwo\u{202e}" }],
    });
    Box::leak(answer.to_string().into_boxed_str())
}

#[test]
fn hidden_characters_are_escaped_and_subdivision_flags_pass() {
    let flag = "\u{1f3f4}\u{e0067}\u{e0062}\u{e0073}\u{e0063}\u{e0074}\u{e007f}";
    let normal = format!("{flag} 👨\u{200d}👩 \u{1f3f4}");
    assert_eq!(written(&[&normal]), normal);
    assert_eq!(line(&normal), normal);
    for (hidden, shown) in [
        ("so\u{ad}ft\u{180e}", "so\\u{ad}ft\\u{180e}"),
        ("a\u{e0041}\u{e007f}", "a\\u{e0041}\\u{e007f}"),
        (
            "\u{1f3f4}\u{e0067}\u{e0062}\u{e007f}",
            "\u{1f3f4}\\u{e0067}\\u{e0062}\\u{e007f}",
        ),
        (
            "\u{1f3f4}\u{e0068}\u{e0069}\u{e0020}\u{e0079}\u{e007f}",
            "\u{1f3f4}\\u{e0068}\\u{e0069}\\u{e0020}\\u{e0079}\\u{e007f}",
        ),
    ] {
        assert_eq!(written(&[hidden]), shown);
        assert_eq!(line(hidden), shown);
    }
}

/// [`caller`] with the project TRK as the profile's own.
fn project_caller(base: &str) -> TempDir {
    let dir = caller(base);
    let store = dir.store();
    let mut me = store.profile("me").unwrap().unwrap();
    me.project = Some("TRK".into());
    me.projects
        .insert("TRK".into(), "0b0b0b0b-0000-4000-8000-000000000001".into());
    store.save_profile("me", &me).unwrap();
    dir
}

fn leak(value: Value) -> &'static str {
    Box::leak(value.to_string().into_boxed_str())
}

/// Runs `argv` in text mode against `answers`: the output of a command that succeeded.
fn printed(answers: Vec<Value>, argv: &[&str]) -> String {
    let (base, _seen) = stub(answers.into_iter().map(|answer| (200, leak(answer))).collect());
    let dir = project_caller(&base);
    let (code, out, err) = run(&dir.env(), argv);
    assert_eq!(code, 0, "{argv:?}: {out}{err}");
    out
}

#[test]
fn a_milestone_a_roadmap_and_an_area_are_found_by_a_name_with_a_hidden_character() {
    const NAME: &str = "עבודה\u{200f} two";
    let milestone =
        json!({ "milestone": { "id": "m-1", "title": NAME, "state": "open", "version": 1 }, "done": 0, "total": 0 });
    let out = printed(
        vec![json!({ "milestones": [milestone] }), json!({ "row": milestone })],
        &["milestone", "show", NAME],
    );
    assert!(out.contains("עבודה\\u{200f} two"), "{out}");

    let roadmap = json!({ "roadmap": { "id": "r-1", "name": NAME, "state": "open", "version": 1 } });
    let out = printed(
        vec![json!({ "roadmaps": [roadmap] }), json!({ "row": roadmap })],
        &["roadmap", "show", NAME],
    );
    assert!(out.contains("עבודה\\u{200f} two"), "{out}");

    let (base, seen) = stub(vec![
        (200, leak(json!({ "areas": [{ "id": "a-1", "name": NAME }] }))),
        (200, leak(json!({ "created": { "key": "TRK-1", "title": NAME } }))),
    ]);
    let dir = project_caller(&base);
    let (code, out, err) = run(
        &dir.env(),
        &["create", "t", "--type", "bug", "--area", NAME, "--no-claim"],
    );
    assert_eq!(code, 0, "{out}{err}");
    seen.recv().unwrap();
    let sent: Value = serde_json::from_str(&seen.recv().unwrap().body).unwrap();
    assert_eq!(sent["area"], "a-1");
}

/// Each printing command against answers whose strings carry a line break: no line of its output starts with what
/// follows the break.
#[test]
fn no_server_string_starts_a_line_of_its_own() {
    let bad = |name: &str| format!("{name}\nFORGED");
    let item = json!({ "key": bad("TRK-1"), "state": bad("open"), "title": bad("title"), "priority": bad("now"), "version": 1,
        "item_type": bad("bug"), "owner": bad("o"), "claimed_for": bad("c"), "claim_expires_at": bad("t"),
        "milestone": { "title": bad("m") } });
    let milestone = json!({ "milestone": { "id": "m-1", "title": bad("m"), "state": bad("open"), "due_date": bad("d"),
        "version": 1, "roadmap": { "name": bad("r") } }, "done": 0, "total": 1,
        "not_done": [{ "count": 1, "state": bad("open") }],
        "top": [{ "key": bad("k"), "state": bad("s"), "priority": bad("p"), "title": bad("t") }] });
    let roadmap = json!({ "roadmap": { "id": "r-1", "name": bad("r"), "state": bad("open"), "version": 1 },
        "next_due": { "due_date": bad("d"), "title": bad("t") } });
    let plans = json!([{ "slug": bad("s"), "status": bad("st"), "addressed": [bad("a")] }]);
    let activity = json!([{ "at": bad("at"), "actor": bad("who"), "item": bad("i"), "model": bad("m"),
        "on_behalf_of": bad("b"), "changes": { "title": [bad("old"), bad("new")] } }]);
    let commit = json!({ "signature": bad("s"), "seen_at": bad("t"), "model": bad("m"), "subject": bad("subject") });
    let document = json!({ "slug": bad("s"), "status": bad("st"), "title": bad("t"), "version": 1, "doc_type": bad("d"),
        "updated_at": bad("u"), "status_change": { "from_status": bad("f"), "status": bad("s"), "changed_at": bad("a"),
        "changed_by": bad("b") } });
    let view = json!({ "merge_request": { "id": bad("mr-1"), "number": 1, "title": bad("title"), "state": bad("open"),
            "source_branch": bad("sb"), "target_branch": bad("tb"), "source_head": bad("h") },
        "reviewers": [{ "handle": bad("h"), "state": bad("s"), "reviewed_head": "a", "model": bad("m"), "agent_type": bad("a") }],
        "comments": [], "next_cursor": "", "merge_blockers": [bad("blocker")], "required_checks": [bad("build")],
        "statuses": [{ "context": bad("lint"), "state": bad("success"), "description": bad("d"), "url": bad("u") }],
        "override_head": bad("o"), "override_reason": "r" });
    let listed = json!({ "items": [view["merge_request"]], "next_cursor": "" });
    let rules = json!({ "revision": 1, "required_checks": { "contexts": [bad("build")], "revision": 1 } });
    let project = json!({ "key": bad("TRK"), "name": bad("n"), "repository": bad("r"), "actions": [bad("a")] });
    let step = json!({ "item": { "key": "TRK-1", "state": bad("s"), "title": bad("t"), "area": "" },
        "plan_step": { "document": bad("d"), "step_id": bad("1"), "tags": [bad("tag")], "version": 1 }, "links": [] });
    let agent = json!({ "id": "a-1", "handle": bad("h"), "display_name": bad("d"), "suspended": false,
        "suspendedBy": "none" });
    for (argv, answers) in [
        (
            vec!["show", "TRK-1"],
            vec![json!({ "item": item, "links": [], "comments": [] })],
        ),
        (vec!["list"], vec![json!({ "items": [item] })]),
        (vec!["ready"], vec![json!({ "items": [item] })]),
        (vec!["mine"], vec![json!({ "items": [item] })]),
        (
            vec!["decisions"],
            vec![json!({ "decisions": [{ "decided_at": bad("t"), "decided_by": bad("b"), "item": bad("i") }] })],
        ),
        (vec!["milestone", "list"], vec![json!({ "milestones": [milestone] })]),
        (
            vec!["milestone", "show", "0b0b0b0b-0000-4000-8000-000000000009"],
            vec![json!({ "row": milestone, "plans": plans, "activity": activity })],
        ),
        (
            vec!["roadmap", "list"],
            vec![json!({ "roadmaps": [roadmap], "no_roadmap": [milestone] })],
        ),
        (
            vec!["roadmap", "show", "0b0b0b0b-0000-4000-8000-000000000009"],
            vec![json!({ "row": roadmap, "milestones": [milestone] })],
        ),
        (vec!["project", "show"], vec![project]),
        (vec!["commits"], vec![json!({ "commits": [commit] })]),
        (
            vec!["doc", "show", "s"],
            vec![json!({ "document": document, "commits": [commit],
            "steps": [{ "id": bad("1"), "key": bad("k"), "state": bad("s"), "title": bad("t"), "claimed_for": bad("c") }] })],
        ),
        (vec!["doc", "list"], vec![json!({ "documents": [document] })]),
        (
            vec!["doc", "history", "s"],
            vec![
                json!({ "revisions": [{ "version": 1, "at": bad("a"), "author": bad("b"),
            "model": bad("m"), "title": bad("t"), "on_behalf_of": bad("o") }] }),
            ],
        ),
        (vec!["step", "show", "TRK-1"], vec![step]),
        (vec!["agent", "list"], vec![json!([agent])]),
        (vec!["mr", "list", "--repo", "r"], vec![listed, view.clone()]),
        (vec!["mr", "show", "mr-1"], vec![view.clone()]),
        (vec!["mr", "rules", "--repo", "r"], vec![rules]),
    ] {
        let out = printed(answers, &argv);
        assert!(out.contains("\\u{a}FORGED"), "{argv:?}: {out}");
        assert!(
            !out.lines().any(|held| held.trim_start().starts_with("FORGED")),
            "{argv:?}: {out}"
        );
    }
}

#[test]
fn a_command_prints_titles_on_one_line_and_bodies_with_theirs() {
    let (base, _seen) = stub(vec![(200, hostile_item())]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["show", "SWG-7"]);
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Fix\\u{a}version: 9\\u{1b}[2J"), "{out}");
    assert!(out.contains("Zażółć\n\tdrugi wiersz\\u{1b}]0;x\\u{7}\n"), "{out}");
    assert!(out.contains("comment: one\ntwo\\u{202e}"), "{out}");
    assert!(
        !out.chars().any(|c| matches!(c, '\u{1b}' | '\u{7}' | '\r' | '\u{202e}')),
        "{out:?}"
    );
}

#[test]
fn json_output_is_the_answer_as_sent() {
    let (base, _seen) = stub(vec![(200, hostile_item())]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["--json", "show", "SWG-7"]);
    assert_eq!(code, 0, "{err}");
    assert_eq!(
        serde_json::from_str::<Value>(&out).unwrap(),
        serde_json::from_str::<Value>(hostile_item()).unwrap()
    );
}

#[test]
fn server_error_text_is_escaped() {
    let (base, _seen) = stub(vec![(403, "no\u{1b}[31m\nsecond line")]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["show", "SWG-7"]);
    assert_eq!(code, 1, "{err}");
    assert_eq!(err, "no\\u{1b}[31m\nsecond line\n");
}

/// A command reaches the terminal only through the writers `run` is given: nothing outside `main` opens the
/// process's own.
#[test]
fn no_source_writes_to_the_process_streams_around_run() {
    let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut read = 0;
    for entry in std::fs::read_dir(source).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name.ends_with("_tests.rs") {
            continue;
        }
        let mut text = std::fs::read_to_string(&path).unwrap();
        if name == "main.rs" {
            text = text.replacen(
                "run(&argv, &env, &mut std::io::stdout(), &mut std::io::stderr())",
                "",
                1,
            );
        }
        for way in [
            "print!",
            "println!",
            "eprint!",
            "eprintln!",
            "stdout()",
            "stderr()",
            "dbg!",
        ] {
            assert!(
                !text.contains(way),
                "{name} has `{way}`: write to the command's `out` or `err`"
            );
        }
        read += 1;
    }
    assert!(read > 30, "{read} sources read");
}
