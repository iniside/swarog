//! One line replaced in memory and pushed to a stock loreserver: `scripts/lore-live-test/loreserver.sh loreclient`.

use super::live_support::*;
use super::*;

fn line_change(branch: Branch, seen: [u8; 32], line: u32, lines: &[&str]) -> LineChange {
    LineChange {
        branch,
        person: "writer".to_owned(),
        message: "suggested".to_owned(),
        path: "Docs/read.md".to_owned(),
        seen,
        line,
        lines: lines.iter().map(|line| (*line).to_owned()).collect(),
        max_bytes: 100,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_line_is_followed_from_an_older_revision_and_replaced() {
    let live = Live::new("line");
    live.write("Docs/read.md", "\u{feff}one\r\ntwo\r\nthree\r\nfour");
    live.write("Docs/binary.bin", [0xff, 0xfe, 0, 1]);
    live.write("Docs/large.txt", "x".repeat(101));
    live.write("Docs/empty.txt", "");
    live.save("base");
    let repository = live.open("writer", WRITE).await;
    let seen = repository.branch_head("main").await.expect("head");
    live.write("Docs/read.md", "\u{feff}zero\r\none\r\ntwo\r\nthree\r\nfour");
    live.save("a line above");

    // Two lines of the same older revision, one after the other; the first one makes two of one.
    for (line, lines) in [(2, &["2", "2.5"][..]), (4, &["4"])] {
        let head = repository.branch_head("main").await.expect("head");
        let change = line_change(head, seen.head, line, lines);
        let built = repository.build_line_change(&change).await.expect("build");
        assert_eq!(built.paths, ["Docs/read.md"]);
        let push = Push {
            source_branch: None,
            target_branch: change.branch.id,
            revision: built.revision,
            onto: built.onto,
            squash_of: None,
            person: change.person.clone(),
            start_by: tokio::time::Instant::now() + Duration::from_secs(30),
            answer_within: Duration::from_secs(30),
        };
        repository.push_change(&push).await.expect("push");
    }
    live.lore(&["sync"]);
    let text = std::fs::read_to_string(live.dir.join("Docs/read.md")).expect("read");
    assert_eq!(text, "\u{feff}zero\r\none\r\n2\r\n2.5\r\nthree\r\n4");

    let head = repository.branch_head("main").await.expect("head");
    let answer = async |change: LineChange| repository.build_line_change(&change).await.expect_err("refused");
    let again = answer(line_change(head.clone(), seen.head, 2, &["2"])).await;
    assert!(matches!(again, LineError::LineChanged), "{again:?}");
    let same = answer(line_change(head.clone(), seen.head, 3, &["three"])).await;
    assert!(matches!(same, LineError::NothingToChange), "{same:?}");
    let beyond = answer(line_change(head.clone(), seen.head, 5, &["x"])).await;
    assert!(matches!(beyond, LineError::NoLine), "{beyond:?}");
    let in_file = async |path: &str| {
        let mut change = line_change(head.clone(), seen.head, 1, &["x"]);
        change.path = path.to_owned();
        answer(change).await
    };
    assert!(matches!(in_file("Docs/binary.bin").await, LineError::NotText));
    assert!(matches!(in_file("Docs/large.txt").await, LineError::TooLarge));
    assert!(matches!(in_file("Docs/empty.txt").await, LineError::NoLine));
    assert!(matches!(
        in_file("Docs/absent.txt").await,
        LineError::File(Reason::Missing)
    ));
    assert!(matches!(
        in_file("docs/read.md").await,
        LineError::File(Reason::OtherCase(_))
    ));
    assert_eq!(repository.branch_head("main").await.expect("head"), head);
}
