//! Squashes built and pushed against a stock loreserver: `scripts/lore-live-test/loreserver.sh loreclient`. Each is
//! compared with the merge of the same two heads.

use super::live_support::*;
use super::*;

/// The nodes of a [`picture`] with their content, mode and metadata, without whose revision they are from.
fn tree(picture: &[String]) -> Vec<&str> {
    let nodes = picture
        .iter()
        .filter(|line| line.starts_with('/') || line.starts_with("link "));
    nodes
        .map(|line| line.split(" history ").next().expect("a node"))
        .collect()
}

fn hex(revision: [u8; 32]) -> String {
    revision.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_takes_a_squash_with_the_tree_of_the_merge() {
    let live = Live::new("squash");
    let lines = |first: &str, last: &str| format!("{first}\ntwo\nthree\nfour\nfive\nsix\n{last}\n");
    live.write("both.txt", lines("one", "seven"));
    live.write("gone.txt", "gone\n");
    live.write("tagged.txt", "tagged\n");
    live.write("moved by main.txt", "moved\n");
    live.write("Folder/inner.bin", [0u8, 159, 146, 150]);
    live.write("target.txt", "target\n");
    live.save("base");

    live.branch("main", "source");
    live.write("both.txt", lines("first", "seven"));
    live.write("New/added.bin", [0u8, 1, 2, 255]);
    live.write("tagged.txt", "tagged again\n");
    live.write("moved by main.txt", "changed\n");
    live.remove("gone.txt");
    live.rename("Folder", "Renamed");
    live.lore(&["stage", "--scan", "--case", "rename", "."]);
    live.lore(&["file", "metadata", "set", "tagged.txt", "origin", "studio"]);
    live.lore(&["file", "metadata", "set", "moved by main.txt", "origin", "studio"]);
    live.commit("source");
    live.write("New/added.bin", [0u8, 1, 2, 3]);
    live.save("source again");

    live.branch("main", "other");
    live.write("other.txt", "other\n");
    live.save("other");

    live.switch("main");
    live.write("both.txt", lines("one", "last"));
    live.write("target.txt", "changed\n");
    live.lore(&["stage", "--scan", "."]);
    live.rename("moved by main.txt", "elsewhere.txt");
    live.lore(&["stage", "move", "moved by main.txt", "elsewhere.txt"]);
    live.commit("main");

    let repository = live.open("writer", WRITE).await;
    let mut merge = merge_of(&repository, "source", "main").await;
    let merged = repository.build_merge(&merge).await.expect("build a merge");
    merge.squash = true;
    let built = repository.build_merge(&merge).await.expect("build a squash");
    assert_eq!(built.paths, merged.paths);
    assert_eq!((built.onto, merged.onto), (merge.target.head, merge.target.head));
    assert_ne!(built.revision, merged.revision);

    // Neither form is taken for the other.
    let plain = Merge {
        squash: false,
        ..merge.clone()
    };
    for push in [push_of(&plain, &built), push_of(&merge, &merged)] {
        let refused = repository.push_merge(&push).await;
        assert!(
            matches!(refused, Err(PushError::NotSent(PushRefusal::NotAMerge(_)))),
            "{refused:?}"
        );
    }

    // A lock of somebody else on the source branch is in the way of a squash too.
    let push = push_of(&merge, &built);
    let other = token("other", WRITE, "*");
    live.switch("source");
    live.lore_as(&other, &["lock", "acquire", "--branch", "source", "moved by main.txt"]);
    let refused = repository.push_merge(&push).await;
    let Err(PushError::NotSent(PushRefusal::Locked(locks))) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(
        (locks[0].path.as_str(), locks[0].branch),
        ("moved by main.txt", merge.source.id)
    );
    live.lore_as(&other, &["lock", "release", "--branch", "source", "moved by main.txt"]);

    live.switch("main");

    let landed = repository.push_merge(&push).await.expect("push");
    let pushed = Landed {
        revision: built.revision,
        number: built.number,
    };
    assert_eq!(landed, pushed, "loreserver holds another revision than the built one");
    let again = repository.push_merge(&push).await.expect("push again");
    assert_eq!(again, pushed);

    let reader = live.open("reader", "read").await;
    let head = reader.branch_head("main").await.expect("head");
    assert_eq!(head.head, built.revision);
    let (ours, theirs) = (
        picture(&reader, built.revision).await,
        picture(&repository, merged.revision).await,
    );
    assert_eq!(tree(&ours), tree(&theirs), "the squash holds what the merge would");
    assert!(ours.iter().any(|line| line.starts_with("/elsewhere.txt ")), "{ours:#?}");
    let onto = picture(&reader, merge.target.head).await;
    let number = |picture: &[String]| -> u64 {
        let number = picture[0].split(' ').nth(1).expect("a number");
        number.parse().expect("a number")
    };
    assert_eq!(number(&ours), number(&onto) + 1);
    assert!(
        ours[0].contains(&hex(merge.target.head)) && ours[0].contains(&hex([0; 32])),
        "one parent, the target's head: {}",
        ours[0]
    );
    let source = hex(merge.source.head);
    assert!(!ours.iter().any(|line| line.contains(&source)), "{ours:#?}");
    assert!(theirs[0].contains(&source), "{}", theirs[0]);

    // The next merge of another branch, and the CLI on top of both.
    let next = merge_of(&repository, "other", "main").await;
    let built = repository.build_merge(&next).await.expect("build the next");
    assert_eq!(built.paths, ["other.txt"]);
    repository
        .push_merge(&push_of(&next, &built))
        .await
        .expect("push the next");
    live.lore(&["sync"]);
    let text = std::fs::read_to_string(live.dir.join("both.txt")).expect("both.txt");
    assert_eq!(text.replace("\r\n", "\n"), lines("first", "last"));
    assert!(live.dir.join("other.txt").exists() && live.dir.join("Renamed/inner.bin").exists());
    live.write("target.txt", "after\n");
    live.save("after the squash");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_refuses_a_squash_onto_a_moved_target() {
    let live = Live::new("squash-moved");
    live.write("a.txt", "a\n");
    live.write("b.txt", "b\n");
    live.save("base");
    live.branch("main", "source");
    live.write("a.txt", "changed\n");
    live.save("source");
    live.switch("main");

    let repository = live.open("writer", WRITE).await;
    let mut merge = merge_of(&repository, "source", "main").await;
    merge.squash = true;
    let built = repository.build_merge(&merge).await.expect("build");
    let push = push_of(&merge, &built);
    live.write("b.txt", "moved on\n");
    live.save("moved on");
    let head = repository.branch_head("main").await.expect("head");
    // The head can move between the check and the push: loreserver refuses by itself and rewrites nothing.
    let refused = repository.send_push_scoped(&push).await;
    assert!(
        matches!(refused, Err(PushError::Refused(PushRefusal::Moved))),
        "{refused:?}"
    );
    assert_eq!(repository.branch_head("main").await.expect("head"), head);
}
