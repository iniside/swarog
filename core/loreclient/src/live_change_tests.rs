//! Files changed in memory and pushed to a stock loreserver: `scripts/lore-live-test/loreserver.sh loreclient`.
//! The `lore` CLI makes the revisions ours are compared with.

use lore_base::types::Address;
use lore_revision::node::{Node, NodeFileMode, NodeFlags, ROOT_NODE};
use lore_revision::state::Content;
use lore_storage::hash::hash_string;

use super::live_support::*;
use super::*;

fn delete(path: &str) -> FileChange {
    file(path, Action::Delete)
}

/// The content of `node` as one that is stored already.
fn stored(node: &Node) -> Contents {
    Contents::Stored {
        hash: node.address.hash.into(),
        file: node.address.context.into(),
        size: node.size,
    }
}

async fn change_of(repository: &Repository, branch: &str, files: Vec<FileChange>) -> Change {
    change_on(repository.branch_head(branch).await.expect("branch"), files)
}

/// Pushes what was built, and fails when loreserver stores it as another revision.
async fn push(repository: &Repository, change: &Change, built: &Built) {
    let landed = repository
        .push_change(&push_change_of(change, built))
        .await
        .expect("push");
    assert_eq!((landed.revision, landed.number), (built.revision, built.number));
}

async fn land(repository: &Repository, branch: &str, files: Vec<FileChange>) -> Built {
    let change = change_of(repository, branch, files).await;
    let built = repository.build_change(&change).await.expect("build");
    push(repository, &change, &built).await;
    assert_eq!(repository.branch_head(branch).await.expect("head").head, built.revision);
    built
}

async fn node_at(repository: &Repository, revision: [u8; 32], path: &str) -> Node {
    let reading = async {
        let state = repository.state(revision.into()).await.expect("revision");
        state.find_node(repository.lore.clone(), path).await.expect(path)
    };
    LORE_CONTEXT.scope(repository.context.clone(), Box::pin(reading)).await
}

/// Bytes that do not compress, enough for several fragments.
fn large(seed: u64) -> Vec<u8> {
    let next = |state: &mut u64| {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        Some((*state >> 33) as u8)
    };
    std::iter::repeat_n((), 700 * 1024)
        .scan(seed, |state, ()| next(state))
        .collect()
}

fn refusal(path: &str, reason: Reason) -> Refusal {
    Refusal {
        path: path.to_owned(),
        reason,
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_is_the_one_the_cli_makes() {
    let live = Live::new("change");
    live.write("Docs/read.md", "read\n");
    live.write("Docs/Deep/level.bin", large(1));
    live.write("Docs/Deep/kept.txt", "kept\n");
    live.write("Solo/only.txt", "only\n");
    live.write("gone.txt", "gone\n");
    live.write("tagged.txt", "tagged\n");
    live.write("filled.txt", "");
    live.write("emptied.txt", "full\n");
    live.lore(&["stage", "--scan", "."]);
    live.lore(&["file", "metadata", "set", "tagged.txt", "origin", "studio"]);
    live.lore(&["file", "unmergeable", "set", "Docs/read.md"]);
    live.commit("base");

    live.branch("main", "by-cli");
    live.write("Docs/read.md", "read again\r\n");
    live.write("Docs/Deep/level.bin", large(2));
    live.write("tagged.txt", "tagged again\n");
    live.write("filled.txt", "filled\n");
    live.write("emptied.txt", "");
    live.remove("gone.txt");
    live.remove("Solo/only.txt");
    let writer = token("writer", WRITE, "*");
    live.lore(&["stage", "--scan", "."]);
    live.lore_as(&writer, &["commit", "changed"]);
    live.lore_as(&writer, &["push"]);

    let repository = live.open("writer", WRITE).await;
    let before = repository.branch_head("main").await.expect("head");
    let built = land(
        &repository,
        "main",
        vec![
            replace("tagged.txt", "tagged again\n"),
            replace("Docs/read.md", "read again\r\n"),
            replace("Docs/Deep/level.bin", large(2)),
            replace("filled.txt", "filled\n"),
            replace("emptied.txt", ""),
            delete("gone.txt"),
            delete("Solo/only.txt"),
        ],
    )
    .await;
    assert_eq!(built.onto, before.head);
    assert_eq!(
        built.paths,
        [
            "Docs/Deep/level.bin",
            "Docs/read.md",
            "Solo/only.txt",
            "emptied.txt",
            "filled.txt",
            "gone.txt",
            "tagged.txt"
        ]
    );

    let reader = live.open("reader", "read").await;
    let by_cli = reader.branch_head("by-cli").await.expect("head").head;
    assert_ne!(by_cli, built.revision, "compared with itself");
    assert_same(&reader, built.revision, by_cli, &[]).await;
    let solo = node_at(&reader, built.revision, "Solo").await;
    assert!(solo.is_directory(), "the emptied folder is gone");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_adds_files_the_cli_reads() {
    let live = Live::new("added");
    live.write("Docs/read.md", "read\n");
    live.save("base");
    let files = [
        ("Docs/new.md", b"new\n".to_vec()),
        ("New/Deep/level.bin", large(3)),
        ("New/second.txt", b"second\r\n".to_vec()),
        ("empty.txt", Vec::new()),
    ];
    live.branch("main", "by-cli");
    for (path, bytes) in &files {
        live.write(path, bytes);
    }
    let writer = token("writer", WRITE, "*");
    live.lore(&["stage", "--scan", "."]);
    live.lore_as(&writer, &["commit", "changed"]);
    live.lore_as(&writer, &["push"]);
    live.branch("main", "stored");
    live.switch("main");

    // Content that is stored already, under the ids the CLI gave: the same revision.
    let repository = live.open("writer", WRITE).await;
    let by_cli = repository.branch_head("by-cli").await.expect("head").head;
    let mut same = Vec::new();
    for (path, _) in &files {
        let node = node_at(&repository, by_cli, path).await;
        same.push(file(path, Action::Add(stored(&node))));
    }
    let built = land(&repository, "stored", same).await;
    let paths = [
        "Docs/new.md",
        "New",
        "New/Deep",
        "New/Deep/level.bin",
        "New/second.txt",
        "empty.txt",
    ];
    assert_eq!(built.paths, paths);
    assert_same(&repository, built.revision, by_cli, &[]).await;

    let new = files.iter().map(|(path, bytes)| add(path, bytes)).collect();
    let built = land(&repository, "main", new).await;
    assert_eq!(built.paths, paths);
    let mut ids = std::collections::HashSet::new();
    for (path, bytes) in &files {
        let node = node_at(&repository, built.revision, path).await;
        assert_eq!(node.size, bytes.len() as u64, "{path}");
        assert!(
            !node.address.context.is_zero() && ids.insert(node.address.context),
            "{path}"
        );
    }

    live.lore(&["sync"]);
    for (path, bytes) in &files {
        assert!(&std::fs::read(live.dir.join(path)).expect(path) == bytes, "{path}");
    }
    live.write("New/second.txt", "third\n");
    live.save("on top");
    let history = live.lore(&["file", "history", "New/second.txt"]);
    assert!(history.contains("changed") && history.contains("on top"), "{history}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_names_every_refusal() {
    let library = Live::new("change-library");
    library.write("lib.txt", "1\n");
    library.save("one");
    let live = Live::new("refused");
    live.write("Docs/read.md", "read\n");
    live.write("Docs/other.md", "other\n");
    live.write("a.txt", "a\n");
    live.write("b.txt", "b\n");
    live.save("base");
    live.lore(&["link", "add", "Lib", &library.name, "/"]);
    live.commit("link");

    let repository = live.open("writer", WRITE).await;
    let before = repository.branch_head("main").await.expect("head");
    let b = node_at(&repository, before.head, "b.txt").await;
    let long = "n".repeat(1001);
    let cases = [
        (add(".lore/config", "x"), Reason::Name),
        (add("Docs/.LORE", "x"), Reason::Name),
        (add("Docs//x", "x"), Reason::Name),
        (add("/x", "x"), Reason::Name),
        (add("", "x"), Reason::Name),
        (add("../x", "x"), Reason::Name),
        (add("Docs\\x", "x"), Reason::Name),
        (add("trailing.", "x"), Reason::Name),
        (add("trailing ", "x"), Reason::Name),
        (add("a:b", "x"), Reason::Name),
        (add(&long, "x"), Reason::Name),
        (add("Lib/new.txt", "x"), Reason::Link),
        (replace("Lib/lib.txt", "x"), Reason::Link),
        (delete("Lib"), Reason::Link),
        (replace("absent.txt", "x"), Reason::Missing),
        (delete("Docs/absent.txt"), Reason::Missing),
        (delete("Absent/absent.txt"), Reason::Missing),
        (add("a.txt", "x"), Reason::Exists),
        (add("A.txt", "x"), Reason::Repeated),
        (replace("docs/any.md", "x"), Reason::OtherCase("Docs".to_owned())),
        (delete("Docs/READ.md"), Reason::OtherCase("Docs/read.md".to_owned())),
        (add("docs/new.txt", "x"), Reason::OtherCase("Docs".to_owned())),
        (add("Docs", "x"), Reason::Folder),
        (
            add("Docs/read.md/x", "x"),
            Reason::InsideFile("Docs/read.md".to_owned()),
        ),
        (file("b.txt", Action::Add(stored(&b))), Reason::Exists),
        (file("Docs/copy.txt", Action::Replace(stored(&b))), Reason::Missing),
        (file("Docs/other.md", Action::Replace(stored(&b))), Reason::Content),
        (
            file(
                "zero.txt",
                Action::Add(Contents::Stored {
                    hash: [0; 32],
                    file: [1; 16],
                    size: 1,
                }),
            ),
            Reason::Content,
        ),
    ];
    let expected: Vec<Refusal> = cases
        .iter()
        .map(|(file, reason)| refusal(&file.path, reason.clone()))
        .collect();
    let mut files = vec![add("fine.txt", "fine\n")];
    files.extend(cases.into_iter().map(|(file, _)| file));
    let change = change_of(&repository, "main", files).await;
    let Err(ChangeError::Refused(refused)) = repository.build_change(&change).await else {
        panic!("not refused");
    };
    assert_eq!(refused, expected);

    // What the same change adds stands in the way as what is there does.
    let files = vec![
        add("New/x", "x"),
        add("new/y", "y"),
        add("New", "z"),
        add("New/x/y", "y"),
        delete("a.txt"),
        add("a.txt/b", "b"),
    ];
    let change = change_of(&repository, "main", files).await;
    let Err(ChangeError::Refused(refused)) = repository.build_change(&change).await else {
        panic!("not refused");
    };
    let expected = [
        refusal("new/y", Reason::OtherCase("New".to_owned())),
        refusal("New", Reason::Folder),
        refusal("New/x/y", Reason::InsideFile("New/x".to_owned())),
        refusal("a.txt/b", Reason::InsideFile("a.txt".to_owned())),
    ];
    assert_eq!(refused, expected);

    for files in [vec![], vec![replace("a.txt", "a\n")]] {
        let change = change_of(&repository, "main", files).await;
        let built = repository.build_change(&change).await;
        assert!(matches!(built, Err(ChangeError::NothingToChange)), "{built:?}");
    }
    let absent = Contents::Stored {
        hash: [7; 32],
        file: [1; 16],
        size: 5,
    };
    let change = change_of(&repository, "main", vec![file("absent.txt", Action::Add(absent))]).await;
    let Err(ChangeError::Refused(refused)) = repository.build_change(&change).await else {
        panic!("not refused");
    };
    assert_eq!(refused, [refusal("absent.txt", Reason::NotStored)]);
    assert_eq!(repository.branch_head("main").await.expect("head"), before);

    // A file that stays as it is does not hold up the others.
    let built = land(
        &repository,
        "main",
        vec![replace("a.txt", "a\n"), replace("b.txt", "c\n")],
    )
    .await;
    assert_eq!(built.paths, ["b.txt"]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_adds_no_name_windows_cannot_hold() {
    let live = Live::new("windows-names");
    live.write("a.txt", "a\n");
    live.save("base");
    let repository = live.open("writer", WRITE).await;
    let names = [
        "CON",
        "nul",
        "Aux.txt",
        "prn.tar.gz",
        "com1",
        "LPT9.log",
        "COM\u{b9}",
        "NUL .txt",
        "conout$",
        "a<b",
        "a>b",
        "ab:c",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "a\tb",
        "a\u{7f}",
    ];
    let folders: Vec<String> = names.iter().map(|name| format!("{name}/x")).collect();
    let paths = || names.iter().copied().chain(folders.iter().map(String::as_str));
    let change = change_of(&repository, "main", paths().map(|path| add(path, "x")).collect()).await;
    let Err(ChangeError::Refused(refused)) = repository.build_change(&change).await else {
        panic!("not refused");
    };
    let expected: Vec<Refusal> = paths()
        .map(|path| refusal(path, Reason::Windows(path.trim_end_matches("/x").to_owned())))
        .collect();
    assert_eq!(refused, expected);

    let near = [
        "CONSOLE",
        "com",
        "com10",
        "COM0x",
        "null.txt",
        "a.con",
        ".hidden",
        "ä ö.txt",
    ];
    let files: Vec<FileChange> = near.iter().map(|name| add(name, "x")).collect();
    let mut built = land(&repository, "main", files).await;
    built.paths.sort();
    let mut near = near.to_vec();
    near.sort_unstable();
    assert_eq!(built.paths, near);

    // Such a name that is there already can be changed, deleted and added into.
    let change = change_of(&repository, "main", vec![]).await;
    let naming = async {
        let tree = repository.state(change.branch.head.into()).await.expect("revision");
        let folder = Node {
            name_hash: hash_string("aux"),
            ..Default::default()
        };
        let added = tree.node_add_staged(repository.lore.clone(), ROOT_NODE, folder, "aux");
        let folder = added.await.expect("folder");
        let node = Node {
            name_hash: hash_string("nul.txt"),
            flags: NodeFlags::File.bits(),
            address: Address {
                hash: Hash::default(),
                context: [9; 16].into(),
            },
            ..Default::default()
        };
        let added = tree.node_add_staged(repository.lore.clone(), folder, node, "nul.txt");
        added.await.expect("file");
        repository.commit_tree(&change, tree, vec![]).await
    };
    let named = LORE_CONTEXT.scope(repository.context.clone(), Box::pin(naming)).await;
    push(&repository, &change, &named.expect("commit")).await;
    land(
        &repository,
        "main",
        vec![replace("aux/nul.txt", "x"), add("aux/fine.txt", "x")],
    )
    .await;
    land(&repository, "main", vec![delete("aux/nul.txt")]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_keeps_the_id_and_the_executable_bit() {
    let live = Live::new("executable");
    live.write("Tools/run.sh", "one\n");
    live.save("base");
    let repository = live.open("writer", WRITE).await;

    // The CLI cannot set the bit on Windows.
    let change = change_of(&repository, "main", vec![]).await;
    let marking = async {
        let lore = &repository.lore;
        let tree = repository.state(change.branch.head.into()).await.expect("revision");
        let mut id = ROOT_NODE;
        for name in ["Tools", "run.sh"] {
            let found = tree.find_subnode(lore.clone(), id, hash_string(name)).await;
            id = found.expect(name);
        }
        let node = tree.node(lore.clone(), id).await.expect("node");
        let content = Content {
            mode: NodeFileMode::Executable.bits(),
            size: node.size,
            address: node.address,
        };
        tree.node_modify_staged(lore, id, &content).await.expect("mode");
        repository
            .commit_tree(&change, tree, vec!["Tools/run.sh".to_owned()])
            .await
    };
    let marked = LORE_CONTEXT.scope(repository.context.clone(), Box::pin(marking)).await;
    let marked = marked.expect("commit");
    push(&repository, &change, &marked).await;
    let before = node_at(&repository, marked.revision, "Tools/run.sh").await;
    assert_eq!(before.mode, NodeFileMode::Executable.bits());

    let built = land(&repository, "main", vec![replace("Tools/run.sh", "two\n")]).await;
    let after = node_at(&repository, built.revision, "Tools/run.sh").await;
    assert_eq!(
        (after.mode, after.address.context),
        (before.mode, before.address.context)
    );
    assert_ne!(after.address.hash, before.address.hash);

    // A file added again under the name of a deleted one is another file.
    land(&repository, "main", vec![delete("Tools/run.sh")]).await;
    let built = land(&repository, "main", vec![add("Tools/run.sh", "two\n")]).await;
    let again = node_at(&repository, built.revision, "Tools/run.sh").await;
    assert_ne!(again.address.context, before.address.context);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_loses_to_another_on_the_same_head() {
    let live = Live::new("one-of-two");
    live.write("a.txt", "a\n");
    live.save("base");
    let repository = live.open("writer", WRITE).await;
    let one = change_of(&repository, "main", vec![replace("a.txt", "one\n")]).await;
    let two = change_of(&repository, "main", vec![add("b.txt", "two\n")]).await;
    let first = repository.build_change(&one).await.expect("build one");
    let second = repository.build_change(&two).await.expect("build two");
    assert_eq!((first.onto, first.number), (second.onto, second.number));
    // Sent at once and past our own look at the head, so loreserver alone decides.
    let (one, other) = (push_change_of(&one, &first), push_change_of(&two, &second));
    let answers = tokio::join!(repository.send_push_scoped(&one), repository.send_push_scoped(&other));
    let landed = match answers {
        (Ok(landed), Err(PushError::Refused(PushRefusal::Moved)))
        | (Err(PushError::Refused(PushRefusal::Moved)), Ok(landed)) => landed,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        repository.branch_head("main").await.expect("head").head,
        landed.revision
    );
    // The one that lost is made again on the new head.
    let files = vec![add("c.txt", "three\n")];
    land(&repository, "main", files).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_makes_the_first_file_of_a_repository() {
    let live = Live::new("first-file");
    let repository = live.open("writer", WRITE).await;
    let built = land(&repository, "main", vec![add("README.md", "first\n")]).await;
    assert_eq!(built.paths, ["README.md"]);
    live.lore(&["sync"]);
    let text = std::fs::read(live.dir.join("README.md")).expect("README.md");
    assert_eq!(text, b"first\n");
}
