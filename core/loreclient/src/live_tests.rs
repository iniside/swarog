//! Merges built and pushed against a stock loreserver:
//! `scripts/lore-live-test/loreserver.sh loreclient`. The `lore` CLI makes the branches and the merges
//! ours are compared with.

use super::live_support::*;
use super::*;

fn clash(path: &str, kind: ClashKind) -> Clash {
    Clash {
        path: path.to_owned(),
        kind,
    }
}

async fn clashes_of(repository: &Repository, source: &str) -> Vec<Clash> {
    let merge = merge_of(repository, source, "main").await;
    match repository.build_merge(&merge).await {
        Err(BuildError::Clashes(clashes)) => clashes,
        other => panic!("no clashes: {other:?}"),
    }
}

/// A repository where `source` changed one file since it left `main`, which moved on in another.
fn simple(what: &str) -> Live {
    let live = Live::new(what);
    live.write("a.txt", "a\n");
    live.write("b.txt", "b\n");
    live.save("base");
    live.branch("main", "source");
    live.write("a.txt", "changed\n");
    live.save("source");
    live.switch("main");
    live.write("b.txt", "changed\n");
    live.save("main");
    live
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_takes_the_merge_the_cli_makes() {
    let live = Live::new("like-cli");
    let lines = |first: &str, last: &str| format!("{first}\ntwo\nthree\nfour\nfive\nsix\n{last}\n");
    live.write("both.txt", lines("one", "seven"));
    live.write("Rules/kept.txt", lines("one", "seven"));
    live.write("plain.txt", "plain\n");
    live.write("gone.txt", "gone\n");
    live.write("tagged.txt", "tagged\n");
    live.write("move me.txt", "moved\n");
    live.write("Folder/Sub/inner.bin", [0u8, 159, 146, 150]);
    live.write("Folder/other.txt", "other\n");
    live.write("target.txt", "target\n");
    live.write("Deep/Clean/changed.txt", "base\n");
    live.write("Deep/target.txt", "base\n");
    live.save("base");

    live.branch("main", "source");
    live.write("both.txt", lines("first", "seven"));
    live.write("Rules/kept.txt", lines("first", "seven"));
    live.write("plain.txt", "changed\n");
    live.write("New/added.bin", [0u8, 1, 2, 255]);
    live.write("Deep/Clean/changed.txt", "changed\n");
    live.write("tagged.txt", "tagged again\n");
    live.remove("gone.txt");
    live.rename("move me.txt", "New/moved.txt");
    live.rename("Folder", "Renamed");
    live.lore(&["stage", "--scan", "--case", "rename", "."]);
    live.lore(&["file", "metadata", "set", "tagged.txt", "origin", "studio"]);
    live.commit("source");
    live.write("plain.txt", "changed twice\n");
    live.save("source again");

    live.switch("main");
    live.write("both.txt", lines("one", "last"));
    live.write("Rules/kept.txt", lines("one", "last"));
    live.write("target.txt", "changed\n");
    live.write("Deep/target.txt", "changed\n");
    live.lore(&["stage", "--scan", "."]);
    live.lore(&["file", "unmergeable", "set", "Rules/kept.txt"]);
    live.commit("main");

    live.branch("main", "by-cli");
    let writer = token("writer", WRITE, "*");
    live.lore_as(&writer, &["branch", "merge", "source", "--message", "merged"]);
    live.lore_as(&writer, &["push"]);

    let repository = live.open("writer", WRITE).await;
    let merge = merge_of(&repository, "source", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    assert_eq!(built.onto, merge.target.head);
    assert_eq!(
        built.paths,
        [
            "Deep/Clean/changed.txt",
            "Folder",
            "Folder/Sub",
            "Folder/Sub/inner.bin",
            "Folder/other.txt",
            "New",
            "New/added.bin",
            "New/moved.txt",
            "Renamed",
            "Renamed/Sub",
            "Renamed/Sub/inner.bin",
            "Renamed/other.txt",
            "Rules/kept.txt",
            "both.txt",
            "gone.txt",
            "move me.txt",
            "plain.txt",
            "tagged.txt"
        ]
    );
    assert_eq!(
        repository.branch_head("main").await.expect("head"),
        merge.target,
        "building moved the branch"
    );

    let landed = repository.push_merge(&push_of(&merge, &built)).await.expect("push");
    let pushed = Landed {
        revision: built.revision,
        number: built.number,
    };
    assert_eq!(landed, pushed, "loreserver holds another revision than the built one");
    assert_eq!(repository.branch_head("main").await.expect("head").head, built.revision);
    let again = repository
        .push_merge(&push_of(&merge, &built))
        .await
        .expect("push again");
    assert_eq!(again, pushed);
    let resent = repository
        .send_push_scoped(&push_of(&merge, &built))
        .await
        .expect("send again");
    assert_eq!(resent, pushed);

    // Read by a connection that did not build it.
    let reader = live.open("reader", "read").await;
    let by_cli = reader.branch_head("by-cli").await.expect("head").head;
    assert_ne!(by_cli, built.revision, "compared with itself");
    assert_same(&reader, built.revision, by_cli, &["/Rules"]).await;

    // A merge into the merged target finds nothing, and the CLI works on with the result.
    let merge = merge_of(&repository, "source", "main").await;
    assert!(matches!(
        repository.build_merge(&merge).await,
        Err(BuildError::NothingToMerge)
    ));
    live.switch("main");
    live.lore(&["sync"]);
    let text = std::fs::read_to_string(live.dir.join("both.txt")).expect("both.txt");
    assert_eq!(text.replace("\r\n", "\n"), lines("first", "last"));
}

/// A second round: the target was merged into the source, both went on, and the source is merged.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_takes_a_merge_of_branches_merged_before() {
    let live = simple("again");
    live.switch("source");
    live.lore(&["branch", "merge", "main", "--message", "main into source"]);
    live.lore(&["push"]);
    live.write("b.txt", "changed by source\n");
    live.save("more");
    live.switch("main");
    live.write("c.txt", "c\n");
    live.save("more on main");
    live.branch("main", "by-cli");
    live.lore_as(
        &token("writer", WRITE, "*"),
        &["branch", "merge", "source", "--message", "merged"],
    );
    live.lore(&["push"]);

    let repository = live.open("writer", WRITE).await;
    let merge = merge_of(&repository, "source", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    assert_eq!(built.paths, ["a.txt", "b.txt"]);
    repository.push_merge(&push_of(&merge, &built)).await.expect("push");
    let by_cli = repository.branch_head("by-cli").await.expect("head").head;
    assert_same(&repository, built.revision, by_cli, &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_merge_names_every_clash() {
    let live = Live::new("clashes");
    let large = |line: &str| format!("{line}\n").repeat(300_000);
    live.write("text.txt", "one\n");
    live.write("Maps/level.umap", [0x9e, 0x2a, 0x83, 0xc1, 0]);
    live.write("deleted.txt", "one\n");
    live.write("changed.txt", "one\n");
    live.write("large.txt", large("base"));
    live.write("lines.txt", "\n".repeat(20_001));
    live.write("fine.txt", "one\n");
    live.save("base");
    live.branch("main", "source");
    live.write("text.txt", "source\n");
    live.write("Maps/level.umap", [0x9e, 0x2a, 0x83, 0xc1, 1]);
    live.remove("deleted.txt");
    live.write("changed.txt", "source\n");
    live.write("large.txt", format!("first\n{}", large("base")));
    live.write("lines.txt", format!("first{}", "\n".repeat(20_001)));
    live.write("fine.txt", "source\n");
    live.write("added.txt", "source\n");
    live.save("source");
    live.switch("main");
    live.write("text.txt", "main\n");
    live.write("Maps/level.umap", [0x9e, 0x2a, 0x83, 0xc1, 2]);
    live.write("deleted.txt", "main\n");
    live.remove("changed.txt");
    live.write("large.txt", format!("{}last\n", large("base")));
    live.write("lines.txt", format!("{}last", "\n".repeat(20_001)));
    live.write("added.txt", "main\n");
    live.save("main");

    let repository = live.open("writer", WRITE).await;
    let before = repository.branch_head("main").await.expect("head");
    assert_eq!(
        clashes_of(&repository, "source").await,
        [
            clash("Maps/level.umap", ClashKind::Binary),
            clash("added.txt", ClashKind::Conflict),
            clash("changed.txt", ClashKind::Conflict),
            clash("deleted.txt", ClashKind::Conflict),
            clash("large.txt", ClashKind::Binary),
            clash("lines.txt", ClashKind::Binary),
            clash("text.txt", ClashKind::Conflict),
        ]
    );
    assert_eq!(repository.branch_head("main").await.expect("head"), before);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_merge_refuses_a_changed_link_and_keeps_the_targets() {
    let library = Live::new("library");
    library.write("lib.txt", "1\n");
    library.save("one");
    let another = Live::new("another");
    another.write("other.txt", "1\n");
    another.save("one");
    let part = Live::new("part");
    part.write("Part/part.txt", "1\n");
    part.save("one");
    let live = Live::new("links");
    live.write("a.txt", "a\n");
    live.write("b.txt", "b\n");
    live.save("base");
    live.lore(&["link", "add", "Lib", &library.name, "/"]);
    live.lore(&["link", "add", "Part", &part.name, "/Part"]);
    live.commit("link");
    live.branch("main", "file-only");
    live.write("a.txt", "changed\n");
    live.save("file only");
    live.branch("main", "pin");
    library.write("lib.txt", "2\n");
    library.save("two");
    let head = async |of: &Live| -> String {
        let repository = of.open("writer", WRITE).await;
        let head = repository.branch_head("main").await.expect("head").head;
        head.iter().map(|byte| format!("{byte:02x}")).collect()
    };
    let two = head(&library).await;
    live.lore(&["link", "update", "Lib", "--pin", &two]);
    live.commit("pin");
    // A pin moved to a revision that holds the same below the mount, which no file shows.
    live.branch("main", "quiet-pin");
    part.write("outside.txt", "2\n");
    part.save("two");
    live.lore(&["link", "update", "Part", "--pin", &head(&part).await]);
    live.commit("quiet pin");
    live.branch("main", "removed");
    live.lore(&["link", "remove", "Lib"]);
    live.commit("removed");
    live.branch("main", "added");
    live.lore(&["link", "add", "Other", &another.name, "/"]);
    live.commit("added");

    let id: String = live.id.iter().map(|byte| format!("{byte:02x}")).collect();
    let alone = token("writer", WRITE, &id);
    let url = format!("lore://127.0.0.1:{}", server_port());
    let repository = live.open_with(&url, "writer", &alone).await.expect("open");
    // Lore compares a link differently for a token that reads the linked repository too, and reports
    // no moved pin to it.
    let wide = live.open("writer", WRITE).await;
    for repository in [&repository, &wide] {
        for (source, path) in [("pin", "Lib"), ("quiet-pin", "Part"), ("removed", "Lib")] {
            assert_eq!(
                clashes_of(repository, source).await,
                [clash(path, ClashKind::Link)],
                "{source}"
            );
        }
        let added = clashes_of(repository, "added").await;
        assert!(added.contains(&clash("Other", ClashKind::Link)), "{added:?}");
    }

    // The target moves its link; a source that did not touch it merges and the target's pin stays.
    live.switch("main");
    live.lore(&["link", "update", "Lib", "--pin", &two]);
    live.commit("pin on main");
    let merge = merge_of(&repository, "file-only", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    assert_eq!(built.paths, ["a.txt"]);
    repository.push_merge(&push_of(&merge, &built)).await.expect("push");
    let links = async |revision| -> Vec<String> {
        let mut picture = picture(&repository, revision).await;
        picture.retain(|line| line.starts_with("link "));
        picture
    };
    let before = links(merge.target.head).await;
    assert!(before.iter().any(|link| link.contains(&two)), "{before:?}");
    assert_eq!(links(built.revision).await, before);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_leaves_a_moved_target_alone() {
    let live = simple("moved");
    let repository = live.open("writer", WRITE).await;
    let merge = merge_of(&repository, "source", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    live.write("b.txt", "moved on\n");
    live.save("moved on");
    let head = repository.branch_head("main").await.expect("head");

    let push = push_of(&merge, &built);
    let refused = repository.push_merge(&push).await;
    assert!(
        matches!(refused, Err(PushError::NotSent(PushRefusal::Moved))),
        "{refused:?}"
    );
    // The head can move between the check and the push: loreserver refuses by itself.
    let refused = repository.send_push_scoped(&push).await;
    assert!(
        matches!(refused, Err(PushError::Refused(PushRefusal::Moved))),
        "{refused:?}"
    );
    assert_eq!(repository.branch_head("main").await.expect("head"), head);
    assert_eq!(repository.branch(head.id).await.expect("by id"), head);

    // loreserver still answers an archived branch that is asked for by its id.
    live.branch("main", "gone");
    let merge = merge_of(&repository, "source", "gone").await;
    let built = repository.build_merge(&merge).await.expect("build");
    live.switch("main");
    live.lore(&["branch", "archive", "gone"]);
    let gone = repository.branch(merge.target.id).await;
    assert!(matches!(gone, Err(Error::NotFound(_))), "{gone:?}");
    let refused = repository.push_merge(&push_of(&merge, &built)).await;
    assert!(
        matches!(
            refused,
            Err(PushError::NotSent(PushRefusal::Failed(Error::NotFound(_))))
        ),
        "{refused:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_refuses_a_token_without_the_right() {
    let live = simple("rights");
    live.lore(&["branch", "protect", "main"]);
    let reader = live.open("reader", "read").await;
    let merge = merge_of(&reader, "source", "main").await;
    let refused = reader.build_merge(&merge).await;
    assert!(
        matches!(refused, Err(BuildError::Failed(Error::Refused(_)))),
        "{refused:?}"
    );

    let writer = live.open("writer", WRITE).await;
    let built = writer.build_merge(&merge).await.expect("build");
    let push = push_of(&merge, &built);
    for repository in [&writer, &reader] {
        let refused = repository.push_merge(&push).await;
        assert!(
            matches!(refused, Err(PushError::Refused(PushRefusal::NotAllowed(_)))),
            "{refused:?}"
        );
        assert_eq!(writer.branch_head("main").await.expect("head"), merge.target);
    }

    let lead = live.open("lead", "read,write,push-protected").await;
    let landed = lead.push_merge(&push).await.expect("push");
    assert_eq!(landed.revision, built.revision);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_push_stops_at_somebody_elses_lock() {
    let live = Live::new("locks");
    for path in [
        "A.txt",
        "b.txt",
        "Folder/inner.txt",
        "Folder/other.txt",
        "Gone/Deep/d.txt",
        "Kept/c.txt",
    ] {
        live.write(path, "base\n");
    }
    live.save("base");
    live.branch("main", "source");
    live.write("A.txt", "changed\n");
    live.write("Kept/c.txt", "changed\n");
    std::fs::remove_dir_all(live.dir.join("Gone")).expect("remove");
    live.lore(&["stage", "--scan", "."]);
    live.rename("Folder", "Renamed");
    live.lore(&["stage", "move", "Folder", "Renamed"]);
    live.commit("source");
    live.switch("main");

    let repository = live.open("writer", WRITE).await;
    let merge = merge_of(&repository, "source", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    let push = push_of(&merge, &built);
    let other = token("other", WRITE, "*");
    let writer = token("writer", WRITE, "*");
    let lock = |token: &str, verb: &str, path: &str, branch: &str| {
        live.lore_as(token, &["lock", verb, "--branch", branch, path]);
    };
    // Neither the person's own lock nor one on a path the merge leaves alone is in the way.
    lock(&writer, "acquire", "A.txt", "main");
    lock(&other, "acquire", "b.txt", "main");
    // To Lore a lock on a folder is one on that path, not on the files below.
    lock(&other, "acquire", "Kept", "main");
    repository.check_push_scoped(&push).await.expect("no lock in the way");

    // A lock holds for its file in whatever case its holder typed it.
    lock(&other, "acquire", "a.TXT", "source");
    lock(&other, "acquire", "folder/INNER.txt", "main");
    lock(&other, "acquire", "gone/deep/D.txt", "main");
    let held = |path: &str, branch: [u8; 16]| Lock {
        path: path.to_owned(),
        owner: "other".to_owned(),
        branch,
    };
    match repository.push_merge(&push).await {
        Err(PushError::NotSent(PushRefusal::Locked(locks))) => assert_eq!(
            locks,
            [
                held("a.TXT", merge.source.id),
                held("folder/INNER.txt", merge.target.id),
                held("gone/deep/D.txt", merge.target.id)
            ]
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(repository.branch_head("main").await.expect("head"), merge.target);

    lock(&other, "release", "a.TXT", "source");
    lock(&other, "release", "folder/INNER.txt", "main");
    lock(&other, "release", "gone/deep/D.txt", "main");
    let landed = repository.push_merge(&push).await.expect("push");
    assert_eq!(landed.revision, built.revision);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_push_finds_a_lock_under_the_path_the_target_moved() {
    let live = Live::new("moved-lock");
    for path in ["old.txt", "b.txt"] {
        live.write(path, "base\n");
    }
    live.save("base");
    live.branch("main", "source");
    live.write("old.txt", "changed\n");
    live.save("source");
    live.switch("main");
    live.rename("old.txt", "new.txt");
    live.lore(&["stage", "move", "old.txt", "new.txt"]);
    live.commit("move");

    let repository = live.open("writer", WRITE).await;
    let merge = merge_of(&repository, "source", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    assert_eq!(built.paths, ["new.txt"]);
    let push = push_of(&merge, &built);
    let other = token("other", WRITE, "*");
    live.switch("source");
    live.lore_as(&other, &["lock", "acquire", "--branch", "source", "b.txt"]);
    repository.check_push_scoped(&push).await.expect("no lock in the way");
    live.lore_as(&other, &["lock", "acquire", "--branch", "source", "old.txt"]);
    let refused = repository.push_merge(&push).await;
    let Err(PushError::NotSent(PushRefusal::Locked(locks))) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(locks.len(), 1);
    assert_eq!((locks[0].path.as_str(), locks[0].branch), ("old.txt", merge.source.id));
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_merge_is_refused_while_too_many_run() {
    let live = simple("busy");
    live.write("a.txt", "changed on main too\n");
    live.save("both");
    let repository = live.open("writer", WRITE).await;
    let merge = merge_of(&repository, "source", "main").await;
    // A text both branches changed needs a comparison, and every merge needs a place among the builds.
    for (permits, all) in [
        (&*compare::COMPARING, compare::COMPARISONS),
        (&*compare::BUILDING, compare::BUILDS),
    ] {
        let taken = permits.acquire_many(all as u32).await.expect("permits");
        let refused = tokio::time::timeout(Duration::from_secs(10), repository.build_merge(&merge)).await;
        assert!(matches!(refused, Ok(Err(BuildError::Busy))), "{refused:?}");
        drop(taken);
    }
    assert_eq!(
        clashes_of(&repository, "source").await,
        [clash("a.txt", ClashKind::Conflict)]
    );
    assert_eq!(compare::BUILDING.available_permits(), compare::BUILDS);

    // A branch loreserver has no record of shares none with another.
    let mut merge = merge;
    merge.source.id = [7; 16];
    let refused = repository.build_merge(&merge).await;
    assert!(matches!(refused, Err(BuildError::NoCommonHistory)), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_that_goes_away_leaves_no_false_answer() {
    let live = simple("away");
    let direct = live.open("writer", WRITE).await;
    let merge = merge_of(&direct, "source", "main").await;
    let built = direct.build_merge(&merge).await.expect("build");
    let mut push = push_of(&merge, &built);
    push.answer_within = Duration::from_secs(5);
    let writer = token("writer", WRITE, "*");

    // Before the push was sent: nothing can have landed, and it says so.
    let relay = Relay::new().await;
    let repository = live.open_with(&relay.url, "writer", &writer).await.expect("open");
    relay.cut();
    push.start_by = tokio::time::Instant::now() + Duration::from_secs(5);
    let refused = repository.push_merge(&push).await;
    assert!(
        matches!(
            &refused,
            Err(PushError::NotSent(PushRefusal::Failed(Error::Unavailable(_))))
        ),
        "{refused:?}"
    );
    assert_eq!(direct.branch_head("main").await.expect("head"), merge.target);

    // The push arrives and its answer does not.
    let relay = Relay::new().await;
    let repository = live.open_with(&relay.url, "writer", &writer).await.expect("open");
    repository.check_push_scoped(&push).await.expect("check");
    relay.mute();
    let unanswered = repository.send_push_scoped(&push).await;
    assert!(
        matches!(&unanswered, Err(PushError::Unanswered(Error::Unavailable(_)))),
        "{unanswered:?}"
    );
    assert!(!format!("{unanswered:?}").contains(&writer));
    assert_eq!(direct.branch_head("main").await.expect("head").head, built.revision);

    // Too late to start one.
    push.start_by = tokio::time::Instant::now();
    let refused = direct.push_merge(&push).await;
    assert!(
        matches!(refused, Err(PushError::NotSent(PushRefusal::TooLate))),
        "{refused:?}"
    );
}

static LORE_LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Lore's own log, which nobody hears in production, holds no token at debug level either.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_token_is_in_no_log_of_lore() {
    let live = simple("log");
    let (reader, writer) = (token("reader", "read", "*"), token("writer", WRITE, "*"));
    let url = format!("lore://127.0.0.1:{}", server_port());
    // The first open sets the level.
    drop(live.open("other", WRITE).await);
    lore_base::log::set_log_callback(Some(|_, _, message| {
        LORE_LOG.lock().expect("log").push(message.to_owned());
    }));
    lore_base::log::set_log_level(lore_base::log::LoreLogLevel::Debug);
    let repository = live.open_with(&url, "writer", &writer).await.expect("open");
    let merge = merge_of(&repository, "source", "main").await;
    let built = repository.build_merge(&merge).await.expect("build");
    let weak = live.open_with(&url, "reader", &reader).await.expect("open");
    weak.push_merge(&push_of(&merge, &built)).await.expect_err("no right");
    repository.push_merge(&push_of(&merge, &built)).await.expect("push");
    lore_base::log::set_log_level(lore_base::log::LoreLogLevel::Error);
    lore_base::log::set_log_callback(None);

    let log = std::mem::take(&mut *LORE_LOG.lock().expect("log"));
    assert!(log.iter().any(|line| line.contains("Query branch")), "{log:#?}");
    for token in [&reader, &writer] {
        let signature = token.rsplit('.').next().expect("a signature");
        assert!(!log.iter().any(|line| line.contains(signature)));
    }
}

/// Tokens that share a holder and a repository, used at once, each keep their own rights.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_tells_tokens_used_at_once_apart() {
    let live = simple("tokens");
    let url = format!("lore://127.0.0.1:{}", server_port());
    let first = merge_of(&live.open("writer", WRITE).await, "source", "main").await;
    let (weak, strong, same, other) = (
        token("person", "read", "*"),
        token("person", WRITE, "*"),
        token("person", WRITE, "*"),
        token("other", WRITE, "*"),
    );
    for round in 0..5 {
        // Each merge is another one: of what loreserver holds already, nothing is uploaded.
        let build = async |person: &str, token: &str, message: &str| {
            let repository = live.open_with(&url, person, token).await.expect("open");
            let mut merge = first.clone();
            merge.person = person.to_owned();
            merge.message = format!("{message} {round}");
            loop {
                match repository.build_merge(&merge).await {
                    Err(BuildError::Busy) => {}
                    built => return built,
                }
            }
        };
        let (weak, strong, same, other) = tokio::join!(
            build("person", &weak, "weak"),
            build("person", &strong, "strong"),
            build("person", &same, "same"),
            build("other", &other, "other"),
        );
        assert!(matches!(weak, Err(BuildError::Failed(Error::Refused(_)))), "{weak:?}");
        for built in [strong, same, other] {
            built.expect("build");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_loses_the_connections_nobody_uses() {
    let live = simple("idle");
    let relay = Relay::new().await;
    let writer = token("writer", WRITE, "*");
    let repository = live.open_with(&relay.url, "writer", &writer).await.expect("open");
    let merge = merge_of(&repository, "source", "main").await;
    repository.build_merge(&merge).await.expect("build");
    assert!(relay.open() > 0);
    tokio::time::sleep(IDLE_CONNECTION + Duration::from_secs(15)).await;
    assert!(relay.open() > 0, "closed under a repository still open");
    drop(repository);
    let closed = async {
        while relay.open() > 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    tokio::time::timeout(IDLE_CONNECTION + Duration::from_secs(20), closed)
        .await
        .expect("the connection closes");
}
