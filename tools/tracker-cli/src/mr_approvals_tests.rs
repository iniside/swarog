//! Tests of the approvals per branch in `mr rules` and `mr set-approvals`.

use serde_json::{json, Value};

use super::super::mr_fixtures::{body, caller, lore_caller, post, Scripted};
use super::set_in;
use crate::test_support::{run, stub, TempDir};
use crate::{args, Ctx, Fail};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const MAIN: &str = "11111111111111111111111111111111";
const RELEASE: &str = "22222222222222222222222222222222";
const RULES: &str = r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3,"branch_approvals":{"branches":[{"branch":"11111111111111111111111111111111","approvals":2}],"revision":4}}"#;
const NO_NUMBERS: &str =
    r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3}"#;
const WRITTEN: &str = r#"{"branches":[{"branch":"11111111111111111111111111111111","approvals":2},{"branch":"22222222222222222222222222222222","approvals":0}],"revision":5}"#;

#[test]
fn rules_prints_each_branch_id_with_its_number() {
    let (base, _seen) = stub(vec![(200, RULES)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "rules", "--repo", REPO]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.ends_with(&format!("branch approvals  (list revision 4)\n  {MAIN}  2\n")),
        "{out}"
    );
}

#[test]
fn set_approvals_writes_the_list_just_read_with_one_number_changed() {
    for (argv, sent) in [
        (
            vec![RELEASE, "0"],
            json!([{ "branch": MAIN, "approvals": 2 }, { "branch": RELEASE, "approvals": 0 }]),
        ),
        (vec![MAIN, "3"], json!([{ "branch": MAIN, "approvals": 3 }])),
        (vec!["--clear", MAIN], json!([])),
    ] {
        let (base, seen) = stub(vec![(200, RULES), (200, WRITTEN)]);
        let dir = caller(&base);
        let mut words = vec!["mr", "set-approvals", "--repo", REPO];
        words.extend(&argv);
        let (code, _, err) = run(&dir.env(), &words);
        assert_eq!(code, 0, "{argv:?}: {err}");
        seen.recv().unwrap();
        let written = seen.recv().unwrap();
        assert_eq!(
            written.line,
            post(&format!("/review/repositories/{REPO}/branch-approvals"))
        );
        assert_eq!(body(&written), json!({ "branches": sent, "revision": 4 }), "{argv:?}");
    }
}

#[test]
fn a_list_that_moved_says_nothing_was_changed_and_what_to_do() {
    let (base, _seen) = stub(vec![(200, RULES), (409, "the approvals of the branches changed")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "set-approvals", "--repo", REPO, MAIN, "1"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(
        err.contains("nothing was changed: read the current list with `tracker mr rules`"),
        "{err}"
    );
}

#[test]
fn nothing_is_written_for_a_server_without_the_numbers_an_unlisted_clear_or_a_bad_command() {
    for (rules, argv, reason) in [
        (NO_NUMBERS, vec![MAIN, "1"], "this server has no approvals per branch"),
        (RULES, vec!["--clear", RELEASE], "has no number of its own"),
    ] {
        let (base, seen) = stub(vec![(200, rules)]);
        let dir = caller(&base);
        let mut words = vec!["mr", "set-approvals", "--repo", REPO];
        words.extend(&argv);
        let (code, _, err) = run(&dir.env(), &words);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains(reason), "{err}");
        seen.recv().unwrap();
        assert!(seen.try_recv().is_err(), "no write is sent");
    }
    for argv in [vec![MAIN], vec![MAIN, "two"], vec!["--clear", MAIN, "1"]] {
        let (base, seen) = stub(vec![]);
        let dir = caller(&base);
        let mut words = vec!["mr", "set-approvals", "--repo", REPO];
        words.extend(&argv);
        let (code, _, err) = run(&dir.env(), &words);
        assert_eq!(code, 2, "{argv:?}: {err}");
        assert!(seen.try_recv().is_err(), "no request is sent");
    }
}

fn set(dir: &TempDir, branch: &str, runner: &Scripted) -> Result<(), Fail> {
    let env = dir.env();
    let argv: Vec<String> = ["mr", "set-approvals", "--repo", REPO, branch, "1"]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
    let args = args::parse(&argv).unwrap();
    let ctx = Ctx {
        env: &env,
        json: args.json,
        profile: args.profile.clone(),
        session: args.session.clone(),
        config_dir: args.config_dir.clone(),
    };
    let words: Vec<&str> = args.words.iter().map(String::as_str).collect();
    set_in(&ctx, &args, &words[2..], &mut Vec::new(), runner, None)
}

#[test]
fn a_branch_name_resolves_only_in_a_working_copy_of_the_repository() {
    let (base, seen) = stub(vec![(200, RULES), (200, WRITTEN)]);
    let dir = lore_caller(&base);
    let status = |repository: &str| (0, format!("Repository {repository}\n"));
    let info = (0, format!("Branch release\n  ID: {RELEASE}\n"));
    let runner = Scripted::new(vec![status(REPO), info]);
    set(&dir, "release", &runner).unwrap();
    assert_eq!(runner.commands(), ["status", "branch info release"]);
    seen.recv().unwrap();
    let sent: Value = body(&seen.recv().unwrap());
    assert_eq!(sent["branches"][1], json!({ "branch": RELEASE, "approvals": 1 }));

    let (base, seen) = stub(vec![(200, RULES)]);
    let dir = lore_caller(&base);
    let runner = Scripted::new(vec![status(&"f".repeat(32))]);
    let Err(Fail::Usage(message)) = set(&dir, "release", &runner) else {
        panic!("a name in another working copy is refused");
    };
    assert!(message.contains("pass the branch id"), "{message}");
    seen.recv().unwrap();
    assert!(seen.try_recv().is_err(), "no write is sent");
}
