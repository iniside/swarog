//! Tests of the code owners in `mr rules` and `mr set-owners`.

use serde_json::json;

use super::super::mr_fixtures::{body, caller, post};
use crate::test_support::{run, stub};

const REPO: &str = "0123456789abcdef0123456789abcdef";
const RULES: &str = r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3,"path_owners":{"rules":[{"pattern":"Content/Maps/","owners":[{"handle":"Elena Ruiz#3307","may_review":true},{"handle":"diego#1","may_review":false}]},{"pattern":"Tools/","owners":[]},{"pattern":"Docs/","owners":[{"handle":"ula#2","right_unread":true}]}],"revision":4}}"#;
const NO_OWNERS: &str =
    r#"{"review_required":true,"round_limit":2,"approvals_required":1,"override_allowed":true,"revision":3}"#;
const WRITTEN: &str = r#"{"rules":[],"revision":5}"#;

#[test]
fn rules_prints_each_pattern_with_its_owners() {
    let (base, _seen) = stub(vec![(200, RULES)]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "rules", "--repo", REPO]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains(
            "code owners  (list revision 4)\n  Content/Maps/  Elena Ruiz#3307, diego#1 (may no longer review)\n  \
             Tools/  (no owner)\n  Docs/  ula#2 (right to review not read)"
        ),
        "{out}"
    );
}

#[test]
fn set_owners_changes_one_rule_and_keeps_every_other_one() {
    let maps = json!({ "pattern": "Content/Maps/", "owners": ["Elena Ruiz#3307", "diego#1"] });
    let tools = json!({ "pattern": "Tools/", "owners": [] });
    let docs = json!({ "pattern": "Docs/", "owners": ["ula#2"] });
    for (argv, sent) in [
        (
            vec!["content/maps/", "Ann#1", "Bob#2"],
            json!([{ "pattern": "content/maps/", "owners": ["Ann#1", "Bob#2"] }, tools, docs]),
        ),
        (
            vec!["Source/**", "Ann#1"],
            json!([maps, tools, docs, { "pattern": "Source/**", "owners": ["Ann#1"] }]),
        ),
        (vec!["--clear", "Content/Maps/"], json!([tools, docs])),
    ] {
        let (base, seen) = stub(vec![(200, RULES), (200, WRITTEN)]);
        let dir = caller(&base);
        let mut words = vec!["mr", "set-owners", "--repo", REPO];
        words.extend(&argv);
        let (code, _, err) = run(&dir.env(), &words);
        assert_eq!(code, 0, "{argv:?}: {err}");
        seen.recv().unwrap();
        let written = seen.recv().unwrap();
        assert_eq!(written.line, post(&format!("/review/repositories/{REPO}/path-owners")));
        assert_eq!(body(&written), json!({ "rules": sent, "revision": 4 }), "{argv:?}");
    }
}

#[test]
fn patterns_are_folded_one_character_at_a_time() {
    const SIGMAS: &str = r#"{"path_owners":{"rules":[{"pattern":"οδος/","owners":[{"handle":"a#1"}]},{"pattern":"οδοσ/","owners":[{"handle":"b#2"}]}],"revision":4}}"#;
    let (base, seen) = stub(vec![(200, SIGMAS), (200, WRITTEN)]);
    let dir = caller(&base);
    let (code, _, err) = run(&dir.env(), &["mr", "set-owners", "--repo", REPO, "--clear", "ΟΔΟΣ/"]);
    assert_eq!(code, 0, "{err}");
    seen.recv().unwrap();
    let sent = body(&seen.recv().unwrap());
    assert_eq!(sent["rules"], json!([{ "pattern": "οδος/", "owners": ["a#1"] }]));
}

#[test]
fn a_list_that_moved_says_nothing_was_changed_and_what_to_do() {
    let (base, _seen) = stub(vec![(200, RULES), (409, "the code owners changed")]);
    let dir = caller(&base);
    let (code, out, err) = run(&dir.env(), &["mr", "set-owners", "--repo", REPO, "Docs/", "Ann#1"]);
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(
        err.contains("nothing was changed: read the current list with `tracker mr rules`"),
        "{err}"
    );
}

#[test]
fn nothing_is_written_for_a_server_without_owners_an_unlisted_clear_or_a_bad_command() {
    for (rules, argv, reason) in [
        (NO_OWNERS, vec!["Docs/", "Ann#1"], "this server has no code owners"),
        (NO_OWNERS, vec!["--clear", "Docs/"], "this server has no code owners"),
        (RULES, vec!["--clear", "Nothing/"], "no rule has the pattern Nothing/"),
    ] {
        let (base, seen) = stub(vec![(200, rules)]);
        let dir = caller(&base);
        let mut words = vec!["mr", "set-owners", "--repo", REPO];
        words.extend(&argv);
        let (code, _, err) = run(&dir.env(), &words);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains(reason), "{err}");
        seen.recv().unwrap();
        assert!(seen.try_recv().is_err(), "no write is sent");
    }
    for argv in [vec![], vec!["Docs/"], vec!["--clear", "Docs/", "Ann#1"]] {
        let (base, seen) = stub(vec![]);
        let dir = caller(&base);
        let mut words = vec!["mr", "set-owners", "--repo", REPO];
        words.extend(&argv);
        let (code, _, err) = run(&dir.env(), &words);
        assert_eq!(code, 2, "{argv:?}: {err}");
        assert!(seen.try_recv().is_err(), "no request is sent");
    }
}
