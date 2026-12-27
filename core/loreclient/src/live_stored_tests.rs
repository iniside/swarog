//! Contents stored on a stock loreserver before the change that names them: `scripts/lore-live-test/loreserver.sh
//! loreclient change_stored`.

use lore_base::types::{Address, Context, Fragment, FragmentFlags};
use lore_revision::immutable;
use lore_revision::node::Node;
use lore_storage::hash::hash_slice;
use lore_storage::FRAGMENT_SIZE_THRESHOLD;

use super::live_support::*;
use super::*;

const BORDER: usize = FRAGMENT_SIZE_THRESHOLD;

/// Bytes that do not compress and hold no part twice.
fn noise(seed: u64, size: usize) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut bytes = Vec::with_capacity(size + 8);
    while bytes.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate(size);
    bytes
}

fn contents(hash: Hash, file: [u8; 16], size: usize) -> Contents {
    Contents::Stored {
        hash: hash.into(),
        file,
        size: size as u64,
    }
}

/// Stores `bytes` for the file `file` as Lore writes a content, no revision naming it.
async fn store(repository: &Repository, file: [u8; 16], bytes: &[u8]) -> Contents {
    let writing = async {
        let options = immutable::write_options_from_repository(repository.lore.clone()).with_remote_write();
        immutable::write_borrowed(repository.lore.clone(), file.into(), bytes, options)
            .await
            .expect("stored")
    };
    let address = LORE_CONTEXT.scope(repository.context.clone(), Box::pin(writing)).await;
    contents(address.hash, file, bytes.len())
}

/// Stores one fragment, a list of others when `of` gives the size of what they hold together.
async fn put(repository: &Repository, file: [u8; 16], bytes: &[u8], of: Option<usize>) -> Hash {
    let hash = hash_slice(bytes);
    let address = Address {
        hash,
        context: Context::from(file),
    };
    let fragment = Fragment {
        flags: of.map_or(0, |_| FragmentFlags::PayloadFragmented.bits()),
        size_payload: bytes.len() as u32,
        size_content: of.unwrap_or(bytes.len()) as u64,
    };
    let putting = async {
        let sessions = repository.sessions().await.expect("sessions");
        let payload = Some(bytes.to_vec().into());
        sessions.pick().put(address, fragment, payload).await.expect("put");
    };
    LORE_CONTEXT.scope(repository.context.clone(), Box::pin(putting)).await;
    hash
}

/// The payload of a list of fragments that start at these offsets.
fn list(parts: &[(Hash, usize)]) -> Vec<u8> {
    let part = |(hash, offset): &(Hash, usize)| [hash.as_ref(), &(*offset as u64).to_le_bytes()].concat();
    parts.iter().flat_map(part).collect()
}

/// Stores `bytes` cut every `step` bytes but for the part `without`, and the list of all parts.
async fn store_cut(
    repository: &Repository,
    file: [u8; 16],
    bytes: &[u8],
    step: usize,
    without: Option<usize>,
) -> Contents {
    let mut parts = Vec::new();
    for (at, part) in bytes.chunks(step).enumerate() {
        if without != Some(at) {
            put(repository, file, part, None).await;
        }
        parts.push((hash_slice(part), at * step));
    }
    let hash = put(repository, file, &list(&parts), Some(bytes.len())).await;
    contents(hash, file, bytes.len())
}

async fn file_at(repository: &Repository, revision: [u8; 32], path: &str) -> Node {
    let reading = async {
        let state = repository.state(revision.into()).await.expect("revision");
        state.find_node(repository.lore.clone(), path).await.expect(path)
    };
    LORE_CONTEXT.scope(repository.context.clone(), Box::pin(reading)).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_stored_not_whole_is_refused_by_path() {
    let elsewhere = Live::new("stored-elsewhere");
    let live = Live::new("stored-refused");
    live.write("a.txt", "a\n");
    live.write("gone.txt", "gone\n");
    live.write("kept.txt", "kept\n");
    live.save("base");
    let other = elsewhere.open("writer", WRITE).await;
    let here = live.open("writer", WRITE).await;
    let head = here.branch_head("main").await.expect("head");
    let gone = file_at(&here, head.head, "gone.txt").await;
    let large = noise(1, 800 * 1024);
    let new = |path: &str, contents: Contents| file(path, Action::Add(contents));
    let resized = |contents: Contents, by: u64| match contents {
        Contents::Stored { hash, file, size } => Contents::Stored {
            hash,
            file,
            size: size + by,
        },
        bytes => bytes,
    };

    let mut cases = vec![(
        new("never.bin", contents([7; 32].into(), [1; 16], 5)),
        Reason::NotStored,
    )];
    // The very same content for a file of the same id, in a repository the person may write too.
    let there = store(&other, [2; 16], b"of another repository").await;
    cases.push((new("elsewhere.bin", there), Reason::NotStored));
    let there = store_cut(&other, [3; 16], &large, BORDER, None).await;
    cases.push((new("elsewhere-large.bin", there), Reason::NotStored));
    // Its list alone is no way to its parts.
    let parts = large.chunks(BORDER).enumerate();
    let parts: Vec<_> = parts.map(|(at, part)| (hash_slice(part), at * BORDER)).collect();
    let stolen = put(&here, [4; 16], &list(&parts), Some(large.len())).await;
    cases.push((
        new("stolen.bin", contents(stolen, [4; 16], large.len())),
        Reason::Incomplete,
    ));
    let of_another = store(&here, [5; 16], b"of another file").await;
    let Contents::Stored { hash, .. } = of_another else {
        panic!("{of_another:?}");
    };
    let of_another = contents(hash.into(), [6; 16], 15);
    cases.push((new("another-file.bin", of_another.clone()), Reason::NotStored));
    let partial = noise(2, 700 * 1024);
    for (at, path) in ["no-first.bin", "no-middle.bin", "no-last.bin"].into_iter().enumerate() {
        let missing = store_cut(&here, [10 + at as u8; 16], &partial, BORDER, Some(at)).await;
        cases.push((new(path, missing), Reason::Incomplete));
    }
    // The list says 200 KiB for a part of 100 KiB.
    let id = [20; 16];
    let short = put(&here, id, &partial[..100 << 10], None).await;
    let whole = put(&here, id, &partial[..200 << 10], None).await;
    let lying = put(&here, id, &list(&[(short, 0), (whole, 200 << 10)]), Some(400 << 10)).await;
    cases.push((
        new("short-part.bin", contents(lying, id, 400 << 10)),
        Reason::Incomplete,
    ));
    let small = store(&here, [21; 16], b"small").await;
    cases.push((new("small-size.bin", resized(small, 1)), Reason::OtherSize));
    let fragmented = store(&here, [22; 16], &large).await;
    cases.push((new("large-size.bin", resized(fragmented, 1)), Reason::OtherSize));
    let fine = store_cut(&here, [23; 16], &large, 16 << 10, None).await;
    cases.push((new("finely-cut.bin", fine), Reason::Cut));
    let needless = store_cut(&here, [24; 16], &large[..200 << 10], 100 << 10, None).await;
    cases.push((new("needless.bin", needless), Reason::Cut));
    let id = [25; 16];
    let half = BORDER + (100 << 10);
    let mut halves = Vec::new();
    for (at, part) in large[..2 * half].chunks(half).enumerate() {
        let Contents::Stored { hash, .. } = store_cut(&here, id, part, BORDER, None).await else {
            panic!("bytes");
        };
        halves.push((hash.into(), at * half));
    }
    let nested = put(&here, id, &list(&halves), Some(2 * half)).await;
    cases.push((new("nested.bin", contents(nested, id, 2 * half)), Reason::Cut));
    let id = [26; 16];
    let hole = put(
        &here,
        id,
        &list(&[(whole, 0), (Hash::default(), 200 << 10)]),
        Some(400 << 10),
    )
    .await;
    cases.push((new("hole.bin", contents(hole, id, 400 << 10)), Reason::Cut));

    let fine = async |id: [u8; 16]| store(&here, id, b"fine").await;
    cases.push((new("no-id.bin", fine([0; 16]).await), Reason::FileId));
    let gone_id: [u8; 16] = gone.address.context.into();
    cases.push((new("moved.bin", fine(gone_id).await), Reason::FileId));
    cases.push((file("a.txt", Action::Replace(of_another)), Reason::Content));

    let expected: Vec<Refusal> = cases
        .iter()
        .map(|(file, reason)| Refusal {
            path: file.path.clone(),
            reason: reason.clone(),
        })
        .chain([Refusal {
            path: "twice.bin".to_owned(),
            reason: Reason::FileId,
        }])
        .collect();
    let mut files = vec![new("once.bin", fine([30; 16]).await), add("fine.txt", "fine\n")];
    files.extend(cases.into_iter().map(|(file, _)| file));
    files.push(file("gone.txt", Action::Delete));
    files.push(new("twice.bin", fine([30; 16]).await));
    let change = change_on(head.clone(), files);
    let Err(ChangeError::Refused(refused)) = here.build_change(&change).await else {
        panic!("not refused");
    };
    assert_eq!(refused, expected);
    assert_eq!(here.branch_head("main").await.expect("head"), head);

    // Whoever holds no right here is not told what is there.
    let foreign = token("writer", WRITE, &"0".repeat(32));
    let opened = live.open_with(here_url().as_str(), "writer", &foreign).await;
    let built = match opened {
        Ok(stranger) => {
            let fine = contents(hash_slice(b"fine"), [30; 16], 4);
            let change = change_on(head, vec![new("once.bin", fine)]);
            stranger.build_change(&change).await.map(|_| ())
        }
        Err(e) => Err(ChangeError::Failed(e)),
    };
    assert!(
        matches!(built, Err(ChangeError::Failed(Error::Refused(_)))),
        "{built:?}"
    );
}

fn here_url() -> String {
    format!("lore://127.0.0.1:{}", server_port())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_stored_goes_with_texts_and_keeps_the_replaced_id() {
    let live = Live::new("stored-mixed");
    live.write("Docs/level.bin", noise(1, 700 * 1024));
    live.write("text.txt", "one\n");
    live.write("gone.txt", "gone\n");
    live.save("base");
    let repository = live.open("writer", WRITE).await;
    let head = repository.branch_head("main").await.expect("head");
    let before = file_at(&repository, head.head, "Docs/level.bin").await;

    let level = noise(2, 900 * 1024);
    let zeros = vec![0; 3 * BORDER + 5];
    let replaced = store(&repository, before.address.context.into(), &level).await;
    let files = vec![
        file("Docs/level.bin", Action::Replace(replaced)),
        file("New/zeros.bin", Action::Add(store(&repository, [2; 16], &zeros).await)),
        file("empty.bin", Action::Add(contents(Hash::default(), [3; 16], 0))),
        replace("text.txt", "two\n"),
        file("gone.txt", Action::Delete),
    ];
    let change = change_on(head, files);
    // Another connection, which holds nothing of what was stored.
    let repository = live.open("writer", WRITE).await;
    let built = repository.build_change(&change).await.expect("build");
    let landed = repository
        .push_change(&push_change_of(&change, &built))
        .await
        .expect("push");
    assert_eq!(landed.revision, built.revision);
    let after = file_at(&repository, built.revision, "Docs/level.bin").await;
    assert_eq!(
        (after.address.context, after.mode),
        (before.address.context, before.mode)
    );
    assert_eq!(after.size, level.len() as u64);

    live.lore(&["sync"]);
    let expected: [(&str, &[u8]); 4] = [
        ("Docs/level.bin", &level),
        ("New/zeros.bin", &zeros),
        ("empty.bin", b""),
        ("text.txt", b"two\n"),
    ];
    for (path, bytes) in expected {
        assert!(std::fs::read(live.dir.join(path)).expect(path) == bytes, "{path}");
    }
    assert!(!live.dir.join("gone.txt").exists());
}

/// 20 files of 25 MiB: as many files and bytes as lorehub takes in one change.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a real loreserver"]
async fn a_real_loreserver_change_stored_at_the_full_size_is_built_in_time() {
    let live = Live::new("stored-full");
    live.write("a.txt", "a\n");
    live.save("base");
    let mut files = Vec::new();
    for at in 0..20u8 {
        let repository = live.open("writer", WRITE).await;
        let bytes = noise(100 + u64::from(at), 25 << 20);
        let stored = store(&repository, [at + 1; 16], &bytes).await;
        files.push(file(&format!("Uploads/{at}.bin"), Action::Add(stored)));
    }
    let repository = live.open("writer", WRITE).await;
    let change = change_on(repository.branch_head("main").await.expect("head"), files);
    let building = tokio::time::timeout(Duration::from_secs(10), repository.build_change(&change));
    let built = building.await.expect("in time").expect("build");
    assert_eq!(built.paths.len(), 21);
}
