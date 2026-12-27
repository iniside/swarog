//! `lorehubapi::Changes::build_suggestion` against a real loreserver, `#[ignore]`d as `live_lore.rs`.

use super::changes::file;
use super::live_changes::{changes, named, new_branch};
use super::live_lore::{var, Live};
use super::merges::unix_ms;
use super::*;
use lorehubapi::{
    BuildChange, BuildSuggestion, BuiltChange, ChangeOutcome, ChangeRefusal, Changes, FileAction, PushChange,
    PushOutcome, SuggestionOutcome, SuggestionRefusal,
};

const TEXT: &str = "Texts/one.txt";

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh starts one and runs this"]
async fn a_real_loreserver_takes_each_suggestion_once() {
    let live = Live::connect().await;
    let changes = changes(&live);
    let (repo, _) = live.repository().await;
    let (fork, fork_head) = named(&live, &repo, "fork").await;
    let topic = new_branch(&repo, "browser-suggestion", &fork, &fork_head);
    changes.create_branch(topic.clone()).await.unwrap();
    let head_now = async || named(&live, &repo, "browser-suggestion").await.1;

    let change = async |head: &str, text: &str| {
        let change = BuildChange {
            repository: to_hex(&repo),
            person: "writer".into(),
            token: var("LORE_TEST_WRITE_TOKEN"),
            branch: topic.branch.clone(),
            parent: None,
            head: head.into(),
            message: "Edit".into(),
            files: vec![file(FileAction::Replace, TEXT, Some(text.as_bytes()))],
        };
        changes.build_change(change).await.unwrap()
    };
    let push = async |head: &str, built: &BuiltChange| {
        let push = PushChange {
            repository: to_hex(&repo),
            person: "writer".into(),
            token: var("LORE_TEST_WRITE_TOKEN"),
            branch: topic.branch.clone(),
            head: head.into(),
            revision: built.revision.clone(),
            start_by: unix_ms() + 10_000,
        };
        let pushed = changes.push_change(push).await.unwrap();
        assert_eq!(pushed, PushOutcome::Landed { number: built.number });
    };
    let edited = async |head: &str, text: &str| match change(head, text).await {
        ChangeOutcome::Built(built) => {
            push(head, &built).await;
            built.revision
        }
        refused => panic!("{refused:?}"),
    };
    let suggest = async |comment: &str, head: &str, seen: &str, line: u32, lines: &[&str]| {
        let suggestion = BuildSuggestion {
            repository: to_hex(&repo),
            person: "writer".into(),
            token: var("LORE_TEST_WRITE_TOKEN"),
            branch: topic.branch.clone(),
            head: head.into(),
            path: TEXT.into(),
            seen: seen.into(),
            line,
            lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            message: format!("Apply\n\nFrom comment {comment}."),
        };
        changes.build_suggestion(suggestion).await.unwrap()
    };
    let refused = SuggestionOutcome::Refused;

    let seen = edited(&fork_head, "a\nb\nc\nd\n").await;
    let above = edited(&seen, "0\na\nb\nC\nd\n").await;

    let first = match suggest("one", &above, &seen, 2, &["b", "bb"]).await {
        SuggestionOutcome::Built(built) => built,
        other => panic!("{other:?}"),
    };
    assert_eq!(first.paths, [TEXT]);
    push(&above, &first).await;
    let already = SuggestionOutcome::Already {
        revision: first.revision.clone(),
        head: first.revision.clone(),
    };
    // The new lines begin with the old one, so only the history tells that this was applied.
    assert_eq!(suggest("one", &above, &seen, 2, &["b", "bb"]).await, already);
    assert_eq!(suggest("one", &first.revision, &seen, 2, &["b", "bb"]).await, already);

    let moved = SuggestionRefusal::HeadMoved {
        head: first.revision.clone(),
    };
    assert_eq!(suggest("two", &above, &seen, 4, &[]).await, refused(moved));
    let at_head =
        async |seen: &str, line: u32, lines: &[&str]| suggest("two", &first.revision, seen, line, lines).await;
    let changed = SuggestionRefusal::LineChanged;
    assert_eq!(at_head(&seen, 3, &["x"]).await, refused(changed));
    let elsewhere = var("LORE_TEST_SOURCE");
    assert_eq!(
        at_head(&elsewhere, 1, &["x"]).await,
        refused(SuggestionRefusal::HistoryUnread)
    );
    match at_head(&seen, 4, &[]).await {
        SuggestionOutcome::Built(built) => push(&first.revision, &built).await,
        other => panic!("{other:?}"),
    }

    let same = change(&head_now().await, "0\na\nb\nbb\nC\n").await;
    assert_eq!(same, ChangeOutcome::Refused(ChangeRefusal::NothingChanged));
}
