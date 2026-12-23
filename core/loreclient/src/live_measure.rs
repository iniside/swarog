//! What a process that merges costs: `scripts/lore-live-test/loreserver.sh loreclient-measure` prints its
//! private memory and threads in a release build, with the allocator production uses.

use super::live_support::*;
use super::*;

/// Private MiB and threads of this process.
fn cost() -> (f64, usize) {
    if cfg!(windows) {
        let script = format!(
            "$p = Get-Process -Id {}; \"$($p.PrivateMemorySize64) $($p.Threads.Count)\"",
            std::process::id()
        );
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .output()
            .expect("powershell");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let (bytes, threads) = text.trim().split_once(' ').expect("two numbers");
        return (
            bytes.parse::<f64>().expect("bytes") / 1_048_576.0,
            threads.parse().expect("threads"),
        );
    }
    let status = std::fs::read_to_string("/proc/self/status").expect("status");
    let field = |name: &str| -> f64 {
        let line = status.lines().find(|line| line.starts_with(name)).expect("field");
        line.split_whitespace().nth(1).expect("value").parse().expect("number")
    };
    (field("RssAnon:") / 1024.0, field("Threads:") as usize)
}

fn print(what: &str) -> (f64, usize) {
    let (memory, threads) = cost();
    println!("{what:<44} {memory:>7.1} MiB private {threads:>4} threads");
    (memory, threads)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn measures_merges_on_a_loreserver() {
    assert_eq!(std::env::var("LORE_ALLOCATOR").as_deref(), Ok("system"));
    print("before Lore's crates are used");
    let live = Live::new("measure");
    let text = |first: &str, last: &str| {
        format!(
            "{first}\n{}{last}\n",
            "a line of text, as long as one of source code is\n".repeat(15_000)
        )
    };
    live.write("both.txt", text("one", "two"));
    for i in 0..500 {
        live.write(&format!("Folder{}/{i}.txt", i % 20), format!("{i}\n"));
    }
    live.save("base");
    live.branch("main", "source");
    live.write("both.txt", text("changed", "two"));
    for i in 0..200 {
        live.write(&format!("Folder{}/{i}.txt", i % 20), format!("{i} changed\n"));
    }
    live.save("source");
    live.switch("main");
    live.write("both.txt", text("one", "changed"));
    live.save("main");

    let relay = Relay::new().await;
    let writer = token("writer", WRITE, "*");
    let repository = live.open_with(&relay.url, "writer", &writer).await.expect("open");
    let mut merge = merge_of(&repository, "source", "main").await;
    let (_, connected) = print("one open connection");
    drop(repository);

    // As the worker merges: each opens the repository, builds and lets go.
    let mut seen = Vec::new();
    for round in 1..=200 {
        let repository = live.open_with(&relay.url, "writer", &writer).await.expect("open");
        merge.message = format!("merge {round}");
        let built = repository.build_merge(&merge).await.expect("build");
        assert_eq!(built.paths.len(), 201);
        let shown = [1, 10, 50, 100, 200].contains(&round);
        if shown {
            print(&format!("merge {round} built, its repository open"));
        }
        drop(repository);
        if shown {
            seen.push(print(&format!("after {round} merges, {} connections", relay.open())));
        }
    }
    // Four people at once.
    let people = ["one", "two", "three", "four"].map(|person| (person, token(person, WRITE, "*")));
    let at_once = people.iter().map(async |(person, token)| {
        for round in 0..10 {
            let repository = live.open_with(&relay.url, person, token).await.expect("open");
            let mut merge = merge.clone();
            merge.message = format!("{person} {round}");
            while let Err(e) = repository.build_merge(&merge).await {
                assert!(matches!(e, BuildError::Busy), "{e:?}");
            }
        }
    });
    futures::future::join_all(at_once).await;
    print(&format!("after 40 more by four people, {} connections", relay.open()));
    tokio::time::sleep(IDLE_CONNECTION * 2 + Duration::from_secs(15)).await;
    assert_eq!(relay.open(), 0, "connections nobody uses are still open");
    let (memory, threads) = print("after the idle connections were closed");

    let (first, last) = (seen[1], seen[4]);
    assert!(last.1 <= first.1 + 4, "threads grow with each merge: {seen:?}");
    assert!(last.0 <= first.0 + 40.0, "memory grows with each merge: {seen:?}");
    assert!(
        threads <= connected + 4,
        "threads stay: {threads}, connected {connected}"
    );
    assert!(memory <= first.0 + 40.0, "memory stays: {memory}, {seen:?}");
}
