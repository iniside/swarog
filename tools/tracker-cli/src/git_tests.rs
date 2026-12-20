use std::process::Command;

use super::{first_parent_with_message, from_top, is_copy, task_commits, Git, GitRunner};
use crate::test_support::TempDir;
use crate::Fail;

struct Log(&'static str);

impl GitRunner for Log {
    fn run(&self, args: &[&str]) -> Result<String, Fail> {
        assert_eq!(
            args,
            [
                "log",
                "--fixed-strings",
                "--regexp-ignore-case",
                "--grep=Task: SWG-7",
                "--format=%x00%H%n%B"
            ]
        );
        Ok(self.0.to_string())
    }
}

#[test]
fn task_commits_pairs_each_sha_with_its_whole_message() {
    let log = Log("\0aaa\nMerge swg-7: x\n\nBody.\n\nTask: SWG-7\n\n\0bbb\nfeat: y\n\nTask: SWG-7\n");
    let commits = task_commits(&log, "SWG-7").unwrap();
    assert_eq!(
        commits,
        [
            ("aaa".to_string(), "Merge swg-7: x\n\nBody.\n\nTask: SWG-7".to_string()),
            ("bbb".to_string(), "feat: y\n\nTask: SWG-7".to_string()),
        ]
    );
    assert!(task_commits(&Log(""), "SWG-7").unwrap().is_empty());
}

#[test]
fn git_runs_only_status_add_commit_and_log() {
    for refused in [&["push"][..], &["checkout", "main"], &["stash"], &[]] {
        assert!(Git(None).run(refused).is_err(), "{refused:?}");
    }
}

const MERGE: &str = "Merge swg-7: feat(x): add x\n\nA hard break  \nthen text.\n\n\nAfter two blank lines.\n\nTask: SWG-7\nAgent: a\nModel: m";

#[test]
fn a_copy_is_the_whole_merge_message_with_any_co_author() {
    assert!(is_copy(MERGE, MERGE));
    assert!(is_copy(&format!("{MERGE}\nCo-Authored-By: X <x@x>"), MERGE));
    assert!(is_copy(
        &format!("{MERGE}\nco-authored-by: Y <y@y>\n"),
        &format!("{MERGE}\nCo-Authored-By: X <x@x>")
    ));
    let cleaned = "Merge swg-7: feat(x): add x\n\nA hard break\nthen text.\n\nAfter two blank lines.\n\nTask: SWG-7\nAgent: a\nModel: m\nCo-Authored-By: X <x@x>";
    assert!(
        is_copy(cleaned, MERGE),
        "git's whitespace cleanup still reads as the copy"
    );
    assert!(
        !is_copy("Merge swg-7: feat(x): add x\n\nTask: SWG-7", MERGE),
        "the subject and the task line alone are not the copy"
    );
    assert!(!is_copy(&MERGE.replace("then text.", "other text."), MERGE));
    assert!(!is_copy(&MERGE.replace("Model: m", "Model: n"), MERGE));
}

/// git in `dir` for the test's own setup, outside the runner's allowed commands.
fn setup(dir: &std::path::Path, args: &[&str]) {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_verbatim_commit_from_a_subfolder_keeps_the_message_and_takes_root_paths() {
    let dir = TempDir::new();
    setup(&dir.path, &["init", "-q"]);
    setup(&dir.path, &["config", "user.name", "t"]);
    setup(&dir.path, &["config", "user.email", "t@t"]);
    setup(&dir.path, &["config", "commit.gpgsign", "false"]);
    let sub = dir.path.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(dir.path.join("a.txt"), "a").unwrap();
    std::fs::write(sub.join("a.txt"), "not this one").unwrap();
    let copy = format!("{MERGE}\nCo-Authored-By: X <x@x>");
    let git = Git(Some(&sub));
    git.run(&["add", "--", &from_top("a.txt")]).unwrap();
    git.run(&["commit", "--cleanup=verbatim", "-m", &copy, "--", &from_top("a.txt")])
        .unwrap();
    let commits = task_commits(&git, "SWG-7").unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].1, copy, "git keeps the message as given");
    assert!(is_copy(&commits[0].1, MERGE));
    let status = git.run(&["status", "--porcelain"]).unwrap();
    assert_eq!(
        status.trim(),
        "?? sub/",
        "the root a.txt was committed, sub/a.txt was not"
    );
}

#[test]
fn first_parent_with_message_finds_the_commit_whose_whole_message_matches_in_real_git() {
    let dir = TempDir::new();
    setup(&dir.path, &["init", "-q"]);
    setup(&dir.path, &["config", "user.name", "t"]);
    setup(&dir.path, &["config", "user.email", "t@t"]);
    setup(&dir.path, &["config", "commit.gpgsign", "false"]);
    let git = Git(Some(&dir.path));
    let wanted = "feat(x): add x (p step 1)\n\nBody.\n\nCo-Authored-By: X <x@x>\n";
    let commits = [
        ("a.txt", "feat(x): add x (p step 1)\n"),
        ("b.txt", wanted),
        ("c.txt", "chore: later\n"),
    ];
    for (name, message) in commits {
        std::fs::write(dir.path.join(name), name).unwrap();
        let file = dir.path.join(format!("{name}.msg"));
        std::fs::write(&file, message).unwrap();
        let file = file.display().to_string();
        git.run(&["add", "--", &from_top(name)]).unwrap();
        git.run(&["commit", "--cleanup=verbatim", "-F", &file, "--", &from_top(name)])
            .unwrap();
    }
    let sha = first_parent_with_message(&git, wanted).unwrap().expect("found");
    let shown = git.run(&["log", "-1", "--format=%B", &sha]).unwrap();
    assert_eq!(shown.trim_end(), wanted.trim_end());
    assert_eq!(
        first_parent_with_message(&git, "feat(x): add x (p step 1)\n\nBody.\n").unwrap(),
        None
    );
}
