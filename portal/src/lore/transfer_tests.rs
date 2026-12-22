//! The streaming reader against the fake loreserver, whose fragments here carry their real BLAKE3
//! hashes: the bytes of whole files and of ranges and what was asked for them, every fault ending the
//! stream with an error, and the window held by clients that stop. [`a_real_loreserver_serves_a_large_file`]
//! is `#[ignore]`d: `scripts/lore-live-test/loreserver.sh portal` runs it.
//!
//! Every test runs in [`within`], so a read that hangs fails in seconds. The clock is real: a paused one
//! would jump over a loopback socket's wait.

use std::future::Future;
use std::net::SocketAddr;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use lore_wire::lore::model::v1::{Address, Fragment};
use lorefragment::{FRAGMENTED, LZ4, OBLITERATION, OODLE2, ZSTD};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tonic::codegen::Bytes;
use tonic::Code;

use super::{Download, File, Opened, FRAGMENT_MAX, WINDOW_BYTES, WINDOW_REQUESTS};
use crate::auth::Timeouts;
use crate::lore::content::Content;
use crate::lore::fake_lore::{list, put, FakeLore};
use crate::lore::{Lore, LoreError, RepositoryId};

const REPO: RepositoryId = RepositoryId([9; 16]);
const TOKEN: &str = "repo-token";
const HOLE: [u8; 32] = [0; 32];
const KIB: usize = 1024;

/// A stored fragment: its hash and the length of its content.
type Stored = ([u8; 32], u64);

async fn within<T>(test: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), test)
        .await
        .expect("the test hangs")
}

/// Waits until `done` holds.
async fn until(what: &str, done: impl Fn() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < Duration::from_secs(5), "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// `length` bytes that differ by `seed` and by place.
fn bytes(seed: u32, length: usize) -> Vec<u8> {
    (0..length as u32)
        .map(|i| (i.wrapping_mul(31).wrapping_add(seed.wrapping_mul(7919)) >> 3) as u8)
        .collect()
}

fn leaf(fake: &FakeLore, content: &[u8]) -> Stored {
    packed(fake, 0, content.to_vec(), content)
}

/// A leaf stored as `payload`, which decodes to `content`.
fn packed(fake: &FakeLore, flags: u32, payload: Vec<u8>, content: &[u8]) -> Stored {
    let hash = *blake3::hash(content).as_bytes();
    put(fake, hash, flags, payload, content.len() as u64);
    (hash, content.len() as u64)
}

fn hole(length: u64) -> Stored {
    (HOLE, length)
}

/// A list of `parts` one after another, starting at `start` of the whole content.
fn branch(fake: &FakeLore, start: u64, parts: &[Stored]) -> Stored {
    let mut end = start;
    let references: Vec<_> = parts
        .iter()
        .map(|(hash, length)| {
            end += length;
            (*hash, end - length)
        })
        .collect();
    lying(fake, &references, end - start)
}

/// A list of `references` as given, said to hold `size` bytes.
fn lying(fake: &FakeLore, references: &[([u8; 32], u64)], size: u64) -> Stored {
    let payload = list(references);
    let hash = *blake3::hash(&payload).as_bytes();
    put(fake, hash, FRAGMENTED, payload, size);
    (hash, size)
}

/// A file of `count` leaves of `length` bytes under one list, and its content.
fn flat(fake: &FakeLore, count: u32, length: usize) -> (Stored, Vec<u8>) {
    let pieces: Vec<_> = (0..count).map(|seed| bytes(seed, length)).collect();
    let parts: Vec<_> = pieces.iter().map(|piece| leaf(fake, piece)).collect();
    (branch(fake, 0, &parts), pieces.concat())
}

fn address((hash, _): Stored) -> Address {
    Address {
        hash: Bytes::copy_from_slice(&hash),
        context: Bytes::from_static(b"ctx"),
    }
}

fn lore_at(addr: SocketAddr, request: Duration) -> Lore {
    let timeouts = Timeouts {
        request,
        ..Timeouts::DEFAULT
    };
    Lore::new(&format!("http://{addr}").parse().unwrap(), None, timeouts).unwrap()
}

async fn lore(fake: &FakeLore) -> Lore {
    lore_at(fake.serve(None).await, Timeouts::DEFAULT.request)
}

async fn open(lore: &Lore, root: Stored) -> Box<File> {
    match lore.open(&REPO, TOKEN, address(root)).await.unwrap() {
        Opened::Ready(file) => file,
        Opened::CannotPreview { size } => panic!("a file of {size} bytes cannot be previewed"),
    }
}

/// What a client gets of `download`: the bytes, and the error that cut them.
async fn collect(mut download: Download) -> (Vec<u8>, Option<LoreError>) {
    let mut content = Vec::new();
    while let Some(next) = download.next().await {
        match next {
            Ok(bytes) => content.extend_from_slice(&bytes),
            Err(e) => {
                assert!(download.next().await.is_none(), "an error is the last item");
                return (content, Some(e));
            }
        }
    }
    (content, None)
}

async fn whole(lore: &Lore, root: Stored) -> Vec<u8> {
    let file = open(lore, root).await;
    let size = file.size();
    let (content, error) = collect(file.stream(0..size)).await;
    assert!(error.is_none(), "{error:?}");
    content
}

fn gets(fake: &FakeLore) -> Vec<Vec<u8>> {
    fake.state.lock().unwrap().gets.clone()
}

/// The largest leaf payload the Zstd test frame holds is one RLE block: `length` (under 256) times `byte`.
fn zstd(byte: u8, length: u8) -> Vec<u8> {
    let block = (u32::from(length) << 3 | 1 << 1 | 1).to_le_bytes();
    let mut frame = vec![0x28, 0xb5, 0x2f, 0xfd, 0b0010_0000, length];
    frame.extend_from_slice(&block[..3]);
    frame.push(byte);
    frame
}

/// Nested lists, a hole, an LZ4 and a Zstd leaf, and one fragment named by three windows.
fn mixed(fake: &FakeLore) -> (Stored, Vec<u8>) {
    let (a, b, c, d) = (
        bytes(1, 5000),
        "lore portal lz4 ".repeat(200).into_bytes(),
        vec![b'z'; 200],
        bytes(2, 70),
    );
    let (sa, sd) = (leaf(fake, &a), leaf(fake, &d));
    let sb = packed(fake, LZ4, lz4_flex::block::compress(&b), &b);
    let sc = packed(fake, ZSTD, zstd(b'z', 200), &c);
    let zeros = vec![0; 300];
    let mut at = 0;
    let mut content = Vec::new();
    let mut add = |pieces: &[&[u8]]| {
        let start = at;
        content.extend(pieces.concat());
        at = content.len() as u64;
        start
    };
    let deep = [&d[..], &zeros, &b];
    let start = add(&deep);
    let deep = branch(fake, start, &[sd, hole(300), sb]);
    let start = add(&[&a, &d]);
    let second = branch(fake, start, &[sa, sd]);
    add(&[&c, &d, &zeros]);
    let middle = branch(fake, 0, &[deep, second]);
    (branch(fake, 0, &[middle, sc, sd, hole(300)]), content)
}

#[tokio::test]
async fn one_fragment_is_its_own_first_leaf() {
    within(async {
        let fake = FakeLore::default();
        let content = bytes(1, 1000);
        let root = leaf(&fake, &content);
        let lore = lore(&fake).await;

        let file = open(&lore, root).await;
        assert_eq!((file.size(), file.address()), (1000, &address(root)));
        assert_eq!(file.first(), &content);
        assert_eq!(whole(&lore, root).await, content);
        let (part, _) = collect(open(&lore, root).await.stream(10..20)).await;
        assert_eq!(part, content[10..20]);
        assert_eq!(gets(&fake).len(), 3, "one fragment for each open");
    })
    .await;
}

#[tokio::test]
async fn an_empty_file_asks_nothing() {
    within(async {
        let fake = FakeLore::default();
        let lore = lore(&fake).await;
        let file = open(&lore, hole(0)).await;
        assert_eq!((file.size(), file.first().len()), (0, 0));
        assert_eq!(collect(file.stream(0..10)).await.0, b"");
        assert!(fake.seen().is_empty());
    })
    .await;
}

#[tokio::test]
async fn nested_lists_holes_and_codecs_read_as_the_text_page_reads_them() {
    within(async {
        let fake = FakeLore::default();
        let (root, content) = mixed(&fake);
        let lore = lore(&fake).await;
        let small = lore.content(&REPO, TOKEN, address(root)).await.unwrap();
        assert_eq!(small, Content::Bytes(content.clone()));
        assert_eq!(whole(&lore, root).await, content);
        assert!(!gets(&fake).contains(&HOLE.to_vec()), "a hole is never asked for");
    })
    .await;
}

#[tokio::test]
async fn every_range_of_a_nested_file_is_its_slice() {
    within(async {
        let fake = FakeLore::default();
        let (root, content) = mixed(&fake);
        let lore = lore(&fake).await;
        let size = content.len();
        for start in (0..size)
            .step_by(331)
            .chain([69, 70, 71, 369, 370, size - 301, size - 1])
        {
            for length in [1, 70, 301, 4000, size] {
                let end = (start + length).min(size);
                let (part, error) =
                    collect(open(&lore, root).await.stream(start as u64..(start + length) as u64)).await;
                assert!(error.is_none(), "{start}..{end}: {error:?}");
                assert!(part == content[start..end], "{start}..{end}");
            }
        }
        for empty in [5..5, size as u64..size as u64 + 9] {
            assert!(collect(open(&lore, root).await.stream(empty)).await.0.is_empty());
        }
    })
    .await;
}

#[tokio::test]
async fn a_range_asks_only_for_what_it_touches_and_the_first_leaf() {
    within(async {
        let fake = FakeLore::default();
        let pieces: Vec<_> = (0..6).map(|seed| leaf(&fake, &bytes(seed, 100))).collect();
        let left = branch(&fake, 0, &pieces[..3]);
        let right = branch(&fake, 300, &pieces[3..]);
        let root = branch(&fake, 0, &[left, right]);
        let lore = lore(&fake).await;
        let named = |stored: &[Stored]| stored.iter().map(|(hash, _)| hash.to_vec()).collect::<Vec<_>>();
        let opened = [root, left, pieces[0]];
        let cases: [(Range<u64>, Vec<Stored>); 6] = [
            (0..100, vec![]),
            (20..101, vec![pieces[1]]),
            (100..200, vec![left, pieces[1]]),
            (199..201, vec![left, pieces[1], pieces[2]]),
            (299..301, vec![left, right, pieces[2], pieces[3]]),
            (450..460, vec![right, pieces[4]]),
        ];
        for (range, touched) in cases {
            fake.state.lock().unwrap().gets.clear();
            let (part, error) = collect(open(&lore, root).await.stream(range.clone())).await;
            assert!(error.is_none(), "{range:?}: {error:?}");
            assert_eq!(part.len() as u64, range.end - range.start);
            let mut asked = gets(&fake);
            let mut expected = named(&opened);
            // The lists the open read are not asked for again.
            expected.extend(named(&touched).into_iter().filter(|hash| *hash != left.0.to_vec()));
            asked.sort();
            expected.sort();
            assert_eq!(asked, expected, "{range:?}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_file_larger_than_the_window_reads_whole() {
    within(async {
        let fake = FakeLore::default();
        // Two lists of 3.9 MiB each around a hole larger than a fragment, and a hole at the start.
        let mut content = vec![0; 600 * KIB];
        let mut parts = vec![hole(600 * KIB as u64)];
        for side in 0..2 {
            let start = content.len() as u64;
            let pieces: Vec<_> = (0..40).map(|i| bytes(side * 100 + i, 100 * KIB)).collect();
            let leaves: Vec<_> = pieces.iter().map(|piece| leaf(&fake, piece)).collect();
            parts.push(branch(&fake, start, &leaves));
            content.extend(pieces.concat());
            parts.push(hole(300 * KIB as u64));
            content.extend(vec![0; 300 * KIB]);
        }
        let root = branch(&fake, 0, &parts);
        let lore = lore(&fake).await;
        assert_eq!(open(&lore, root).await.first().len() as u64, FRAGMENT_MAX);
        assert!(whole(&lore, root).await == content);
        let range = 550 * KIB..content.len() - 10;
        let (part, _) = collect(open(&lore, root).await.stream(range.start as u64..range.end as u64)).await;
        assert!(part == content[range]);
    })
    .await;
}

/// loreserver takes any list whose first offset and size do not pass `u64::MAX` together.
#[tokio::test]
async fn offsets_up_to_the_last_one_read_right() {
    within(async {
        const END: u64 = u64::MAX;
        let fake = FakeLore::default();
        let content = bytes(1, 500);
        let stored = leaf(&fake, &content);
        let holed = branch(&fake, END - 1000, &[hole(500), stored]);
        let inner = branch(
            &fake,
            END - 500,
            &[leaf(&fake, &content[..200]), leaf(&fake, &content[200..])],
        );
        let nested = branch(&fake, END - 1000, &[hole(500), inner]);
        let endless = branch(&fake, 0, &[hole(END)]);
        let lore = lore(&fake).await;
        for root in [holed, nested] {
            assert!(whole(&lore, root).await == [vec![0; 500], content.clone()].concat());
            let (part, error) = collect(open(&lore, root).await.stream(400..1000)).await;
            assert!(error.is_none(), "{error:?}");
            assert!(part == [vec![0; 100], content.clone()].concat());
        }
        let file = open(&lore, endless).await;
        assert_eq!((file.size(), file.first().len() as u64), (END, FRAGMENT_MAX));
        let (part, error) = collect(file.stream(END - 1000..END)).await;
        assert!(error.is_none(), "{error:?}");
        assert!(part == vec![0; 1000]);
    })
    .await;
}

/// Every fault past the first leaf: the open answers, and the stream ends with an error.
#[tokio::test]
async fn a_fault_past_the_first_leaf_ends_the_stream_with_an_error() {
    type Fault = fn(&FakeLore) -> Stored;
    let faults: [(&str, Fault); 12] = [
        ("a flipped byte", |fake| {
            let stored = leaf(fake, &bytes(5, 100));
            let mut flipped = bytes(5, 100);
            flipped[50] ^= 1;
            put(fake, stored.0, 0, flipped, 100);
            stored
        }),
        ("a list with a flipped byte", |fake| {
            let inner = [leaf(fake, &bytes(5, 50)), leaf(fake, &bytes(6, 50))];
            let stored = branch(fake, 100, &inner);
            put(
                fake,
                stored.0,
                FRAGMENTED,
                list(&[(inner[0].0, 100), (inner[1].0, 151)]),
                100,
            );
            stored
        }),
        ("a missing fragment", |_| ([7; 32], 100)),
        ("a list placed elsewhere", |fake| {
            let inner = leaf(fake, &bytes(5, 100));
            lying(fake, &[(inner.0, 0)], 100)
        }),
        ("offsets that do not increase", |fake| {
            let inner = leaf(fake, &bytes(5, 50));
            lying(fake, &[(inner.0, 100), (inner.0, 150), (inner.0, 150)], 100)
        }),
        ("an offset past the window", |fake| {
            let inner = leaf(fake, &bytes(5, 50));
            lying(fake, &[(inner.0, 100), (inner.0, 250)], 100)
        }),
        ("a list larger than a fragment", |fake| {
            branch(fake, 100, &(0..6554).map(|_| hole(1)).collect::<Vec<_>>())
        }),
        ("a leaf of another length", |fake| (leaf(fake, &bytes(5, 99)).0, 100)),
        ("lists nested too deep", |fake| {
            (0..8).fold(leaf(fake, &bytes(5, 100)), |inner, _| branch(fake, 100, &[inner]))
        }),
        ("an answer nobody asked for", |fake| {
            let stored = leaf(fake, &bytes(5, 100));
            let other = leaf(fake, &bytes(6, 100));
            let answer = lore_wire::lore::storage::v1::GetResponse {
                address: Some(address(other)),
                fragment: Some(Fragment {
                    flags: 0,
                    size_payload: 100,
                    size_content: 100,
                }),
                payload: bytes(6, 100).into(),
                status: None,
            };
            fake.state.lock().unwrap().answers.insert(stored.0.to_vec(), answer);
            stored
        }),
        ("an obliterated fragment", |fake| {
            let stored = leaf(fake, &bytes(5, 100));
            put(fake, stored.0, OBLITERATION, Vec::new(), 0);
            stored
        }),
        ("an Oodle fragment", |fake| {
            packed(fake, OODLE2, vec![1; 10], &bytes(5, 100))
        }),
    ];
    within(async {
        for (what, fault) in faults {
            let fake = FakeLore::default();
            let first = leaf(&fake, &bytes(1, 100));
            let last = leaf(&fake, &bytes(2, 100));
            let bad = fault(&fake);
            let root = branch(&fake, 0, &[first, bad, last]);
            let lore = lore(&fake).await;
            let (content, error) = collect(open(&lore, root).await.stream(0..300)).await;
            assert!(
                error.is_some(),
                "{what}: the stream ends cleanly after {} bytes",
                content.len()
            );
            assert!(content.len() <= 100, "{what}: {} bytes were sent", content.len());
        }
    })
    .await;
}

#[tokio::test]
async fn seven_lists_below_the_root_are_not_too_deep() {
    within(async {
        let fake = FakeLore::default();
        let first = leaf(&fake, &bytes(1, 100));
        let deep = (0..7).fold(leaf(&fake, &bytes(5, 100)), |inner, _| branch(&fake, 100, &[inner]));
        let root = branch(&fake, 0, &[first, deep]);
        let lore = lore(&fake).await;
        assert_eq!(whole(&lore, root).await, [bytes(1, 100), bytes(5, 100)].concat());
    })
    .await;
}

#[tokio::test]
async fn a_fault_in_the_root_or_the_first_leaf_refuses_the_open() {
    within(async {
        let fake = FakeLore::default();
        let lore = lore(&fake).await;
        let damaged = leaf(&fake, &bytes(1, 100));
        put(&fake, damaged.0, 0, bytes(2, 100), 100);
        let gone = ([7; 32], 100);
        for root in [damaged, branch(&fake, 0, &[damaged])] {
            match lore.open(&REPO, TOKEN, address(root)).await {
                Err(LoreError::Failed {
                    code: Code::DataLoss, ..
                }) => {}
                other => panic!("damage must be DATA_LOSS, got {:?}", other.err()),
            }
        }
        for root in [gone, branch(&fake, 0, &[gone])] {
            let refused = lore.open(&REPO, TOKEN, address(root)).await;
            assert!(matches!(refused, Err(LoreError::NotFound)));
        }
        let oodle = packed(&fake, OODLE2, vec![1; 10], &bytes(3, 100));
        let obliterated = leaf(&fake, &bytes(4, 100));
        put(&fake, obliterated.0, OBLITERATION, Vec::new(), 0);
        for (root, expected) in [
            (oodle, 100),
            (obliterated, 0),
            (branch(&fake, 0, &[oodle]), 100),
            (branch(&fake, 0, &[obliterated]), 100),
        ] {
            match lore.open(&REPO, TOKEN, address(root)).await.unwrap() {
                Opened::CannotPreview { size } => assert_eq!(size, expected),
                Opened::Ready(_) => panic!("an unreadable first leaf opened"),
            }
        }
    })
    .await;
}

#[tokio::test]
async fn a_get_that_ends_early_ends_the_stream_with_an_error() {
    within(async {
        for code in [None, Some(Code::Unavailable)] {
            let fake = FakeLore::default();
            let (root, content) = flat(&fake, 6, 1000);
            // The root, the first leaf and two more.
            fake.state.lock().unwrap().cut_gets = Some((4, code));
            let lore = lore(&fake).await;
            let (got, error) = collect(open(&lore, root).await.stream(0..6000)).await;
            assert!(error.is_some(), "{code:?}: {} bytes and a clean end", got.len());
            assert!(got.len() <= 3000 && got == content[..got.len()]);
        }
    })
    .await;
}

/// Passes one address on to another until it is aborted, which closes its connections.
async fn relay(to: SocketAddr) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let relay = tokio::spawn(async move {
        let mut open = tokio::task::JoinSet::new();
        while let Ok((mut from, _)) = listener.accept().await {
            open.spawn(async move {
                let mut to = TcpStream::connect(to).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut from, &mut to).await;
            });
        }
    });
    (addr, relay)
}

#[tokio::test]
async fn a_lost_loreserver_ends_the_stream_with_an_error() {
    within(async {
        let fake = FakeLore::default();
        let (root, _) = flat(&fake, 6, 1000);
        let permits = Arc::new(Semaphore::new(3));
        fake.state.lock().unwrap().held_gets = Some(permits);
        let (addr, relay) = relay(fake.serve(None).await).await;
        let lore = lore_at(addr, Duration::from_secs(20));
        let mut download = open(&lore, root).await.stream(0..6000);
        assert_eq!(download.next().await.unwrap().unwrap().len(), 1000);
        relay.abort();
        let started = Instant::now();
        let (got, error) = collect(download).await;
        assert!(error.is_some(), "{} bytes and a clean end", got.len());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the loss is seen, not timed out"
        );
    })
    .await;
}

#[tokio::test]
async fn an_answer_that_does_not_come_is_a_timeout() {
    within(async {
        let fake = FakeLore::default();
        let (root, _) = flat(&fake, 6, 1000);
        let permits = Arc::new(Semaphore::new(0));
        fake.state.lock().unwrap().held_gets = Some(permits.clone());
        let lore = lore_at(fake.serve(None).await, Duration::from_millis(300));
        let refused = lore.open(&REPO, TOKEN, address(root)).await;
        assert!(matches!(refused, Err(LoreError::Timeout)));

        until("the refused open ends its call", || {
            fake.state.lock().unwrap().open_gets == 0
        })
        .await;
        permits.add_permits(3);
        let (got, error) = collect(open(&lore, root).await.stream(0..6000)).await;
        assert!(matches!(error, Some(LoreError::Timeout)), "{error:?}");
        assert!(got.len() < 6000);
    })
    .await;
}

/// Reads one piece of `root` and stops there, until loreserver has nothing more to send.
async fn stalled(fake: &FakeLore, lore: &Lore, root: Stored) -> Download {
    let file = open(lore, root).await;
    let size = file.size();
    let mut download = file.stream(0..size);
    download.next().await.unwrap().unwrap();
    let mut asked = 0;
    loop {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let now = gets(fake).len();
        if now == asked {
            return download;
        }
        asked = now;
    }
}

#[tokio::test]
async fn a_client_that_stops_holds_the_window_and_may_go_on_later() {
    within(async {
        let fake = FakeLore::default();
        let (root, content) = flat(&fake, 200, 100 * KIB);
        let lore = lore_at(fake.serve(None).await, Duration::from_millis(500));
        let download = stalled(&fake, &lore, root).await;
        let asked = (gets(&fake).len() - 1) as u64 * 100 * KIB as u64;
        let taken = 100 * KIB as u64;
        assert!(asked <= WINDOW_BYTES + taken, "{asked} bytes were asked for");
        assert!(asked > WINDOW_BYTES / 2, "only {asked} bytes were asked for ahead");
        // Twice the time an answer may take: the client is the slow side, so nothing runs out.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let (rest, error) = collect(download).await;
        assert!(error.is_none(), "{error:?}");
        assert!(rest == content[100 * KIB..]);
    })
    .await;
}

#[tokio::test]
async fn a_client_that_goes_away_ends_the_read_at_loreserver() {
    within(async {
        let fake = FakeLore::default();
        let (root, _) = flat(&fake, 200, 100 * KIB);
        let lore = lore(&fake).await;
        let open_gets = || fake.state.lock().unwrap().open_gets;
        let download = stalled(&fake, &lore, root).await;
        assert_eq!(open_gets(), 1);
        drop(download);
        until("a dropped download ends its call", || open_gets() == 0).await;

        let file = open(&lore, root).await;
        assert_eq!(open_gets(), 1);
        drop(file);
        until("a dropped file ends its call", || open_gets() == 0).await;
        assert!(gets(&fake).len() < 200);

        // Also while an answer is awaited.
        fake.state.lock().unwrap().held_gets = Some(Arc::new(Semaphore::new(2)));
        let mut waiting = open(&lore, root).await.stream(0..1000 * KIB as u64);
        waiting.next().await.unwrap().unwrap();
        drop(waiting);
        until("a download dropped in a wait ends its call", || open_gets() == 0).await;
    })
    .await;
}

#[tokio::test]
async fn eight_stalled_transfers_leave_a_page_read_as_fast() {
    within(async {
        let fake = FakeLore::default();
        let (root, _) = flat(&fake, 200, 100 * KIB);
        let page = leaf(&fake, &bytes(1000, 900 * KIB));
        let lore = lore(&fake).await;
        let mut held = Vec::new();
        for _ in 0..8 {
            held.push(stalled(&fake, &lore, root).await);
        }
        for _ in 0..3 {
            let started = Instant::now();
            let read = lore.content(&REPO, TOKEN, address(page)).await.unwrap();
            assert_eq!(read, Content::Bytes(bytes(1000, 900 * KIB)));
            assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
        }
        let connections = fake.state.lock().unwrap().get_connections.clone();
        let (transfers, pages) = connections.split_at(8);
        assert!(
            pages.iter().all(|page| !transfers.contains(page)),
            "transfers came on {transfers:?}, page reads on {pages:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn a_list_of_one_byte_fragments_keeps_the_request_cap() {
    within(async {
        let fake = FakeLore::default();
        // 256 different leaves in turn: no two of a window are the same.
        let content: Vec<u8> = (0..6500u32).map(|i| i as u8).collect();
        let parts: Vec<_> = content.iter().map(|byte| leaf(&fake, &[*byte])).collect();
        let root = branch(&fake, 0, &parts);
        let permits = Arc::new(Semaphore::new(2));
        fake.state.lock().unwrap().held_gets = Some(permits.clone());
        let lore = lore(&fake).await;
        let mut download = open(&lore, root).await.stream(0..6500);
        assert_eq!(download.next().await.unwrap().unwrap(), content[..1]);
        until("the window fills", || gets(&fake).len() >= 2 + WINDOW_REQUESTS).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(gets(&fake).len(), 2 + WINDOW_REQUESTS);

        permits.add_permits(10_000);
        let (rest, error) = collect(download).await;
        assert!(error.is_none(), "{error:?}");
        assert!(rest == content[1..]);
    })
    .await;
}

/// Lists far larger than what they cover, the shape that would pass the window by what the lists take.
#[tokio::test]
async fn small_windows_that_are_large_lists_stay_in_the_window() {
    within(async {
        let fake = FakeLore::default();
        let (count, length) = (40u32, 6500u64);
        // A leaf first, so that the lists behind it are all asked for at once.
        let mut content = vec![200];
        let mut parts = vec![leaf(&fake, &content)];
        for i in 0..count {
            let start = content.len() as u64;
            let mark = leaf(&fake, &[i as u8 + 1]);
            content.push(i as u8 + 1);
            content.extend(vec![0; length as usize - 1]);
            let mut inside = vec![mark];
            inside.extend((1..length).map(|_| hole(1)));
            parts.push(branch(&fake, start, &inside));
        }
        let root = branch(&fake, 0, &parts);
        let lore = lore(&fake).await;
        assert!(whole(&lore, root).await == content);
        let asked = gets(&fake).len();
        let once = 2 + 2 * count as usize;
        assert!(asked > once, "no list was let go: {asked}");
        assert!(
            asked <= once + count as usize,
            "a list was asked for a third time: {asked}"
        );
    })
    .await;
}

/// Lists inside lists, each as large as a fragment and all needed again after the one inside, while the
/// leaves behind them fill the window: the path is held beside it, at most `PATH_BYTES`, which the reader
/// asserts in builds with debug assertions. Only the outermost, asked for ahead of its turn, may be
/// fetched twice.
#[tokio::test]
async fn nested_lists_are_held_beside_the_window_and_fetched_once() {
    within(async {
        let fake = FakeLore::default();
        let mut inner = (leaf(&fake, &[7]), vec![7]);
        for _ in 0..6 {
            let mut parts = vec![inner.0];
            parts.extend((0..6500).map(|_| hole(1)));
            inner.1.extend(vec![0; 6500]);
            inner.0 = branch(&fake, 1, &parts);
        }
        let mut parts = vec![leaf(&fake, &[9]), inner.0];
        let mut content = [vec![9], inner.1].concat();
        for seed in 0..200 {
            let piece = bytes(seed, 60_000);
            parts.push(leaf(&fake, &piece));
            content.extend(piece);
        }
        let root = branch(&fake, 0, &parts);
        let lore = lore(&fake).await;
        assert!(whole(&lore, root).await == content);
        let asked = gets(&fake).len();
        assert!(asked <= 1 + 1 + (6 + 1) + 1 + 200, "{asked} requests");
        let (part, error) = collect(open(&lore, root).await.stream(5000..50_000)).await;
        assert!(error.is_none(), "{error:?}");
        assert!(part == content[5000..50_000]);
    })
    .await;
}

/// Lists of many small lists, each block with leaves behind it that keep the window full: a list some of
/// whose fragments were asked for stays, so no list is fetched more than twice.
#[tokio::test]
async fn a_list_of_many_lists_is_not_fetched_again_and_again() {
    within(async {
        let fake = FakeLore::default();
        let first = leaf(&fake, &[1]);
        let mut content = Vec::new();
        let mut parts = Vec::new();
        for block in 0..2 {
            content.push(1);
            parts.push(first);
            let start = content.len() as u64;
            let tiny: Vec<_> = (0..6500).map(|i| branch(&fake, start + i * 40, &[hole(40)])).collect();
            parts.push(branch(&fake, start, &tiny));
            content.extend(vec![0; 6500 * 40]);
            for seed in 0..70 {
                let piece = bytes(block * 70 + seed, 59_000);
                parts.push(leaf(&fake, &piece));
                content.extend(piece);
            }
        }
        let root = branch(&fake, 0, &parts);
        let lists = |hashes: &[Vec<u8>]| -> usize {
            let state = fake.state.lock().unwrap();
            let blobs = hashes.iter().map(|hash| &state.blobs[hash]);
            blobs
                .filter(|(fragment, _)| fragment.flags & FRAGMENTED != 0)
                .map(|(_, payload)| payload.len())
                .sum()
        };
        let all: Vec<_> = fake.state.lock().unwrap().blobs.keys().cloned().collect();
        let stored = lists(&all);
        let lore = lore(&fake).await;
        assert!(whole(&lore, root).await == content);
        let asked = gets(&fake);
        let fetched = lists(&asked);
        assert!(
            fetched <= 2 * stored,
            "{fetched} bytes of lists fetched, {stored} stored"
        );

        // From inside the first block's list to inside the second's.
        let range = 100_000..content.len() / 2 + 100_000;
        let (part, error) = collect(open(&lore, root).await.stream(range.start as u64..range.end as u64)).await;
        assert!(error.is_none(), "{error:?}");
        assert!(part == content[range]);
        let fetched = lists(&gets(&fake)[asked.len()..]);
        assert!(
            fetched <= 2 * stored,
            "{fetched} bytes of lists fetched for a range, {stored} stored"
        );
    })
    .await;
}

#[tokio::test]
#[ignore = "needs a real loreserver: scripts/lore-live-test/loreserver.sh portal starts one and runs this"]
async fn a_real_loreserver_serves_a_large_file() {
    const PAUSE: Duration = Duration::from_secs(60);
    let var = |name: &str| {
        std::env::var(name)
            .unwrap_or_else(|_| panic!("{name} is unset: run scripts/lore-live-test/loreserver.sh portal"))
    };
    let hex = |name: &str| -> Vec<u8> {
        let hex = var(name);
        (0..hex.len() / 2)
            .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
            .collect()
    };
    let lore = Lore::new(&var("LORE_TEST_URL").parse().unwrap(), None, Timeouts::DEFAULT).unwrap();
    let repository = RepositoryId::parse(&var("LORE_TEST_REPOSITORY_ID")).unwrap();
    let token = var("LORE_TEST_READ_TOKEN");
    let address = Address {
        hash: hex("LORE_TEST_FILE_HASH").into(),
        context: hex("LORE_TEST_FILE_CONTEXT").into(),
    };
    let open = || async {
        match lore.open(&repository, &token, address.clone()).await.unwrap() {
            Opened::Ready(file) => file,
            Opened::CannotPreview { size } => panic!("a file of {size} bytes cannot be previewed"),
        }
    };
    tokio::time::timeout(Duration::from_secs(300), async {
        let mut local = std::fs::File::open(var("LORE_TEST_FILE")).unwrap();
        let size = local.metadata().unwrap().len();
        assert!(size > 1 << 30, "the file is over 1 GiB");
        let file = open().await;
        assert_eq!(file.size(), size);
        let (started, mut download) = (Instant::now(), file.stream(0..size));
        let (mut got, mut comparing, mut expected) = (0, Duration::ZERO, Vec::new());
        while let Some(bytes) = download.next().await {
            let bytes = bytes.unwrap();
            if got == 0 {
                // Past loreserver's own bound on a request (`request_handler_timeout_seconds`, 50).
                tokio::time::sleep(PAUSE).await;
            }
            let compared = Instant::now();
            expected.resize(bytes.len(), 0);
            std::io::Read::read_exact(&mut local, &mut expected).unwrap();
            assert!(bytes == expected, "the bytes at {got} differ");
            got += bytes.len() as u64;
            comparing += compared.elapsed();
        }
        assert_eq!(got, size);
        let reading = started.elapsed() - comparing - PAUSE;
        eprintln!(
            "{size} bytes in {reading:?}: {} MB/s",
            size / 1000 / reading.as_millis() as u64
        );

        let range = size / 2 - 100_000..size / 2 + 700_000;
        let (part, error) = collect(open().await.stream(range.clone())).await;
        assert!(error.is_none(), "{error:?}");
        let mut expected = vec![0; part.len()];
        std::io::Seek::seek(&mut local, std::io::SeekFrom::Start(range.start)).unwrap();
        std::io::Read::read_exact(&mut local, &mut expected).unwrap();
        assert!(part.len() == 800_000 && part == expected);
    })
    .await
    .expect("the read hangs");
}
